//! Deterministic Layer A geometry lint for evaluated scene instances.
//!
//! Computes rotated world-space AABBs from retained mesh bounds and reports concise,
//! structured findings (`PART_INTERSECTION`, `GRAZING_GAP`, `FLOATING_OBJECT`,
//! `EXTREME_ASPECT`, `DEGENERATE_INSTANCE`) without mutating scene data or failing renders.

use glam::{Mat4, Vec3};
use serde::Serialize;
use std::collections::HashSet;

use crate::assets::AssetRegistry;
use crate::scene::{SceneInstance, group};

const MAX_PAIR_CHECKS: usize = 2_048;

/// A single deterministic geometry-safety finding emitted by `validate`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GeometryLintFinding {
    pub code: &'static str,
    pub severity: &'static str,
    pub shot: usize,
    pub frame: usize,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<&'static str>,
}

#[derive(Clone, Copy, Debug)]
struct WorldBox {
    idx: usize,
    group: u32,
    min: Vec3,
    max: Vec3,
}

impl WorldBox {
    #[inline]
    fn size(self) -> Vec3 {
        self.max - self.min
    }

    #[inline]
    fn volume(self) -> f32 {
        let s = self.size();
        s.x.max(0.0) * s.y.max(0.0) * s.z.max(0.0)
    }

    #[inline]
    fn horiz_overlap(self, other: Self) -> (f32, f32) {
        let ox = self.max.x.min(other.max.x) - self.min.x.max(other.min.x);
        let oz = self.max.z.min(other.max.z) - self.min.z.max(other.min.z);
        (ox, oz)
    }

    #[inline]
    fn overlap_extents(self, other: Self) -> Vec3 {
        Vec3::new(
            self.max.x.min(other.max.x) - self.min.x.max(other.min.x),
            self.max.y.min(other.max.y) - self.min.y.max(other.min.y),
            self.max.z.min(other.max.z) - self.min.z.max(other.min.z),
        )
    }

    #[inline]
    fn min_axis_gap(self, other: Self) -> f32 {
        let dx = (self.min.x - other.max.x)
            .max(other.min.x - self.max.x)
            .max(0.0);
        let dy = (self.min.y - other.max.y)
            .max(other.min.y - self.max.y)
            .max(0.0);
        let dz = (self.min.z - other.max.z)
            .max(other.min.z - self.max.z)
            .max(0.0);
        Vec3::new(dx, dy, dz).length()
    }
}

fn transform_aabb(model: Mat4, local_min: Vec3, local_max: Vec3) -> (Vec3, Vec3) {
    let xs = [local_min.x, local_max.x];
    let ys = [local_min.y, local_max.y];
    let zs = [local_min.z, local_max.z];
    let mut wmin = Vec3::splat(f32::INFINITY);
    let mut wmax = Vec3::splat(f32::NEG_INFINITY);
    for x in xs {
        for y in ys {
            for z in zs {
                let p = model.transform_point3(Vec3::new(x, y, z));
                wmin = wmin.min(p);
                wmax = wmax.max(p);
            }
        }
    }
    (wmin, wmax)
}

fn group_label(g: u32) -> &'static str {
    match g {
        group::GROUND => "GROUND",
        group::SET => "SET",
        group::PROP => "PROP",
        group::LEAD => "LEAD",
        group::SECOND => "SECOND",
        group::CROWD => "CROWD",
        group::FX => "FX",
        group::BACKDROP => "BACKDROP",
        _ => "GROUP",
    }
}

#[inline]
fn round4(v: f32) -> f32 {
    (v * 10_000.0).round() / 10_000.0
}

#[inline]
fn is_subject_group(g: u32) -> bool {
    matches!(g, group::LEAD | group::SECOND | group::PROP)
}

#[inline]
fn is_solid_group(g: u32) -> bool {
    matches!(g, group::SET | group::PROP | group::LEAD | group::SECOND)
}

/// Inspect instanced geometry for one evaluated frame.
pub fn lint_frame_geometry(
    shot: usize,
    frame: usize,
    ground_y: f32,
    instances: &[SceneInstance],
    registry: &AssetRegistry,
) -> Vec<GeometryLintFinding> {
    if instances.is_empty() {
        return Vec::new();
    }

    let mut boxes = Vec::with_capacity(instances.len());
    let mut findings = Vec::new();

    {
        let reg = registry.read();
        for (idx, inst) in instances.iter().enumerate() {
            let g = inst.data.group;
            if !is_solid_group(g) {
                continue;
            }
            let Some(mesh) = reg.meshes.get(inst.mesh_id.0 as usize) else {
                continue;
            };
            let model = Mat4::from_cols_array_2d(&inst.data.model);
            let (min, max) = transform_aabb(model, mesh.aabb_min, mesh.aabb_max);
            if !min.is_finite() || !max.is_finite() {
                findings.push(GeometryLintFinding {
                    code: "DEGENERATE_INSTANCE",
                    severity: "warn",
                    shot,
                    frame,
                    message: format!(
                        "{} instance #{idx} has non-finite world bounds",
                        group_label(g)
                    ),
                    metric: None,
                    fix: Some(
                        "Guard transform/scale values against NaN, Inf, or division by zero.",
                    ),
                });
                continue;
            }
            let s = max - min;
            let mut dims = [s.x, s.y, s.z];
            dims.sort_by(f32::total_cmp);
            let [shortest, middle, longest] = dims;
            if longest <= 1e-5 || shortest < 0.0 {
                findings.push(GeometryLintFinding {
                    code: "DEGENERATE_INSTANCE",
                    severity: "warn",
                    shot,
                    frame,
                    message: format!(
                        "{} instance #{idx} collapsed to near-zero bounds (max={longest:.5} m)",
                        group_label(g)
                    ),
                    metric: Some(round4(longest)),
                    fix: Some("Ensure positive non-zero scale/size (or hide the object instead of scaling to 0)."),
                });
                continue;
            }
            if shortest > 0.0 {
                let is_sheet = middle >= 3.0 * shortest;
                let limit = if is_sheet { 200.0 } else { 100.0 };
                let ratio = longest / shortest;
                if ratio > limit {
                    findings.push(GeometryLintFinding {
                        code: "EXTREME_ASPECT",
                        severity: "info",
                        shot,
                        frame,
                        message: format!(
                            "{} instance #{idx} has extreme bbox aspect ratio {ratio:.1}:1",
                            group_label(g)
                        ),
                        metric: Some(round4(ratio)),
                        fix: Some("Thicken thin struts/cards or verify scale axes to avoid aliasing and shadow acne."),
                    });
                }
            }
            boxes.push(WorldBox {
                idx,
                group: g,
                min,
                max,
            });
        }
    }

    // 1. Check slightly-floating subject props/actors (0.02..=0.40 m above ground with no support).
    for &b in &boxes {
        if !is_subject_group(b.group) {
            continue;
        }
        let gap_ground = b.min.y - ground_y;
        if !(0.02..=0.40).contains(&gap_ground) {
            continue;
        }
        let supported = boxes.iter().any(|&other| {
            if other.idx == b.idx {
                return false;
            }
            let (ox, oz) = b.horiz_overlap(other);
            if ox <= 0.001 || oz <= 0.001 {
                return false;
            }
            // Supported if resting on or slightly penetrating another solid's top surface,
            // or fully vertically overlapping another solid (e.g., nested attachment).
            let vert_gap = b.min.y - other.max.y;
            (-0.08..=0.05).contains(&vert_gap) || (other.min.y <= b.min.y && other.max.y >= b.min.y)
        });
        if !supported {
            findings.push(GeometryLintFinding {
                code: "FLOATING_OBJECT",
                severity: "warn",
                shot,
                frame,
                message: format!(
                    "{} instance #{} hovers {gap_ground:.3} m above ground_y={ground_y:.2} with no solid support beneath it",
                    group_label(b.group),
                    b.idx
                ),
                metric: Some(round4(gap_ground)),
                fix: Some("Lower Y by the reported gap or place a solid support directly underneath."),
            });
        }
    }

    // 2. Pairwise solid checks (bounded to avoid O(N^2) spikes on crowded scenes).
    let mut pairs_checked = 0usize;
    'outer: for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            let a = boxes[i];
            let b = boxes[j];
            // Skip SET-vs-SET pairs (architectural walls, steps, roofs routinely overlap by design).
            if a.group == group::SET && b.group == group::SET {
                continue;
            }
            if pairs_checked >= MAX_PAIR_CHECKS {
                break 'outer;
            }
            pairs_checked += 1;

            let ov = a.overlap_extents(b);
            if ov.x > 0.0 && ov.y > 0.0 && ov.z > 0.0 {
                let min_pen = ov.x.min(ov.y).min(ov.z);
                let inter_vol = ov.x * ov.y * ov.z;
                let smaller_vol = a.volume().min(b.volume());
                // Ignore shallow decorative contact (< 2 cm) and tiny volume fractions (< 3%).
                if min_pen >= 0.02 && smaller_vol > 1e-6 && (inter_vol / smaller_vol) >= 0.03 {
                    findings.push(GeometryLintFinding {
                        code: "PART_INTERSECTION",
                        severity: "warn",
                        shot,
                        frame,
                        message: format!(
                            "{} #{} intersects {} #{} (min penetration {min_pen:.3} m, {:.0}% of smaller bbox)",
                            group_label(a.group),
                            a.idx,
                            group_label(b.group),
                            b.idx,
                            (inter_vol / smaller_vol) * 100.0
                        ),
                        metric: Some(round4(min_pen)),
                        fix: Some("Separate the objects by at least the penetration depth or mark architectural props as SET."),
                    });
                }
            } else {
                let gap = a.min_axis_gap(b);
                // Flag sub-4mm near-contact gaps that commonly Z-fight under depth quantization.
                if (0.0001..=0.004).contains(&gap) {
                    findings.push(GeometryLintFinding {
                        code: "GRAZING_GAP",
                        severity: "info",
                        shot,
                        frame,
                        message: format!(
                            "{} #{} and {} #{} have a grazing gap of {:.4} m (risk of Z-fighting)",
                            group_label(a.group),
                            a.idx,
                            group_label(b.group),
                            b.idx,
                            gap
                        ),
                        metric: Some(round4(gap)),
                        fix: Some("Increase the gap to >= 0.01 m or seat surfaces flush to prevent depth-buffer Z-fighting."),
                    });
                }
            }
        }
    }

    findings
}

/// Deduplicate findings across sampled frames of a shot while keeping deterministic order.
pub fn dedup_findings(findings: &mut Vec<GeometryLintFinding>) {
    let mut seen = HashSet::new();
    findings.retain(|f| seen.insert((f.shot, f.code, f.message.clone())));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::PrimitiveKey;
    use crate::scene::{INST_FLAG_CAST_SHADOW, InstanceData};

    fn make_box_instance(
        reg: &AssetRegistry,
        group: u32,
        center: Vec3,
        size: Vec3,
    ) -> SceneInstance {
        let mesh = reg
            .get_or_create_primitive(PrimitiveKey::Box)
            .expect("unit box");
        let model = Mat4::from_scale_rotation_translation(size, glam::Quat::IDENTITY, center);
        SceneInstance {
            mesh_id: mesh.id,
            tri_count: mesh.tri_count,
            data: InstanceData {
                model: model.to_cols_array_2d(),
                tint: 0xffffff,
                group,
                tri_offset: 0,
                flags: INST_FLAG_CAST_SHADOW,
            },
        }
    }

    #[test]
    fn detects_intersection_grazing_gap_floating_and_aspect() {
        let reg = AssetRegistry::new(std::path::PathBuf::from("."), None);
        let instances = vec![
            // Solid wall at origin (2x2x0.4).
            make_box_instance(
                &reg,
                group::SET,
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(2.0, 2.0, 0.4),
            ),
            // Lead box intersecting the wall deeply.
            make_box_instance(
                &reg,
                group::LEAD,
                Vec3::new(0.0, 0.5, 0.1),
                Vec3::new(0.6, 1.0, 0.6),
            ),
            // Prop floating 0.15 m above ground with no support.
            make_box_instance(
                &reg,
                group::PROP,
                Vec3::new(4.0, 0.65, 0.0),
                Vec3::new(1.0, 1.0, 1.0),
            ),
            // Prop resting with a 0.002 m grazing gap next to the floating prop.
            make_box_instance(
                &reg,
                group::PROP,
                Vec3::new(5.002, 0.5, 0.0),
                Vec3::new(1.0, 1.0, 1.0),
            ),
            // Extreme aspect bar on the ground.
            make_box_instance(
                &reg,
                group::PROP,
                Vec3::new(-6.0, 0.05, 0.0),
                Vec3::new(12.0, 0.1, 0.1),
            ),
        ];

        let findings = lint_frame_geometry(1, 0, 0.0, &instances, &reg);
        let codes: HashSet<&str> = findings.iter().map(|f| f.code).collect();
        assert!(codes.contains("PART_INTERSECTION"), "got {findings:?}");
        assert!(codes.contains("FLOATING_OBJECT"), "got {findings:?}");
        assert!(codes.contains("GRAZING_GAP"), "got {findings:?}");
        assert!(codes.contains("EXTREME_ASPECT"), "got {findings:?}");
        assert!(
            findings.iter().all(|f| f.fix.is_some()),
            "every finding should include a fix hint: {findings:?}"
        );
    }

    #[test]
    fn clean_grounded_scene_has_zero_findings() {
        let reg = AssetRegistry::new(std::path::PathBuf::from("."), None);
        let instances = vec![
            // Grounded prop at y=0..1.
            make_box_instance(
                &reg,
                group::PROP,
                Vec3::new(0.0, 0.5, 0.0),
                Vec3::new(1.0, 1.0, 1.0),
            ),
            // Second prop stacked flush on top (y=1..1.5) — supported, no intersection.
            make_box_instance(
                &reg,
                group::LEAD,
                Vec3::new(0.0, 1.25, 0.0),
                Vec3::new(0.5, 0.5, 0.5),
            ),
            // Airborne object far above ground (e.g., aircraft) — intentionally skipped.
            make_box_instance(
                &reg,
                group::LEAD,
                Vec3::new(0.0, 12.0, 0.0),
                Vec3::new(2.0, 0.8, 2.0),
            ),
        ];

        let findings = lint_frame_geometry(1, 0, 0.0, &instances, &reg);
        assert!(findings.is_empty(), "expected clean lint, got {findings:?}");
    }
}
