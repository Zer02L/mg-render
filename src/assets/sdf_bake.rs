//! One-shot pure-Rust Surface Nets SDF → Triangle Mesh baker.
//!
//! Bakes smooth CSG shapes (sphere, box, round_box, cylinder, torus, capsule) with boolean
//! operations (`union`, `smooth_union`, `subtract`, `smooth_subtract`, `intersect`,
//! `smooth_intersect`) into a retained `MeshId` with smooth central-difference normals.
//! Runs once per unique SDF spec/resolution and works identically across all 7 render passes,
//! `--cpu-raster`, and `--pathtrace`.

use anyhow::{Result, bail};
use glam::Vec3;

use crate::scene::{MESH_TRI_SMOOTH_NORMAL, MeshTriangle, encode_oct_normal};
use crate::sha256::sha256_bytes;

pub const DEFAULT_SDF_RES: usize = 36;
pub const MIN_SDF_RES: usize = 12;
pub const MAX_SDF_RES: usize = 96;
pub const MAX_SDF_NODES: usize = 64;

#[derive(Clone, Debug)]
pub enum SdfShape {
    Sphere {
        center: Vec3,
        radius: f32,
    },
    Box {
        center: Vec3,
        half: Vec3,
        radius: f32,
    },
    Cylinder {
        center: Vec3,
        radius: f32,
        half_height: f32,
    },
    Torus {
        center: Vec3,
        major: f32,
        minor: f32,
    },
    Capsule {
        a: Vec3,
        b: Vec3,
        radius: f32,
    },
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SdfOp {
    #[default]
    Union,
    SmoothUnion,
    Subtract,
    SmoothSubtract,
    Intersect,
    SmoothIntersect,
}

impl SdfOp {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "union" | "add" => Ok(Self::Union),
            "smooth_union" | "smin" | "blend" => Ok(Self::SmoothUnion),
            "subtract" | "sub" | "diff" => Ok(Self::Subtract),
            "smooth_subtract" | "ssub" => Ok(Self::SmoothSubtract),
            "intersect" | "and" => Ok(Self::Intersect),
            "smooth_intersect" | "sand" => Ok(Self::SmoothIntersect),
            other => bail!(
                "invalid SDF op {other:?}; expected union, smooth_union, subtract, smooth_subtract, intersect, or smooth_intersect"
            ),
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::Union => 0,
            Self::SmoothUnion => 1,
            Self::Subtract => 2,
            Self::SmoothSubtract => 3,
            Self::Intersect => 4,
            Self::SmoothIntersect => 5,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SdfNode {
    pub shape: SdfShape,
    pub op: SdfOp,
    /// Smoothness factor `k` in metres for `smooth_*` boolean ops.
    pub k: f32,
}

impl SdfNode {
    pub fn sphere(center: Vec3, radius: f32) -> Self {
        Self {
            shape: SdfShape::Sphere { center, radius },
            op: SdfOp::Union,
            k: 0.0,
        }
    }

    pub fn box_shape(center: Vec3, half: Vec3, radius: f32) -> Self {
        Self {
            shape: SdfShape::Box {
                center,
                half,
                radius,
            },
            op: SdfOp::Union,
            k: 0.0,
        }
    }

    pub fn torus(center: Vec3, major: f32, minor: f32) -> Self {
        Self {
            shape: SdfShape::Torus {
                center,
                major,
                minor,
            },
            op: SdfOp::Union,
            k: 0.0,
        }
    }

    pub fn capsule(a: Vec3, b: Vec3, radius: f32) -> Self {
        Self {
            shape: SdfShape::Capsule { a, b, radius },
            op: SdfOp::Union,
            k: 0.0,
        }
    }

    pub fn cylinder(center: Vec3, radius: f32, half_height: f32) -> Self {
        Self {
            shape: SdfShape::Cylinder {
                center,
                radius,
                half_height,
            },
            op: SdfOp::Union,
            k: 0.0,
        }
    }

    pub fn with_op(mut self, op: SdfOp, k: f32) -> Self {
        self.op = op;
        self.k = k.max(0.0);
        self
    }
}

fn eval_shape(shape: &SdfShape, p: Vec3) -> f32 {
    match *shape {
        SdfShape::Sphere { center, radius } => (p - center).length() - radius,
        SdfShape::Box {
            center,
            half,
            radius,
        } => {
            let q = (p - center).abs() - (half - Vec3::splat(radius)).max(Vec3::ZERO);
            q.max(Vec3::ZERO).length() + q.x.max(q.y.max(q.z)).min(0.0) - radius
        }
        SdfShape::Cylinder {
            center,
            radius,
            half_height,
        } => {
            let rel = p - center;
            let dx = (rel.x * rel.x + rel.z * rel.z).sqrt() - radius;
            let dy = rel.y.abs() - half_height;
            dx.max(dy).min(0.0) + Vec3::new(dx.max(0.0), dy.max(0.0), 0.0).length()
        }
        SdfShape::Torus {
            center,
            major,
            minor,
        } => {
            let rel = p - center;
            let qx = (rel.x * rel.x + rel.z * rel.z).sqrt() - major;
            (qx * qx + rel.y * rel.y).sqrt() - minor
        }
        SdfShape::Capsule { a, b, radius } => {
            let pa = p - a;
            let ba = b - a;
            let h = (pa.dot(ba) / ba.length_squared().max(1e-8)).clamp(0.0, 1.0);
            (pa - ba * h).length() - radius
        }
    }
}

fn smin(a: f32, b: f32, k: f32) -> f32 {
    if k <= 1e-6 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

fn smax(a: f32, b: f32, k: f32) -> f32 {
    -smin(-a, -b, k)
}

pub fn eval_sdf(nodes: &[SdfNode], p: Vec3) -> f32 {
    let mut d = f32::INFINITY;
    for (idx, node) in nodes.iter().enumerate() {
        let nd = eval_shape(&node.shape, p);
        if idx == 0 {
            d = nd;
            continue;
        }
        d = match node.op {
            SdfOp::Union => d.min(nd),
            SdfOp::SmoothUnion => smin(d, nd, node.k),
            SdfOp::Subtract => d.max(-nd),
            SdfOp::SmoothSubtract => smax(d, -nd, node.k),
            SdfOp::Intersect => d.max(nd),
            SdfOp::SmoothIntersect => smax(d, nd, node.k),
        };
    }
    d
}

fn sdf_normal(nodes: &[SdfNode], p: Vec3, eps: f32) -> Vec3 {
    let e = eps.max(1e-4);
    let dx = eval_sdf(nodes, p + Vec3::X * e) - eval_sdf(nodes, p - Vec3::X * e);
    let dy = eval_sdf(nodes, p + Vec3::Y * e) - eval_sdf(nodes, p - Vec3::Y * e);
    let dz = eval_sdf(nodes, p + Vec3::Z * e) - eval_sdf(nodes, p - Vec3::Z * e);
    let g = Vec3::new(dx, dy, dz);
    if g.length_squared() > 1e-12 {
        g.normalize()
    } else {
        Vec3::Y
    }
}

pub fn sdf_cache_key(nodes: &[SdfNode], res: usize, bmin: Vec3, bmax: Vec3) -> String {
    let mut raw = Vec::with_capacity(nodes.len() * 48 + 32);
    raw.extend_from_slice(b"sdf-sn-v1");
    raw.extend_from_slice(&(res as u32).to_le_bytes());
    for v in [bmin, bmax] {
        for c in v.to_array() {
            raw.extend_from_slice(&c.to_bits().to_le_bytes());
        }
    }
    for n in nodes {
        raw.push(n.op.code());
        raw.extend_from_slice(&n.k.to_bits().to_le_bytes());
        let push_f = |buf: &mut Vec<u8>, f: f32| buf.extend_from_slice(&f.to_bits().to_le_bytes());
        let push_v = |buf: &mut Vec<u8>, v: Vec3| {
            push_f(buf, v.x);
            push_f(buf, v.y);
            push_f(buf, v.z);
        };
        match n.shape {
            SdfShape::Sphere { center, radius } => {
                raw.push(0);
                push_v(&mut raw, center);
                push_f(&mut raw, radius);
            }
            SdfShape::Box {
                center,
                half,
                radius,
            } => {
                raw.push(1);
                push_v(&mut raw, center);
                push_v(&mut raw, half);
                push_f(&mut raw, radius);
            }
            SdfShape::Cylinder {
                center,
                radius,
                half_height,
            } => {
                raw.push(2);
                push_v(&mut raw, center);
                push_f(&mut raw, radius);
                push_f(&mut raw, half_height);
            }
            SdfShape::Torus {
                center,
                major,
                minor,
            } => {
                raw.push(3);
                push_v(&mut raw, center);
                push_f(&mut raw, major);
                push_f(&mut raw, minor);
            }
            SdfShape::Capsule { a, b, radius } => {
                raw.push(4);
                push_v(&mut raw, a);
                push_v(&mut raw, b);
                push_f(&mut raw, radius);
            }
        }
    }
    format!("proc:sdf:{}", sha256_bytes(&raw))
}

pub fn auto_sdf_bounds(nodes: &[SdfNode]) -> (Vec3, Vec3) {
    let mut bmin = Vec3::splat(f32::INFINITY);
    let mut bmax = Vec3::splat(f32::NEG_INFINITY);
    let mut pad = 0.15f32;
    for node in nodes {
        if node.k > 0.0 {
            pad = pad.max(node.k * 0.75 + 0.1);
        }
        let (nmin, nmax) = match node.shape {
            SdfShape::Sphere { center, radius } => {
                (center - Vec3::splat(radius), center + Vec3::splat(radius))
            }
            SdfShape::Box { center, half, .. } => (center - half, center + half),
            SdfShape::Cylinder {
                center,
                radius,
                half_height,
            } => {
                let ext = Vec3::new(radius, half_height, radius);
                (center - ext, center + ext)
            }
            SdfShape::Torus {
                center,
                major,
                minor,
            } => {
                let ext = Vec3::new(major + minor, minor, major + minor);
                (center - ext, center + ext)
            }
            SdfShape::Capsule { a, b, radius } => (
                a.min(b) - Vec3::splat(radius),
                a.max(b) + Vec3::splat(radius),
            ),
        };
        if !matches!(node.op, SdfOp::Subtract | SdfOp::SmoothSubtract) || bmin.x.is_infinite() {
            bmin = bmin.min(nmin);
            bmax = bmax.max(nmax);
        }
    }
    if !bmin.is_finite() || !bmax.is_finite() {
        return (Vec3::splat(-1.5), Vec3::splat(1.5));
    }
    let ext = (bmax - bmin).max(Vec3::splat(0.1));
    let margin = pad.max(ext.max_element() * 0.08);
    (bmin - Vec3::splat(margin), bmax + Vec3::splat(margin))
}

const CUBE_EDGES: [[usize; 2]; 12] = [
    [0, 1],
    [2, 3],
    [4, 5],
    [6, 7],
    [0, 2],
    [1, 3],
    [4, 6],
    [5, 7],
    [0, 4],
    [1, 5],
    [2, 6],
    [3, 7],
];

const CORNER_OFF: [[usize; 3]; 8] = [
    [0, 0, 0],
    [1, 0, 0],
    [0, 1, 0],
    [1, 1, 0],
    [0, 0, 1],
    [1, 0, 1],
    [0, 1, 1],
    [1, 1, 1],
];

/// Extract a smooth indexed triangle soup from an SDF using Surface Nets.
pub fn bake_sdf_surface_nets(
    nodes: &[SdfNode],
    resolution: usize,
    bounds: Option<(Vec3, Vec3)>,
) -> Result<(Vec<MeshTriangle>, Vec3, Vec3)> {
    if nodes.is_empty() {
        bail!("SDF bake requires at least 1 shape node");
    }
    if nodes.len() > MAX_SDF_NODES {
        bail!(
            "SDF node count ({}) exceeds MAX_SDF_NODES ({MAX_SDF_NODES})",
            nodes.len()
        );
    }
    if !(MIN_SDF_RES..=MAX_SDF_RES).contains(&resolution) {
        bail!("SDF resolution ({resolution}) must be in {MIN_SDF_RES}..={MAX_SDF_RES}");
    }
    let (bmin, bmax) = bounds.unwrap_or_else(|| auto_sdf_bounds(nodes));
    let size = bmax - bmin;
    if !bmin.is_finite() || !bmax.is_finite() || size.x <= 1e-4 || size.y <= 1e-4 || size.z <= 1e-4
    {
        bail!("SDF bounds must be finite and have positive extent");
    }

    let n = resolution;
    let np = n + 1;
    let step = size / (n as f32);
    let idx_s = |x: usize, y: usize, z: usize| (z * np + y) * np + x;
    let idx_c = |x: usize, y: usize, z: usize| (z * n + y) * n + x;

    let mut field = vec![0.0f32; np * np * np];
    for z in 0..np {
        let pz = bmin.z + z as f32 * step.z;
        for y in 0..np {
            let py = bmin.y + y as f32 * step.y;
            for x in 0..np {
                let px = bmin.x + x as f32 * step.x;
                field[idx_s(x, y, z)] = eval_sdf(nodes, Vec3::new(px, py, pz));
            }
        }
    }

    let mut cell_vert = vec![u32::MAX; n * n * n];
    let mut verts: Vec<(Vec3, Vec3)> = Vec::new();
    let grad_eps = step.min_element() * 0.5;

    for z in 0..n {
        for y in 0..n {
            for x in 0..n {
                let mut d = [0.0f32; 8];
                let mut mask = 0u8;
                for i in 0..8 {
                    let [ox, oy, oz] = CORNER_OFF[i];
                    let val = field[idx_s(x + ox, y + oy, z + oz)];
                    d[i] = val;
                    if val < 0.0 {
                        mask |= 1u8 << i;
                    }
                }
                if mask == 0 || mask == 0xff {
                    continue;
                }
                let mut sum = Vec3::ZERO;
                let mut count = 0u32;
                for [c0, c1] in CUBE_EDGES {
                    let d0 = d[c0];
                    let d1 = d[c1];
                    if (d0 < 0.0) == (d1 < 0.0) {
                        continue;
                    }
                    let denom = d0 - d1;
                    let t = if denom.abs() > 1e-8 {
                        (d0 / denom).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let p0 = Vec3::new(
                        (x + CORNER_OFF[c0][0]) as f32,
                        (y + CORNER_OFF[c0][1]) as f32,
                        (z + CORNER_OFF[c0][2]) as f32,
                    );
                    let p1 = Vec3::new(
                        (x + CORNER_OFF[c1][0]) as f32,
                        (y + CORNER_OFF[c1][1]) as f32,
                        (z + CORNER_OFF[c1][2]) as f32,
                    );
                    sum += p0.lerp(p1, t);
                    count += 1;
                }
                if count > 0 {
                    let pos = bmin + (sum / count as f32) * step;
                    let norm = sdf_normal(nodes, pos, grad_eps);
                    cell_vert[idx_c(x, y, z)] = verts.len() as u32;
                    verts.push((pos, norm));
                }
            }
        }
    }

    let white = 0x00ff_ffff_u32;
    let mut tris = Vec::new();
    let mut mesh_min = Vec3::splat(f32::INFINITY);
    let mut mesh_max = Vec3::splat(f32::NEG_INFINITY);

    let mut emit_quad = |i0: u32, i1: u32, i2: u32, i3: u32, flip: bool| {
        if i0 == u32::MAX || i1 == u32::MAX || i2 == u32::MAX || i3 == u32::MAX {
            return;
        }
        let (q0, q1, q2, q3) = if flip {
            (i0, i3, i2, i1)
        } else {
            (i0, i1, i2, i3)
        };
        let push = |out: &mut Vec<MeshTriangle>, a: u32, b: u32, c: u32| {
            let (pa, na) = verts[a as usize];
            let (pb, nb) = verts[b as usize];
            let (pc, nc) = verts[c as usize];
            if (pb - pa).cross(pc - pa).length_squared() < 1e-12 {
                return;
            }
            out.push(MeshTriangle {
                a: pa.to_array(),
                color: white,
                b: pb.to_array(),
                na: encode_oct_normal(na),
                c: pc.to_array(),
                nb: encode_oct_normal(nb),
                nc: encode_oct_normal(nc),
                flags: MESH_TRI_SMOOTH_NORMAL,
                _pad: [0; 2],
            });
        };
        push(&mut tris, q0, q1, q2);
        push(&mut tris, q0, q2, q3);
    };

    for (p, _) in &verts {
        mesh_min = mesh_min.min(*p);
        mesh_max = mesh_max.max(*p);
    }

    // X-aligned edges (y in 1..n, z in 1..n)
    for z in 1..n {
        for y in 1..n {
            for x in 0..n {
                let d0 = field[idx_s(x, y, z)];
                let d1 = field[idx_s(x + 1, y, z)];
                if (d0 < 0.0) != (d1 < 0.0) {
                    emit_quad(
                        cell_vert[idx_c(x, y - 1, z - 1)],
                        cell_vert[idx_c(x, y, z - 1)],
                        cell_vert[idx_c(x, y, z)],
                        cell_vert[idx_c(x, y - 1, z)],
                        d0 >= 0.0,
                    );
                }
            }
        }
    }
    // Y-aligned edges
    for z in 1..n {
        for y in 0..n {
            for x in 1..n {
                let d0 = field[idx_s(x, y, z)];
                let d1 = field[idx_s(x, y + 1, z)];
                if (d0 < 0.0) != (d1 < 0.0) {
                    emit_quad(
                        cell_vert[idx_c(x - 1, y, z - 1)],
                        cell_vert[idx_c(x - 1, y, z)],
                        cell_vert[idx_c(x, y, z)],
                        cell_vert[idx_c(x, y, z - 1)],
                        d0 >= 0.0,
                    );
                }
            }
        }
    }
    // Z-aligned edges
    for z in 0..n {
        for y in 1..n {
            for x in 1..n {
                let d0 = field[idx_s(x, y, z)];
                let d1 = field[idx_s(x, y, z + 1)];
                if (d0 < 0.0) != (d1 < 0.0) {
                    emit_quad(
                        cell_vert[idx_c(x - 1, y - 1, z)],
                        cell_vert[idx_c(x, y - 1, z)],
                        cell_vert[idx_c(x, y, z)],
                        cell_vert[idx_c(x - 1, y, z)],
                        d0 >= 0.0,
                    );
                }
            }
        }
    }

    if tris.is_empty() {
        bail!("SDF bake produced 0 triangles (surface is empty inside bounds)");
    }
    Ok((tris, mesh_min, mesh_max))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_nets_bakes_smooth_boolean_sdf() {
        let nodes = vec![
            SdfNode::sphere(Vec3::new(-0.35, 0.0, 0.0), 0.7),
            SdfNode::sphere(Vec3::new(0.35, 0.0, 0.0), 0.7).with_op(SdfOp::SmoothUnion, 0.3),
            SdfNode::box_shape(Vec3::new(0.0, 0.0, 0.6), Vec3::splat(0.35), 0.05)
                .with_op(SdfOp::Subtract, 0.0),
        ];
        let (tris, bmin, bmax) = bake_sdf_surface_nets(&nodes, 28, None).unwrap();
        assert!(tris.len() > 200, "expected dense mesh, got {}", tris.len());
        assert!(bmin.x < -0.9 && bmax.x > 0.9);
        assert!(tris.iter().all(|t| t.flags == MESH_TRI_SMOOTH_NORMAL));
    }
}
