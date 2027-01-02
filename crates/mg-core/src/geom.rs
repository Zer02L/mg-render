//! Shared low-level geometry, mesh ABI, octahedral normal, and color-flag primitives
//! with no upward dependency on `scene` or `assets`.

use bytemuck::{Pod, Zeroable};
use glam::{Mat3, Vec3};

/// Bit 24 marks an unshaded flat "ink" color.
pub const INK_FLAG: u32 = 0x0100_0000;

/// Bit 0 on `MeshTriangle::flags` marks smooth vertex normals encoded in `na`, `nb`, `nc`.
pub const MESH_TRI_SMOOTH_NORMAL: u32 = 1;

/// Bit 2 on `InstanceData::flags` marks packed per-instance PBR parameters in bits `16..32`.
pub const INST_FLAG_PBR: u32 = 4;

/// Mark an RGB hex color as unshaded flat "ink".
#[inline]
pub fn ink(color: u32) -> u32 {
    INK_FLAG | (color & 0x00ff_ffff)
}

/// Optional per-instance PBR material override packed into 20 bits of `InstanceData::flags`
/// (zero struct size growth, stays 80 B):
/// bits 4..8 = clearcoat (0..1), bits 16..20 = roughness, 20..24 = metallic, 24..28 = ao, 28..32 = emissive.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PbrMaterial {
    pub roughness: f32,
    pub metallic: f32,
    pub ao: f32,
    pub emissive: f32,
    pub clearcoat: f32,
}

impl Default for PbrMaterial {
    fn default() -> Self {
        Self {
            roughness: 0.36,
            metallic: 0.08,
            ao: 1.0,
            emissive: 0.0,
            clearcoat: 0.0,
        }
    }
}

impl PbrMaterial {
    pub fn pack_instance_flags(self) -> u32 {
        let r = (((self.roughness.clamp(0.04, 1.0) - 0.04) / 0.96) * 15.0)
            .round()
            .clamp(0.0, 15.0) as u32;
        let m = (self.metallic.clamp(0.0, 1.0) * 15.0)
            .round()
            .clamp(0.0, 15.0) as u32;
        let ao = (self.ao.clamp(0.0, 1.0) * 15.0).round().clamp(0.0, 15.0) as u32;
        let em = (self.emissive.clamp(0.0, 1.0) * 15.0)
            .round()
            .clamp(0.0, 15.0) as u32;
        let cc = (self.clearcoat.clamp(0.0, 1.0) * 15.0)
            .round()
            .clamp(0.0, 15.0) as u32;
        INST_FLAG_PBR | (cc << 4) | (r << 16) | (m << 20) | (ao << 24) | (em << 28)
    }

    pub fn unpack_instance_flags(flags: u32) -> Self {
        if (flags & INST_FLAG_PBR) == 0 {
            return Self::default();
        }
        let cc = ((flags >> 4) & 0xF) as f32 / 15.0;
        let r = 0.04 + (((flags >> 16) & 0xF) as f32 / 15.0) * 0.96;
        let m = ((flags >> 20) & 0xF) as f32 / 15.0;
        let ao = ((flags >> 24) & 0xF) as f32 / 15.0;
        let em = ((flags >> 28) & 0xF) as f32 / 15.0;
        Self {
            roughness: r,
            metallic: m,
            ao,
            emissive: em,
            clearcoat: cc,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct MeshId(pub u32);

/// GPU-aligned retained mesh triangle matching `preview.wgsl` storage buffer layout (64 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct MeshTriangle {
    pub a: [f32; 3],
    pub color: u32, // sRGB 0x00RRGGBB (or INK_FLAG | rgb)
    pub b: [f32; 3],
    pub na: u32, // octahedral snorm16x2 packed normal
    pub c: [f32; 3],
    pub nb: u32,    // octahedral snorm16x2 packed normal
    pub nc: u32,    // octahedral snorm16x2 packed normal
    pub flags: u32, // bit 0: MESH_TRI_SMOOTH_NORMAL
    pub _pad: [u32; 2],
}

const _: () = assert!(std::mem::size_of::<MeshTriangle>() == 64);

/// Encode a unit vector into packed octahedral `snorm16x2` (`x` low 16 bits, `y` high 16 bits),
/// matching WGSL `unpack2x16snorm`.
pub fn encode_oct_normal(n: Vec3) -> u32 {
    let n = if n.is_finite() && n.length_squared() > 1e-12 {
        n.normalize()
    } else {
        Vec3::Y
    };
    let l1 = n.x.abs() + n.y.abs() + n.z.abs();
    let mut ox = n.x / l1;
    let mut oy = n.y / l1;
    if n.z < 0.0 {
        let tx = (1.0 - oy.abs()) * if ox >= 0.0 { 1.0 } else { -1.0 };
        let ty = (1.0 - ox.abs()) * if oy >= 0.0 { 1.0 } else { -1.0 };
        ox = tx;
        oy = ty;
    }
    let ix = (ox.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    let iy = (oy.clamp(-1.0, 1.0) * 32767.0).round() as i16;
    (ix as u16 as u32) | ((iy as u16 as u32) << 16)
}

/// Decode a packed octahedral `snorm16x2` normal into a unit `Vec3`.
pub fn decode_oct_normal(packed: u32) -> Vec3 {
    let ix = (packed & 0xffff) as u16 as i16;
    let iy = (packed >> 16) as u16 as i16;
    let ox = (ix as f32 / 32767.0).clamp(-1.0, 1.0);
    let oy = (iy as f32 / 32767.0).clamp(-1.0, 1.0);
    let z = 1.0 - ox.abs() - oy.abs();
    let (x, y) = if z < 0.0 {
        (
            (1.0 - oy.abs()) * if ox >= 0.0 { 1.0 } else { -1.0 },
            (1.0 - ox.abs()) * if oy >= 0.0 { 1.0 } else { -1.0 },
        )
    } else {
        (ox, oy)
    };
    let v = Vec3::new(x, y, z);
    let len = v.length();
    if len > 1e-8 { v / len } else { Vec3::Y }
}

/// Cofactor matrix (scaled inverse-transpose) for transforming normals across non-uniform scales.
pub fn cofactor_mat3(m: Mat3) -> Mat3 {
    Mat3::from_cols(
        m.y_axis.cross(m.z_axis),
        m.z_axis.cross(m.x_axis),
        m.x_axis.cross(m.y_axis),
    )
}

/// Sign-preserving normal matrix (`sign(det(m)) * cofactor(m)`), numerically stable for small
/// scales without matrix inversion and preserving outward orientation under mirrored transforms.
pub fn normal_matrix(m: Mat3) -> Mat3 {
    let cof = cofactor_mat3(m);
    if m.x_axis.dot(cof.x_axis) < 0.0 {
        -cof
    } else {
        cof
    }
}

/// Enumerate the 8 corners of an axis-aligned bounding box.
#[inline]
pub fn aabb_corners(min_v: Vec3, max_v: Vec3) -> [Vec3; 8] {
    [
        Vec3::new(min_v.x, min_v.y, min_v.z),
        Vec3::new(max_v.x, min_v.y, min_v.z),
        Vec3::new(min_v.x, max_v.y, min_v.z),
        Vec3::new(max_v.x, max_v.y, min_v.z),
        Vec3::new(min_v.x, min_v.y, max_v.z),
        Vec3::new(max_v.x, min_v.y, max_v.z),
        Vec3::new(min_v.x, max_v.y, max_v.z),
        Vec3::new(max_v.x, max_v.y, max_v.z),
    ]
}
