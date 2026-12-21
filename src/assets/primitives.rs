use glam::Vec3;
use std::collections::HashSet;

use crate::scene::{MESH_TRI_SMOOTH_NORMAL, MeshTriangle, aabb_corners, encode_oct_normal};

use super::PrimitiveKey;

const MAX_TELEMETRY_POINTS: usize = 256;

fn push_flat_tri(out: &mut Vec<MeshTriangle>, a: Vec3, b: Vec3, c: Vec3, color: u32) {
    let n = (b - a).cross(c - a);
    let len = n.length();
    if len < 1e-12 {
        return;
    }
    let packed = encode_oct_normal(n / len);
    out.push(MeshTriangle {
        a: a.to_array(),
        color,
        b: b.to_array(),
        na: packed,
        c: c.to_array(),
        nb: packed,
        nc: packed,
        flags: 0,
        _pad: [0; 2],
    });
}

#[allow(clippy::too_many_arguments)]
fn push_smooth_tri(
    out: &mut Vec<MeshTriangle>,
    a: Vec3,
    na: Vec3,
    b: Vec3,
    nb: Vec3,
    c: Vec3,
    nc: Vec3,
    color: u32,
) {
    if (b - a).cross(c - a).length() < 1e-12 {
        return;
    }
    out.push(MeshTriangle {
        a: a.to_array(),
        color,
        b: b.to_array(),
        na: encode_oct_normal(na),
        c: c.to_array(),
        nb: encode_oct_normal(nb),
        nc: encode_oct_normal(nc),
        flags: MESH_TRI_SMOOTH_NORMAL,
        _pad: [0; 2],
    });
}

fn push_flat_quad(out: &mut Vec<MeshTriangle>, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: u32) {
    push_flat_tri(out, a, b, c, color);
    push_flat_tri(out, a, c, d, color);
}

pub(crate) fn build_primitive_mesh(key: PrimitiveKey) -> (Vec<MeshTriangle>, Vec3, Vec3) {
    let white = 0x00ff_ffff_u32;
    let mut tris = Vec::new();
    match key {
        PrimitiveKey::Box => {
            let mut pts = [Vec3::ZERO; 8];
            for (i, pt) in pts.iter_mut().enumerate() {
                *pt = Vec3::new(
                    if (i & 1) != 0 { 0.5 } else { -0.5 },
                    if (i & 2) != 0 { 0.5 } else { -0.5 },
                    if (i & 4) != 0 { 0.5 } else { -0.5 },
                );
            }
            const FACES: [[usize; 4]; 6] = [
                [0, 1, 3, 2],
                [4, 6, 7, 5],
                [0, 4, 5, 1],
                [2, 3, 7, 6],
                [0, 2, 6, 4],
                [1, 5, 7, 3],
            ];
            tris.reserve(12);
            for f in FACES {
                push_flat_quad(&mut tris, pts[f[0]], pts[f[1]], pts[f[2]], pts[f[3]], white);
            }
        }
        PrimitiveKey::Sphere(segments) => {
            let n = (segments as usize).clamp(4, 32);
            let lat_steps = n / 2;
            tris.reserve(n * lat_steps.saturating_sub(1) * 2);
            let mut ring = [Vec3::ZERO; 33];
            for j in 0..=lat_steps {
                let a = std::f32::consts::PI * (j as f32 / lat_steps as f32 - 0.5);
                let (sa, ca) = a.sin_cos();
                let mut prev = Vec3::ZERO;
                let mut last = Vec3::ZERO;
                for (i, slot) in ring.iter_mut().enumerate().take(n + 1) {
                    let b = std::f32::consts::TAU * (i as f32 / n as f32);
                    let (sb, cb) = b.sin_cos();
                    let v = Vec3::new(ca * sb, sa, ca * cb);
                    if i > 0 && j > 0 {
                        if j > 1 {
                            push_smooth_tri(
                                &mut tris,
                                prev,
                                prev.normalize(),
                                *slot,
                                slot.normalize(),
                                v,
                                v.normalize(),
                                white,
                            );
                        }
                        if j < lat_steps {
                            push_smooth_tri(
                                &mut tris,
                                prev,
                                prev.normalize(),
                                v,
                                v.normalize(),
                                last,
                                last.normalize(),
                                white,
                            );
                        }
                    }
                    prev = *slot;
                    last = v;
                    *slot = v;
                }
            }
        }
        PrimitiveKey::Cylinder(segments) => {
            let n = (segments as usize).clamp(3, 48);
            tris.reserve(n * 4);
            let a = Vec3::new(0.0, -0.5, 0.0);
            let b = Vec3::new(0.0, 0.5, 0.0);
            // Match original `tube()` axis basis for +Y: v = Z, w = X.
            let mut prev = Vec3::Z;
            for i in 1..=n {
                let th = std::f32::consts::TAU * (i as f32 / n as f32);
                let q = Vec3::new(th.sin(), 0.0, th.cos());
                push_smooth_tri(&mut tris, a + prev, prev, b + prev, prev, b + q, q, white);
                push_smooth_tri(&mut tris, a + prev, prev, b + q, q, a + q, q, white);
                push_flat_tri(&mut tris, a, a + prev, a + q, white);
                push_flat_tri(&mut tris, b, b + q, b + prev, white);
                prev = q;
            }
        }
        PrimitiveKey::Cone(segments) => {
            let n = (segments as usize).clamp(3, 48);
            tris.reserve(n * 2);
            let a = Vec3::new(0.0, -0.5, 0.0);
            let b = Vec3::new(0.0, 0.5, 0.0);
            let mut prev = Vec3::Z;
            for i in 1..=n {
                let th = std::f32::consts::TAU * (i as f32 / n as f32);
                let q = Vec3::new(th.sin(), 0.0, th.cos());
                let n_prev = Vec3::new(prev.x, 1.0, prev.z).normalize();
                let n_q = Vec3::new(q.x, 1.0, q.z).normalize();
                let mid = (prev + q).normalize_or_zero();
                let n_apex = if mid.length_squared() > 1e-6 {
                    Vec3::new(mid.x, 1.0, mid.z).normalize()
                } else {
                    Vec3::Y
                };
                push_smooth_tri(&mut tris, a + prev, n_prev, b, n_apex, a + q, n_q, white);
                push_flat_tri(&mut tris, a, a + prev, a + q, white);
                prev = q;
            }
        }
    }
    let (aabb_min, aabb_max) = compute_aabb(&tris);
    (tris, aabb_min, aabb_max)
}

pub(crate) fn compute_aabb(tris: &[MeshTriangle]) -> (Vec3, Vec3) {
    let mut min_v = Vec3::splat(f32::INFINITY);
    let mut max_v = Vec3::splat(f32::NEG_INFINITY);
    for tri in tris {
        for p in [tri.a, tri.b, tri.c] {
            let v = Vec3::from_array(p);
            min_v = min_v.min(v);
            max_v = max_v.max(v);
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        (Vec3::ZERO, Vec3::ZERO)
    } else {
        (min_v, max_v)
    }
}

pub(crate) fn build_telemetry_points(
    tris: &[MeshTriangle],
    aabb_min: Vec3,
    aabb_max: Vec3,
) -> Vec<Vec3> {
    if tris.len() * 3 <= MAX_TELEMETRY_POINTS {
        let mut pts = Vec::with_capacity(tris.len() * 3);
        let mut seen: HashSet<[u32; 3]> = HashSet::new();
        for tri in tris {
            for p in [tri.a, tri.b, tri.c] {
                let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
                if seen.insert(key) {
                    pts.push(Vec3::from_array(p));
                }
            }
        }
        return pts;
    }

    let c = (aabb_min + aabb_max) * 0.5;
    let mut pts = Vec::with_capacity(MAX_TELEMETRY_POINTS);
    pts.extend_from_slice(&aabb_corners(aabb_min, aabb_max));
    // 6 face centers.
    pts.push(Vec3::new(aabb_min.x, c.y, c.z));
    pts.push(Vec3::new(aabb_max.x, c.y, c.z));
    pts.push(Vec3::new(c.x, aabb_min.y, c.z));
    pts.push(Vec3::new(c.x, aabb_max.y, c.z));
    pts.push(Vec3::new(c.x, c.y, aabb_min.z));
    pts.push(Vec3::new(c.x, c.y, aabb_max.z));

    let remaining = MAX_TELEMETRY_POINTS.saturating_sub(pts.len());
    if remaining > 0 && !tris.is_empty() {
        let step = (tris.len() / remaining).max(1);
        for tri in tris.iter().step_by(step).take(remaining) {
            pts.push(Vec3::from_array(tri.a));
        }
    }
    pts
}
