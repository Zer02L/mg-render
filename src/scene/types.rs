use bytemuck::{Pod, Zeroable};
use clap::ValueEnum;
use glam::{Mat3, Mat4, Vec3};
use serde::Serialize;

use super::math::Frame;

/// Semantic group IDs for matte passes, shadows, and clean-plate filtering.
pub mod group {
    pub const GROUND: u32 = 0;
    pub const SET: u32 = 1;
    pub const PROP: u32 = 2;
    pub const LEAD: u32 = 4;
    pub const SECOND: u32 = 8;
    pub const CROWD: u32 = 9;
    pub const FX: u32 = 10;
    pub const BACKDROP: u32 = 11;
}

/// Hard per-frame immediate triangle cap (2M * 48 B = 96 MiB, inside WebGPU's 128 MiB default storage limit).
pub const MAX_TRIANGLES: usize = 2_000_000;

/// Hard per-frame instance cap (200k * 80 B = 16 MiB).
pub const MAX_INSTANCES: usize = 200_000;

/// Hard per-frame effective (immediate + instanced) triangle cap.
pub const MAX_EFFECTIVE_TRIANGLES: usize = 20_000_000;

/// Bit 24 marks an unshaded flat "ink" color.
pub const INK_FLAG: u32 = 0x0100_0000;

/// Bit 0 on `MeshTriangle::flags` marks smooth vertex normals encoded in `na`, `nb`, `nc`.
pub const MESH_TRI_SMOOTH_NORMAL: u32 = 1;

/// Bit 0 on `InstanceData::flags` replaces mesh triangle colors with `tint`.
pub const INST_FLAG_OVERRIDE_COLOR: u32 = 1;

/// Bit 1 on `InstanceData::flags` enables planar shadow projection for the instance.
pub const INST_FLAG_CAST_SHADOW: u32 = 2;

/// Bit 2 on `InstanceData::flags` marks packed per-instance PBR parameters in bits `16..32`.
pub const INST_FLAG_PBR: u32 = 4;

/// Optional per-instance PBR material override packed into 16 bits of `InstanceData::flags`
/// (zero struct size growth, stays 80 B).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PbrMaterial {
    pub roughness: f32,
    pub metallic: f32,
    pub ao: f32,
    pub emissive: f32,
}

impl Default for PbrMaterial {
    fn default() -> Self {
        Self {
            roughness: 0.36,
            metallic: 0.08,
            ao: 1.0,
            emissive: 0.0,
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
        INST_FLAG_PBR | (r << 16) | (m << 20) | (ao << 24) | (em << 28)
    }

    pub fn unpack_instance_flags(flags: u32) -> Self {
        if (flags & INST_FLAG_PBR) == 0 {
            return Self::default();
        }
        let r = 0.04 + (((flags >> 16) & 0xF) as f32 / 15.0) * 0.96;
        let m = ((flags >> 20) & 0xF) as f32 / 15.0;
        let ao = ((flags >> 24) & 0xF) as f32 / 15.0;
        let em = ((flags >> 28) & 0xF) as f32 / 15.0;
        Self {
            roughness: r,
            metallic: m,
            ao,
            emissive: em,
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

/// GPU-aligned per-instance transform and material override matching `preview.wgsl` (80 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct InstanceData {
    pub model: [[f32; 4]; 4], // column-major glam::Mat4
    pub tint: u32,            // 0x00RRGGBB or INK_FLAG | rgb
    pub group: u32,           // semantic group ID
    pub tri_offset: u32,      // offset in mesh_triangles buffer
    pub flags: u32,           // bit 0: override color, bit 1: cast shadow
}

const _: () = assert!(std::mem::size_of::<InstanceData>() == 80);

/// CPU-side instance record pairing GPU `InstanceData` with its retained `MeshId` and triangle count.
#[derive(Copy, Clone, Debug)]
pub struct SceneInstance {
    pub mesh_id: MeshId,
    pub tri_count: u32,
    pub data: InstanceData,
}

/// GPU-aligned triangle matching `preview.wgsl` storage buffer layout (48 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct Triangle {
    pub a: [f32; 3],
    pub color: u32,
    pub b: [f32; 3],
    pub group: u32,
    pub c: [f32; 3],
    pub _pad: u32,
}

const _: () = assert!(std::mem::size_of::<Triangle>() == 48);

/// GPU-aligned camera and pass uniforms matching `preview.wgsl` (160 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct CameraUniforms {
    pub origin: [f32; 4],       // cam.xyz, focus_dist
    pub forward: [f32; 4],      // forward.xyz, near
    pub horizontal: [f32; 4],   // right.xyz, focal_px
    pub vertical: [f32; 4],     // up.xyz, far_fog
    pub light: [f32; 4],        // sun_dir.xyz, shadow_enabled
    pub horizon: [f32; 4],      // low_rgb (0..255), width
    pub zenith: [f32; 4],       // high_rgb (0..255), height
    pub settings: [u32; 4], // pass_id, is_shadow, tri_count, flags (bit0=guides, bit1=clean_filter)
    pub extra: [f32; 4], // ground_y, grid_spacing (0=off), depth_near (0=auto), depth_far (0=auto)
    pub ground_color: [f32; 4], // ground_rgb (0..255), is_ink (1.0 or 0.0)
}

const _: () = assert!(std::mem::size_of::<CameraUniforms>() == 160);

/// Shadow rendering strategy for `RenderPass::Guide` (control passes never receive shadows).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ShadowMode {
    /// Fast projected shadows onto the `ground_y` plane (default).
    #[default]
    Planar,
    /// Orthogonal depth shadow map (`2048x2048` GPU / `512x512` CPU) with 2x2 PCF.
    Map,
    /// Disable all shadow passes and shadow sampling.
    Off,
}

impl ShadowMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planar => "planar",
            Self::Map => "map",
            Self::Off => "off",
        }
    }
}

/// GPU-aligned shadow map uniforms bound at `@group(2) @binding(0)` (80 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct ShadowUniforms {
    pub light_vp: [[f32; 4]; 4], // 64 B: ortho world -> light clip [x:-1..1, y:-1..1, z:0..1]
    pub params: [f32; 4],        // 16 B: inv_shadow_res, normal_bias, shadow_strength, map_enabled
}

const _: () = assert!(std::mem::size_of::<ShadowUniforms>() == 80);

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderPass {
    #[default]
    Guide,
    Wire,
    Depth,
    Matte,
    Clean,
    Normal,
    Edge,
}

impl RenderPass {
    pub const fn shader_id(self) -> u32 {
        match self {
            Self::Guide | Self::Clean => 0,
            Self::Wire => 1,
            Self::Depth => 2,
            Self::Matte => 3,
            Self::Normal => 4,
            Self::Edge => 5,
        }
    }

    pub const fn is_clean(self) -> bool {
        matches!(self, Self::Clean)
    }

    /// Visual passes that benefit from MSAA and composition `--guides` overlays.
    /// Control-map passes (`depth`, `matte`, `normal`, `edge`) stay crisp 1x and uncontaminated.
    pub const fn is_visual(self) -> bool {
        matches!(self, Self::Guide | Self::Wire | Self::Clean)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Guide => "guide",
            Self::Wire => "wire",
            Self::Depth => "depth",
            Self::Matte => "matte",
            Self::Clean => "clean",
            Self::Normal => "normal",
            Self::Edge => "edge",
        }
    }
}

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

/// Typed parameters for `SceneData::push_instance`.
#[derive(Copy, Clone, Debug)]
pub struct InstanceSpec {
    pub mesh_id: MeshId,
    pub tri_offset: u32,
    pub tri_count: u32,
    pub model: Mat4,
    pub tint: u32,
    pub group: u32,
    pub override_color: bool,
    pub cast_shadow: bool,
    pub pbr_flags: u32,
}

/// Typed parameters for `SceneData::box_prim`.
#[derive(Copy, Clone, Debug)]
pub struct BoxSpec {
    pub frame: Frame,
    pub pos: Vec3,
    pub size: Vec3,
    pub color: u32,
    pub rot: Mat3,
    pub top_scale: Vec3,
    pub shear: f32,
}

/// Typed parameters for `SceneData::ball`.
#[derive(Copy, Clone, Debug)]
pub struct BallSpec {
    pub frame: Frame,
    pub pos: Vec3,
    pub size: Vec3,
    pub color: u32,
    pub rot: Mat3,
    pub segments: i32,
}

/// Typed parameters for `SceneData::tube` and `SceneData::beam`.
#[derive(Copy, Clone, Debug)]
pub struct TubeSpec {
    pub a: Vec3,
    pub b: Vec3,
    pub r1: f32,
    pub r2: f32,
    pub color: u32,
    pub segments: i32,
    pub flat: f32,
}

/// Typed parameters for axial primitives (`cylinder`, `cone`, `capsule`).
#[derive(Copy, Clone, Debug)]
pub struct AxialPrimSpec {
    pub frame: Frame,
    pub pos: Vec3,
    pub radius: f32,
    pub height: f32,
    pub color: u32,
    pub rot: Mat3,
    pub segments: i32,
}

/// Typed parameters for `SceneData::mannequin`.
#[derive(Copy, Clone, Debug)]
pub struct MannequinSpec {
    pub frame: Frame,
    pub pos: Vec3,
    pub height: f32,
    pub stride_phase: f32,
    pub lean: f32,
    pub color: u32,
    pub rot: Mat3,
    pub show_gaze: bool,
}
