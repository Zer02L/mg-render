use anyhow::{Result, bail};
use bytemuck::{Pod, Zeroable};
use clap::ValueEnum;
use glam::{Mat3, Vec3};
use serde::Serialize;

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

/// Hard per-frame triangle cap (2M * 48 B = 96 MiB, inside WebGPU's 128 MiB default storage limit).
pub const MAX_TRIANGLES: usize = 2_000_000;

/// Bit 24 marks an unshaded flat "ink" color.
pub const INK_FLAG: u32 = 0x0100_0000;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderPass {
    #[default]
    Guide,
    Wire,
    Depth,
    Matte,
    Clean,
}

impl RenderPass {
    pub const fn shader_id(self) -> u32 {
        match self {
            Self::Guide | Self::Clean => 0,
            Self::Wire => 1,
            Self::Depth => 2,
            Self::Matte => 3,
        }
    }

    pub const fn is_clean(self) -> bool {
        matches!(self, Self::Clean)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Guide => "guide",
            Self::Wire => "wire",
            Self::Depth => "depth",
            Self::Matte => "matte",
            Self::Clean => "clean",
        }
    }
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

/// GPU-aligned camera and pass uniforms matching `preview.wgsl` (128 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct CameraUniforms {
    pub origin: [f32; 4],     // cam.xyz, focus_dist
    pub forward: [f32; 4],    // forward.xyz, near
    pub horizontal: [f32; 4], // right.xyz, focal_px
    pub vertical: [f32; 4],   // up.xyz, far_fog
    pub light: [f32; 4],      // sun_dir.xyz, shadow_enabled
    pub horizon: [f32; 4],    // low_rgb (0..255), width
    pub zenith: [f32; 4],     // high_rgb (0..255), height
    pub settings: [u32; 4],   // pass_id, is_shadow, tri_count, flags
}

const _: () = assert!(std::mem::size_of::<CameraUniforms>() == 128);

/// Right-handed rotation basis helpers matching `cpp-motion-guide` conventions.
pub fn rx(angle: f32) -> Mat3 {
    let (s, c) = angle.sin_cos();
    Mat3::from_cols(Vec3::X, Vec3::new(0.0, c, s), Vec3::new(0.0, -s, c))
}

pub fn ry(angle: f32) -> Mat3 {
    let (s, c) = angle.sin_cos();
    Mat3::from_cols(Vec3::new(c, 0.0, -s), Vec3::Y, Vec3::new(s, 0.0, c))
}

pub fn rz(angle: f32) -> Mat3 {
    let (s, c) = angle.sin_cos();
    Mat3::from_cols(Vec3::new(c, s, 0.0), Vec3::new(-s, c, 0.0), Vec3::Z)
}

#[derive(Copy, Clone, Debug)]
pub struct Frame {
    pub origin: Vec3,
    pub basis: Mat3,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            origin: Vec3::ZERO,
            basis: Mat3::IDENTITY,
        }
    }
}

impl Frame {
    pub fn new(origin: Vec3, basis: Mat3) -> Self {
        Self { origin, basis }
    }

    pub fn transform_point(self, p: Vec3) -> Vec3 {
        self.origin + self.basis * p
    }

    pub fn at(self, offset: Vec3, rot: Mat3) -> Self {
        Self {
            origin: self.transform_point(offset),
            basis: self.basis * rot,
        }
    }
}

pub fn hex_to_rgb255(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xff) as f32,
        ((hex >> 8) & 0xff) as f32,
        (hex & 0xff) as f32,
    ]
}

pub fn pack_rgb(r: u32, g: u32, b: u32) -> u32 {
    ((r.min(255)) << 16) | ((g.min(255)) << 8) | b.min(255)
}

pub fn ink(color: u32) -> u32 {
    INK_FLAG | (color & 0x00ff_ffff)
}

pub fn noise_u32(mut i: u32) -> f32 {
    i ^= i >> 16;
    i = i.wrapping_mul(0x7feb_352d);
    i ^= i >> 15;
    i = i.wrapping_mul(0x846c_a68b);
    i ^= i >> 16;
    (i as f64 / 4_294_967_296.0) as f32
}

#[derive(Debug)]
pub struct SceneData {
    pub triangles: Vec<Triangle>,
    pub cam: Vec3,
    pub look: Vec3,
    pub lens_mm: f32,
    pub roll: f32,
    pub far_fog: f32,
    pub low_rgb: [f32; 3],
    pub high_rgb: [f32; 3],
    pub sun: Vec3,
    pub group: u32,
    pub shadows: bool,
    pub clean: bool,
    pub camera_set: bool,
}

impl Default for SceneData {
    fn default() -> Self {
        Self {
            triangles: Vec::with_capacity(16_384),
            cam: Vec3::new(0.0, 2.0, 8.0),
            look: Vec3::ZERO,
            lens_mm: 35.0,
            roll: 0.0,
            far_fog: 90.0,
            low_rgb: [232.0, 225.0, 206.0],
            high_rgb: [117.0, 133.0, 150.0],
            sun: Vec3::new(0.65, 0.83, 0.42),
            group: group::GROUND,
            shadows: true,
            clean: false,
            camera_set: false,
        }
    }
}

impl SceneData {
    pub fn reset(&mut self, clean: bool) {
        self.triangles.clear();
        self.cam = Vec3::new(0.0, 2.0, 8.0);
        self.look = Vec3::ZERO;
        self.lens_mm = 35.0;
        self.roll = 0.0;
        self.far_fog = 90.0;
        self.low_rgb = [232.0, 225.0, 206.0];
        self.high_rgb = [117.0, 133.0, 150.0];
        self.sun = Vec3::new(0.65, 0.83, 0.42);
        self.group = group::GROUND;
        self.shadows = true;
        self.clean = clean;
        self.camera_set = false;
    }

    pub fn set_camera(&mut self, cam: Vec3, look: Vec3, lens_mm: f32, roll: f32) {
        self.cam = cam;
        self.look = look;
        self.lens_mm = lens_mm;
        self.roll = roll;
        self.camera_set = true;
    }

    pub fn set_sky(&mut self, low_hex: u32, high_hex: u32, sun: Option<Vec3>, far_fog: Option<f32>) {
        self.low_rgb = hex_to_rgb255(low_hex);
        self.high_rgb = hex_to_rgb255(high_hex);
        if let Some(s) = sun {
            self.sun = s;
        }
        if let Some(f) = far_fog {
            self.far_fog = f;
        }
    }

    #[inline]
    fn skip_in_clean(&self) -> bool {
        self.clean && (2..=10).contains(&self.group)
    }

    #[inline]
    fn check_cap(&self, extra: usize) -> Result<()> {
        if self.triangles.len().saturating_add(extra) > MAX_TRIANGLES {
            bail!(
                "triangle limit exceeded ({} > MAX_TRIANGLES={})",
                self.triangles.len().saturating_add(extra),
                MAX_TRIANGLES
            );
        }
        Ok(())
    }

    #[inline]
    pub fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: u32) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        self.check_cap(1)?;
        self.triangles.push(Triangle {
            a: a.to_array(),
            color,
            b: b.to_array(),
            group: self.group,
            c: c.to_array(),
            _pad: 0,
        });
        Ok(())
    }

    #[inline]
    pub fn quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: u32) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        self.check_cap(2)?;
        self.triangles.push(Triangle {
            a: a.to_array(),
            color,
            b: b.to_array(),
            group: self.group,
            c: c.to_array(),
            _pad: 0,
        });
        self.triangles.push(Triangle {
            a: a.to_array(),
            color,
            b: c.to_array(),
            group: self.group,
            c: d.to_array(),
            _pad: 0,
        });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn box_prim(
        &mut self,
        frame: Frame,
        pos: Vec3,
        size: Vec3,
        color: u32,
        rot: Mat3,
        top_scale: Vec3,
        shear: f32,
    ) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        let t = frame.at(pos, rot);
        let mut pts = [Vec3::ZERO; 8];
        for (i, pt) in pts.iter_mut().enumerate() {
            let mut v = Vec3::new(
                if (i & 1) != 0 { 0.5 } else { -0.5 },
                if (i & 2) != 0 { 0.5 } else { -0.5 },
                if (i & 4) != 0 { 0.5 } else { -0.5 },
            ) * size;
            if (i & 2) != 0 {
                v *= top_scale;
                v.z += shear;
            }
            *pt = t.transform_point(v);
        }
        const FACES: [[usize; 4]; 6] = [
            [0, 1, 3, 2],
            [4, 6, 7, 5],
            [0, 4, 5, 1],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 5, 7, 3],
        ];
        for f in FACES {
            self.quad(pts[f[0]], pts[f[1]], pts[f[2]], pts[f[3]], color)?;
        }
        Ok(())
    }

    pub fn ball(
        &mut self,
        frame: Frame,
        pos: Vec3,
        size: Vec3,
        color: u32,
        rot: Mat3,
        segments: i32,
    ) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        let t = frame.at(pos, rot);
        let n = segments.clamp(4, 32) as usize;
        let lat_steps = n / 2;
        let mut ring = [Vec3::ZERO; 33];
        for j in 0..=lat_steps {
            let a = std::f32::consts::PI * (j as f32 / lat_steps as f32 - 0.5);
            let (sa, ca) = a.sin_cos();
            let mut prev = Vec3::ZERO;
            let mut last = Vec3::ZERO;
            for i in 0..=n {
                let b = std::f32::consts::TAU * (i as f32 / n as f32);
                let (sb, cb) = b.sin_cos();
                let v = t.transform_point(Vec3::new(ca * sb, sa, ca * cb) * size);
                if i > 0 && j > 0 {
                    if j > 1 {
                        self.tri(prev, ring[i], v, color)?;
                    }
                    if j < lat_steps {
                        self.tri(prev, v, last, color)?;
                    }
                }
                prev = ring[i];
                last = v;
                ring[i] = v;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tube(
        &mut self,
        a: Vec3,
        b: Vec3,
        r1: f32,
        r2: f32,
        color: u32,
        segments: i32,
        flat: f32,
    ) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        let diff = b - a;
        let len = diff.length();
        if len < 1e-6 {
            return Ok(());
        }
        let n = segments.clamp(3, 48) as usize;
        let u = diff / len;
        let axis = if u.x.abs() < 0.96 { Vec3::X } else { Vec3::Y };
        let v = axis.cross(u).normalize();
        let w = u.cross(v);
        let mut prev = v * flat;
        for i in 1..=n {
            let th = std::f32::consts::TAU * (i as f32 / n as f32);
            let q = v * (th.cos() * flat) + w * th.sin();
            if r2 <= 0.0 {
                if r1 > 0.0 {
                    self.tri(a + prev * r1, b, a + q * r1, color)?;
                    self.tri(a, a + prev * r1, a + q * r1, color)?;
                }
            } else if r1 <= 0.0 {
                self.tri(a, b + prev * r2, b + q * r2, color)?;
                self.tri(b, b + q * r2, b + prev * r2, color)?;
            } else {
                self.quad(a + prev * r1, b + prev * r2, b + q * r2, a + q * r1, color)?;
                self.tri(a, a + prev * r1, a + q * r1, color)?;
                self.tri(b, b + q * r2, b + prev * r2, color)?;
            }
            prev = q;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cylinder(
        &mut self,
        frame: Frame,
        pos: Vec3,
        radius: f32,
        height: f32,
        color: u32,
        rot: Mat3,
        segments: i32,
    ) -> Result<()> {
        let t = frame.at(pos, rot);
        let half = height * 0.5;
        self.tube(
            t.transform_point(Vec3::new(0.0, -half, 0.0)),
            t.transform_point(Vec3::new(0.0, half, 0.0)),
            radius,
            radius,
            color,
            segments,
            1.0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cone(
        &mut self,
        frame: Frame,
        pos: Vec3,
        radius: f32,
        height: f32,
        color: u32,
        rot: Mat3,
        segments: i32,
    ) -> Result<()> {
        let t = frame.at(pos, rot);
        let half = height * 0.5;
        self.tube(
            t.transform_point(Vec3::new(0.0, -half, 0.0)),
            t.transform_point(Vec3::new(0.0, half, 0.0)),
            radius,
            0.0,
            color,
            segments,
            1.0,
        )
    }

    pub fn arrow(
        &mut self,
        from: Vec3,
        to: Vec3,
        color: u32,
        radius: Option<f32>,
        segments: i32,
    ) -> Result<()> {
        let diff = to - from;
        let len = diff.length();
        if len < 1e-5 {
            return Ok(());
        }
        let r = radius.unwrap_or_else(|| (len * 0.04).clamp(0.015, 0.08));
        let mid = from + diff * 0.72;
        self.tube(from, mid, r, r, color, segments, 1.0)?;
        self.tube(mid, to, r * 2.4, 0.0, color, segments, 1.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn beam(
        &mut self,
        frame: Frame,
        a: Vec3,
        b: Vec3,
        r1: f32,
        r2: f32,
        color: u32,
        segments: i32,
        flat: f32,
    ) -> Result<()> {
        self.tube(
            frame.transform_point(a),
            frame.transform_point(b),
            r1,
            r2,
            color,
            segments,
            flat,
        )
    }

    pub fn ground(&mut self, half_size: f32, color: u32, y: f32) -> Result<()> {
        let prev_group = self.group;
        self.group = group::GROUND;
        let res = self.quad(
            Vec3::new(-half_size, y, -half_size),
            Vec3::new(half_size, y, -half_size),
            Vec3::new(half_size, y, half_size),
            Vec3::new(-half_size, y, half_size),
            color,
        );
        self.group = prev_group;
        res
    }

    pub fn build_uniforms(&self, width: u32, height: u32, pass: RenderPass) -> Result<CameraUniforms> {
        self.build_uniforms_with_flags(width, height, pass, false)
    }

    pub fn build_uniforms_with_flags(
        &self,
        width: u32,
        height: u32,
        pass: RenderPass,
        guides: bool,
    ) -> Result<CameraUniforms> {
        let delta = self.look - self.cam;
        let dist = delta.length();
        if !self.cam.is_finite() || !self.look.is_finite() || dist < 1e-4 {
            bail!("invalid camera: cam and look must be finite and distinct");
        }
        if !self.lens_mm.is_finite() || self.lens_mm <= 0.0 {
            bail!("invalid lens_mm ({}): must be finite and > 0", self.lens_mm);
        }
        if !self.far_fog.is_finite() || self.far_fog <= 0.0 {
            bail!("invalid far_fog ({}): must be finite and > 0", self.far_fog);
        }
        if !self.roll.is_finite() {
            bail!("invalid roll ({}): must be finite", self.roll);
        }
        let sun_len = self.sun.length();
        if !self.sun.is_finite() || sun_len < 1e-5 {
            bail!("invalid sun vector: must be finite and non-zero");
        }

        let forward = delta / dist;
        let raw_right = forward.cross(Vec3::Y);
        if raw_right.length() < 0.05 {
            bail!("invalid camera: avoid looking straight up or down");
        }
        let right0 = raw_right.normalize();
        let up0 = right0.cross(forward);
        let (sr, cr) = self.roll.sin_cos();
        let right = right0 * cr + up0 * sr;
        let up = right.cross(forward);
        let sun_dir = self.sun / sun_len;
        let shadow_flag = if self.shadows && sun_dir.y > 0.01 && pass == RenderPass::Guide {
            1.0
        } else {
            0.0
        };
        let focal_px = self.lens_mm * (width as f32) / 36.0;

        Ok(CameraUniforms {
            origin: [self.cam.x, self.cam.y, self.cam.z, dist],
            forward: [forward.x, forward.y, forward.z, 0.035],
            horizontal: [right.x, right.y, right.z, focal_px],
            vertical: [up.x, up.y, up.z, self.far_fog],
            light: [sun_dir.x, sun_dir.y, sun_dir.z, shadow_flag],
            horizon: [self.low_rgb[0], self.low_rgb[1], self.low_rgb[2], width as f32],
            zenith: [self.high_rgb[0], self.high_rgb[1], self.high_rgb[2], height as f32],
            settings: [
                pass.shader_id(),
                0,
                self.triangles.len() as u32,
                if guides { 1 } else { 0 },
            ],
        })
    }
}
