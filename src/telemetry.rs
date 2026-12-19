use glam::{Mat4, Vec3};
use serde::Serialize;

use crate::assets::AssetRegistry;
use crate::scene::{CameraUniforms, SceneInstance, Triangle, group};

#[derive(Clone, Debug, Serialize)]
pub struct GroupScreenBounds {
    pub visible: bool,
    pub clipped: bool,
    pub outside_safe_frame: bool,
    /// Normalized screen bounding box `[min_x, min_y, max_x, max_y]` in `0.0..=1.0` (clamped).
    pub bbox_norm: Option<[f32; 4]>,
    pub tri_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShotFraming {
    pub shot: usize,
    pub name: String,
    pub sample_frame: usize,
    pub lead: Option<GroupScreenBounds>,
    pub second: Option<GroupScreenBounds>,
    pub prop: Option<GroupScreenBounds>,
    pub min_cam_dist: Option<f32>,
    pub notes: Vec<String>,
}

struct GroupAccum {
    tri_count: usize,
    any_in_front: bool,
    any_visible: bool,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl GroupAccum {
    fn new() -> Self {
        Self {
            tri_count: 0,
            any_in_front: false,
            any_visible: false,
            min_x: f32::INFINITY,
            min_y: f32::INFINITY,
            max_x: f32::NEG_INFINITY,
            max_y: f32::NEG_INFINITY,
        }
    }

    fn record_point(&mut self, nx: f32, ny: f32) {
        self.any_in_front = true;
        if (0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny) {
            self.any_visible = true;
        }
        self.min_x = self.min_x.min(nx);
        self.min_y = self.min_y.min(ny);
        self.max_x = self.max_x.max(nx);
        self.max_y = self.max_y.max(ny);
    }

    fn finish(self) -> Option<GroupScreenBounds> {
        if self.tri_count == 0 {
            return None;
        }
        if !self.any_in_front {
            return Some(GroupScreenBounds {
                visible: false,
                clipped: false,
                outside_safe_frame: false,
                bbox_norm: None,
                tri_count: self.tri_count,
            });
        }
        let overlaps_screen =
            self.max_x >= 0.0 && self.min_x <= 1.0 && self.max_y >= 0.0 && self.min_y <= 1.0;
        let visible = self.any_visible || overlaps_screen;
        let clipped = visible
            && (self.min_x < 0.0 || self.min_y < 0.0 || self.max_x > 1.0 || self.max_y > 1.0);
        let outside_safe_frame = visible
            && (self.min_x < 0.05 || self.min_y < 0.05 || self.max_x > 0.95 || self.max_y > 0.95);
        let bbox_norm = visible.then(|| {
            [
                round3(self.min_x.clamp(0.0, 1.0)),
                round3(self.min_y.clamp(0.0, 1.0)),
                round3(self.max_x.clamp(0.0, 1.0)),
                round3(self.max_y.clamp(0.0, 1.0)),
            ]
        });
        Some(GroupScreenBounds {
            visible,
            clipped,
            outside_safe_frame,
            bbox_norm,
            tri_count: self.tri_count,
        })
    }
}

#[inline]
fn round3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

pub fn analyze_frame_framing(
    shot: usize,
    name: &str,
    frame: usize,
    u: &CameraUniforms,
    tris: &[Triangle],
    instances: &[SceneInstance],
    registry: &AssetRegistry,
) -> ShotFraming {
    let origin = Vec3::new(u.origin[0], u.origin[1], u.origin[2]);
    let forward = Vec3::new(u.forward[0], u.forward[1], u.forward[2]);
    let near = u.forward[3];
    let right = Vec3::new(u.horizontal[0], u.horizontal[1], u.horizontal[2]);
    let focal_px = u.horizontal[3];
    let up = Vec3::new(u.vertical[0], u.vertical[1], u.vertical[2]);
    let wf = u.horizon[3].max(1.0);
    let hf = u.zenith[3].max(1.0);

    let mut lead = GroupAccum::new();
    let mut second = GroupAccum::new();
    let mut prop = GroupAccum::new();
    let mut min_cam_dist = f32::INFINITY;

    for tri in tris {
        let g = tri.group;
        let is_non_bg = g != group::GROUND && g != group::BACKDROP;
        let has_target = matches!(g, group::LEAD | group::SECOND | group::PROP);
        match g {
            group::LEAD => lead.tri_count += 1,
            group::SECOND => second.tri_count += 1,
            group::PROP => prop.tri_count += 1,
            _ => {}
        }
        if !has_target && !is_non_bg {
            continue;
        }

        let verts = [
            Vec3::from_array(tri.a),
            Vec3::from_array(tri.b),
            Vec3::from_array(tri.c),
        ];
        for v in verts {
            let d = v - origin;
            let z = d.dot(forward);
            if z < near {
                continue;
            }
            if is_non_bg {
                min_cam_dist = min_cam_dist.min(d.length());
            }
            if !has_target {
                continue;
            }
            let inv_z = 1.0 / z;
            let nx = (d.dot(right) * focal_px * inv_z + 0.5 + 0.5 * wf) / wf;
            let ny = (-d.dot(up) * focal_px * inv_z + 0.5 + 0.5 * hf) / hf;
            match g {
                group::LEAD => lead.record_point(nx, ny),
                group::SECOND => second.record_point(nx, ny),
                group::PROP => prop.record_point(nx, ny),
                _ => {}
            }
        }
    }

    if !instances.is_empty() {
        let reg = registry.read();
        for inst in instances {
            let g = inst.data.group;
            let is_non_bg = g != group::GROUND && g != group::BACKDROP;
            let has_target = matches!(g, group::LEAD | group::SECOND | group::PROP);
            match g {
                group::LEAD => lead.tri_count += inst.tri_count as usize,
                group::SECOND => second.tri_count += inst.tri_count as usize,
                group::PROP => prop.tri_count += inst.tri_count as usize,
                _ => {}
            }
            if !has_target && !is_non_bg {
                continue;
            }
            let mesh = &reg.meshes[inst.mesh_id.0 as usize];
            let model = Mat4::from_cols_array_2d(&inst.data.model);

            if is_non_bg && model.determinant().abs() > 1e-12 {
                let local_cam = model.inverse().transform_point3(origin);
                let closest_local = local_cam.clamp(mesh.aabb_min, mesh.aabb_max);
                let closest_world = model.transform_point3(closest_local);
                let d = closest_world - origin;
                if d.dot(forward) >= near {
                    min_cam_dist = min_cam_dist.min(d.length());
                }
            }

            for &lp in &mesh.telemetry_points {
                let wp = model.transform_point3(lp);
                let d = wp - origin;
                let z = d.dot(forward);
                if z < near {
                    continue;
                }
                if is_non_bg {
                    min_cam_dist = min_cam_dist.min(d.length());
                }
                if !has_target {
                    continue;
                }
                let inv_z = 1.0 / z;
                let nx = (d.dot(right) * focal_px * inv_z + 0.5 + 0.5 * wf) / wf;
                let ny = (-d.dot(up) * focal_px * inv_z + 0.5 + 0.5 * hf) / hf;
                match g {
                    group::LEAD => lead.record_point(nx, ny),
                    group::SECOND => second.record_point(nx, ny),
                    group::PROP => prop.record_point(nx, ny),
                    _ => {}
                }
            }
        }
    }

    let lead_b = lead.finish();
    let second_b = second.finish();
    let prop_b = prop.finish();
    let min_dist = min_cam_dist.is_finite().then(|| round3(min_cam_dist));

    let mut notes = Vec::new();
    if let Some(ref b) = lead_b {
        if !b.visible {
            notes.push("LEAD not visible in frame".to_string());
        } else if b.clipped {
            notes.push("LEAD clipped at frame edge".to_string());
        } else if b.outside_safe_frame {
            notes.push("LEAD extends outside 90% safe frame".to_string());
        }
    }
    if let Some(ref b) = second_b
        && !b.visible
    {
        notes.push("SECOND not visible in frame".to_string());
    }
    if let Some(d) = min_dist
        && d < 0.25
    {
        notes.push(format!("camera very close to geometry ({d:.2}m < 0.25m)"));
    }

    ShotFraming {
        shot,
        name: name.to_string(),
        sample_frame: frame,
        lead: lead_b,
        second: second_b,
        prop: prop_b,
        min_cam_dist: min_dist,
        notes,
    }
}
