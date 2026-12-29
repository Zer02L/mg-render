use glam::Vec3;
use std::collections::HashSet;

use crate::geom::{MESH_TRI_SMOOTH_NORMAL, MeshTriangle, aabb_corners, encode_oct_normal};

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

#[allow(
    clippy::too_many_arguments,
    reason = "explicit geometry builder parameters keep call sites flat and clear"
)]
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

/// Build a surface of revolution around the Y axis from 2D `(radius, y)` profile points.
/// Generates smooth analytical vertex normals matching `preview.wgsl` and `--cpu-raster`.
pub(crate) fn build_lathe_mesh(
    profile: &[(f32, f32)],
    segments: usize,
    close_caps: bool,
) -> (Vec<MeshTriangle>, Vec3, Vec3) {
    let white = 0x00ff_ffff_u32;
    let n = segments.clamp(6, 64);
    let mut tris = Vec::new();
    if profile.len() < 2 {
        return (tris, Vec3::ZERO, Vec3::ZERO);
    }

    // Estimate per-point outward 2D normals (dr, dy) along profile.
    let mut pnorms: Vec<(f32, f32)> = Vec::with_capacity(profile.len());
    for i in 0..profile.len() {
        let (r0, y0) = profile[i.saturating_sub(1)];
        let (r1, y1) = profile[(i + 1).min(profile.len() - 1)];
        let dr = r1 - r0;
        let dy = y1 - y0;
        let len = (dr * dr + dy * dy).sqrt().max(1e-6);
        // Outward normal for bottom-to-top profile is (dy, -dr).
        pnorms.push((dy / len, -dr / len));
    }

    for j in 0..profile.len() - 1 {
        let (r0, y0) = (profile[j].0.max(0.0), profile[j].1);
        let (r1, y1) = (profile[j + 1].0.max(0.0), profile[j + 1].1);
        let (nr0, ny0) = pnorms[j];
        let (nr1, ny1) = pnorms[j + 1];
        for i in 0..n {
            let a0 = std::f32::consts::TAU * (i as f32 / n as f32);
            let a1 = std::f32::consts::TAU * ((i + 1) as f32 / n as f32);
            let (s0, c0) = a0.sin_cos();
            let (s1, c1) = a1.sin_cos();
            let p00 = Vec3::new(r0 * s0, y0, r0 * c0);
            let p01 = Vec3::new(r0 * s1, y0, r0 * c1);
            let p10 = Vec3::new(r1 * s0, y1, r1 * c0);
            let p11 = Vec3::new(r1 * s1, y1, r1 * c1);
            let n00 = Vec3::new(nr0 * s0, ny0, nr0 * c0).normalize_or_zero();
            let n01 = Vec3::new(nr0 * s1, ny0, nr0 * c1).normalize_or_zero();
            let n10 = Vec3::new(nr1 * s0, ny1, nr1 * c0).normalize_or_zero();
            let n11 = Vec3::new(nr1 * s1, ny1, nr1 * c1).normalize_or_zero();
            if r0 > 1e-5 {
                push_smooth_tri(&mut tris, p00, n00, p01, n01, p11, n11, white);
            }
            if r1 > 1e-5 {
                push_smooth_tri(&mut tris, p00, n00, p11, n11, p10, n10, white);
            }
        }
    }
    if close_caps {
        let (r_bot, y_bot) = (profile[0].0.max(0.0), profile[0].1);
        if r_bot > 1e-4 {
            let c = Vec3::new(0.0, y_bot, 0.0);
            for i in 0..n {
                let a0 = std::f32::consts::TAU * (i as f32 / n as f32);
                let a1 = std::f32::consts::TAU * ((i + 1) as f32 / n as f32);
                let p0 = Vec3::new(r_bot * a0.sin(), y_bot, r_bot * a0.cos());
                let p1 = Vec3::new(r_bot * a1.sin(), y_bot, r_bot * a1.cos());
                push_flat_tri(&mut tris, c, p1, p0, white);
            }
        }
        let last = profile[profile.len() - 1];
        let (r_top, y_top) = (last.0.max(0.0), last.1);
        if r_top > 1e-4 {
            let c = Vec3::new(0.0, y_top, 0.0);
            for i in 0..n {
                let a0 = std::f32::consts::TAU * (i as f32 / n as f32);
                let a1 = std::f32::consts::TAU * ((i + 1) as f32 / n as f32);
                let p0 = Vec3::new(r_top * a0.sin(), y_top, r_top * a0.cos());
                let p1 = Vec3::new(r_top * a1.sin(), y_top, r_top * a1.cos());
                push_flat_tri(&mut tris, c, p0, p1, white);
            }
        }
    }
    let (aabb_min, aabb_max) = compute_aabb(&tris);
    (tris, aabb_min, aabb_max)
}

/// Extrude a 2D `(x, y)` polygon along Z in `[-depth/2, +depth/2]` with optional chamfer bevel.
pub(crate) fn build_extrude_mesh(
    poly: &[(f32, f32)],
    depth: f32,
    bevel: f32,
) -> (Vec<MeshTriangle>, Vec3, Vec3) {
    let white = 0x00ff_ffff_u32;
    let mut tris = Vec::new();
    let n = poly.len();
    if n < 3 {
        return (tris, Vec3::ZERO, Vec3::ZERO);
    }
    let half = depth.max(0.002) * 0.5;
    let bev = bevel.max(0.0).min(half * 0.45);
    let mut cx = 0.0_f32;
    let mut cy = 0.0_f32;
    for &(x, y) in poly {
        cx += x;
        cy += y;
    }
    cx /= n as f32;
    cy /= n as f32;

    let inset = |x: f32, y: f32, d: f32| -> (f32, f32) {
        let vx = x - cx;
        let vy = y - cy;
        let len = (vx * vx + vy * vy).sqrt();
        if len <= d + 1e-5 {
            (cx, cy)
        } else {
            let s = (len - d) / len;
            (cx + vx * s, cy + vy * s)
        }
    };

    let f_inner: Vec<Vec3> = poly
        .iter()
        .map(|&(x, y)| {
            let (ix, iy) = if bev > 0.0 { inset(x, y, bev) } else { (x, y) };
            Vec3::new(ix, iy, half)
        })
        .collect();
    let b_inner: Vec<Vec3> = f_inner.iter().map(|p| Vec3::new(p.x, p.y, -half)).collect();
    let f_outer: Vec<Vec3> = poly
        .iter()
        .map(|&(x, y)| Vec3::new(x, y, half - bev))
        .collect();
    let b_outer: Vec<Vec3> = poly
        .iter()
        .map(|&(x, y)| Vec3::new(x, y, -half + bev))
        .collect();

    // Caps (fan from centroid — clean for convex & star-shaped polygons).
    let fc = Vec3::new(cx, cy, half);
    let bc = Vec3::new(cx, cy, -half);
    for i in 0..n {
        let j = (i + 1) % n;
        push_flat_tri(&mut tris, fc, f_inner[i], f_inner[j], white);
        push_flat_tri(&mut tris, bc, b_inner[j], b_inner[i], white);
        if bev > 1e-5 {
            push_flat_quad(
                &mut tris, f_inner[i], f_outer[i], f_outer[j], f_inner[j], white,
            );
            push_flat_quad(
                &mut tris, b_outer[i], b_inner[i], b_inner[j], b_outer[j], white,
            );
        }
        push_flat_quad(
            &mut tris, f_outer[i], b_outer[i], b_outer[j], f_outer[j], white,
        );
    }

    let (aabb_min, aabb_max) = compute_aabb(&tris);
    (tris, aabb_min, aabb_max)
}
