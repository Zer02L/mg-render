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
    Normal,
}

impl RenderPass {
    pub const fn shader_id(self) -> u32 {
        match self {
            Self::Guide | Self::Clean => 0,
            Self::Wire => 1,
            Self::Depth => 2,
            Self::Matte => 3,
            Self::Normal => 4,
        }
    }

    pub const fn is_clean(self) -> bool {
        matches!(self, Self::Clean)
    }

    /// Visual passes that benefit from MSAA and composition `--guides` overlays.
    /// Control-map passes (`depth`, `matte`, `normal`) stay crisp 1x and uncontaminated.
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

/// GPU-aligned camera and pass uniforms matching `preview.wgsl` (144 bytes).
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
    pub settings: [u32; 4], // pass_id, is_shadow, tri_count, flags (bit0=guides, bit1=clean_filter)
    pub extra: [f32; 4], // ground_y, grid_spacing (0=off), depth_near (0=auto), depth_far (0=auto)
}

const _: () = assert!(std::mem::size_of::<CameraUniforms>() == 144);

/// Right-handed basis aligning local `+Z` toward `to - from` and local `+Y` toward `world_up`.
pub fn look_at_basis(from: Vec3, to: Vec3, world_up: Vec3) -> Result<Mat3> {
    if !from.is_finite() || !to.is_finite() || !world_up.is_finite() {
        bail!("look_at: arguments must be finite vectors");
    }
    let delta = to - from;
    let dist = delta.length();
    if dist < 1e-5 {
        bail!("look_at: `from` and `to` must be distinct");
    }
    let forward = delta / dist;
    let up_len = world_up.length();
    let mut up_ref = if up_len > 1e-5 {
        world_up / up_len
    } else {
        Vec3::Y
    };
    let mut right = up_ref.cross(forward);
    if right.length() < 1e-4 {
        up_ref = if forward.y.abs() < 0.9 {
            Vec3::Y
        } else {
            Vec3::X
        };
        right = up_ref.cross(forward);
    }
    let right = right.normalize();
    let up = forward.cross(right);
    Ok(Mat3::from_cols(right, up, forward))
}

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
    pub ground_y: f32,
    pub grid_spacing: f32,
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
            ground_y: 0.0,
            grid_spacing: 0.0,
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
        self.ground_y = 0.0;
        self.grid_spacing = 0.0;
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

    pub fn set_sky(
        &mut self,
        low_hex: u32,
        high_hex: u32,
        sun: Option<Vec3>,
        far_fog: Option<f32>,
    ) {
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
        if !a.is_finite() || !b.is_finite() || !c.is_finite() {
            bail!("invalid triangle vertex: coordinates must be finite (got NaN/Inf)");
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
        if !a.is_finite() || !b.is_finite() || !c.is_finite() || !d.is_finite() {
            bail!("invalid quad vertex: coordinates must be finite (got NaN/Inf)");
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
            for (i, slot) in ring.iter_mut().enumerate().take(n + 1) {
                let b = std::f32::consts::TAU * (i as f32 / n as f32);
                let (sb, cb) = b.sin_cos();
                let v = t.transform_point(Vec3::new(ca * sb, sa, ca * cb) * size);
                if i > 0 && j > 0 {
                    if j > 1 {
                        self.tri(prev, *slot, v, color)?;
                    }
                    if j < lat_steps {
                        self.tri(prev, v, last, color)?;
                    }
                }
                prev = *slot;
                last = v;
                *slot = v;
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

    #[allow(clippy::too_many_arguments)]
    pub fn capsule(
        &mut self,
        frame: Frame,
        pos: Vec3,
        radius: f32,
        height: f32,
        color: u32,
        rot: Mat3,
        segments: i32,
    ) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !radius.is_finite() || !height.is_finite() || radius <= 0.0 || height < 0.0 {
            bail!("invalid capsule dimensions: radius must be > 0 and height >= 0 (finite)");
        }
        if height <= radius * 2.0 + 1e-5 {
            return self.ball(frame, pos, Vec3::splat(radius), color, rot, segments);
        }
        let t = frame.at(pos, rot);
        let n = segments.clamp(6, 32) as usize;
        let half_cyl = (height - radius * 2.0) * 0.5;
        let hemi_steps = (n / 4).max(2);

        // Build latitude rings from south pole (-PI/2) to north pole (+PI/2).
        let mut ring_pts: Vec<(f32, f32)> = Vec::with_capacity((hemi_steps + 1) * 2);
        for j in 0..=hemi_steps {
            let a = std::f32::consts::FRAC_PI_2 * (j as f32 / hemi_steps as f32 - 1.0);
            let (sa, ca) = a.sin_cos();
            ring_pts.push((sa * radius - half_cyl, ca * radius));
        }
        for j in 0..=hemi_steps {
            let a = std::f32::consts::FRAC_PI_2 * (j as f32 / hemi_steps as f32);
            let (sa, ca) = a.sin_cos();
            ring_pts.push((sa * radius + half_cyl, ca * radius));
        }

        let mut prev_ring = [Vec3::ZERO; 33];
        let mut curr_ring = [Vec3::ZERO; 33];
        let south_pole = t.transform_point(Vec3::new(0.0, -radius - half_cyl, 0.0));
        let north_pole = t.transform_point(Vec3::new(0.0, radius + half_cyl, 0.0));
        let ring_count = ring_pts.len();

        for (rj, &(y, r)) in ring_pts.iter().enumerate() {
            if rj == 0 || rj + 1 == ring_count {
                continue;
            }
            for (i, slot) in curr_ring.iter_mut().take(n + 1).enumerate() {
                let th = std::f32::consts::TAU * (i as f32 / n as f32);
                let (st, ct) = th.sin_cos();
                *slot = t.transform_point(Vec3::new(r * st, y, r * ct));
            }
            if rj == 1 {
                for i in 0..n {
                    self.tri(south_pole, curr_ring[i], curr_ring[i + 1], color)?;
                }
            } else {
                for i in 0..n {
                    self.quad(
                        prev_ring[i],
                        prev_ring[i + 1],
                        curr_ring[i + 1],
                        curr_ring[i],
                        color,
                    )?;
                }
            }
            if rj + 2 == ring_count {
                for i in 0..n {
                    self.tri(curr_ring[i], north_pole, curr_ring[i + 1], color)?;
                }
            }
            prev_ring[..=n].copy_from_slice(&curr_ring[..=n]);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mannequin(
        &mut self,
        frame: Frame,
        pos: Vec3,
        height: f32,
        stride_phase: f32,
        lean: f32,
        color: u32,
        rot: Mat3,
        show_gaze: bool,
    ) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !height.is_finite() || height <= 0.05 {
            bail!("invalid mannequin height ({height}): must be finite and > 0.05");
        }
        let s = height / 1.80;
        let t = frame.at(pos, rot);
        let bob = stride_phase.sin().abs() * 0.08 * s;
        // Local +Z is forward, matching `look_at_basis`.
        let body = t.at(Vec3::new(0.0, 0.96 * s + bob, 0.0), rx(lean));

        // Torso & head.
        self.box_prim(
            body,
            Vec3::new(0.0, 0.22 * s, 0.0),
            Vec3::new(0.40 * s, 0.56 * s, 0.28 * s),
            color,
            Mat3::IDENTITY,
            Vec3::ONE,
            0.0,
        )?;
        self.ball(
            body,
            Vec3::new(0.0, 0.68 * s, 0.04 * s),
            Vec3::splat(0.15 * s),
            0xffd19e,
            Mat3::IDENTITY,
            10,
        )?;

        let swing = stride_phase.sin() * 0.65;
        for side in [-1.0_f32, 1.0_f32] {
            let hip = t.at(
                Vec3::new(side * 0.12 * s, 0.88 * s + bob, 0.0),
                rx(swing * side),
            );
            self.beam(
                hip,
                Vec3::ZERO,
                Vec3::new(0.0, -0.45 * s, 0.0),
                0.085 * s,
                0.072 * s,
                0x1e2c3a,
                8,
                1.0,
            )?;
            self.beam(
                hip,
                Vec3::new(0.0, -0.45 * s, 0.0),
                Vec3::new(0.0, -0.88 * s, 0.0),
                0.068 * s,
                0.052 * s,
                0x2c3f52,
                8,
                1.0,
            )?;
            let shoulder = t.at(
                Vec3::new(side * 0.26 * s, 1.38 * s + bob, 0.0),
                rx(-swing * side * 0.85),
            );
            self.beam(
                shoulder,
                Vec3::ZERO,
                Vec3::new(0.0, -0.52 * s, 0.0),
                0.058 * s,
                0.044 * s,
                color,
                8,
                1.0,
            )?;
        }

        if show_gaze {
            self.arrow(
                body.transform_point(Vec3::new(0.0, 0.68 * s, 0.20 * s)),
                body.transform_point(Vec3::new(0.0, 0.64 * s, 1.05 * s)),
                ink(0xe63946),
                Some(0.032 * s),
                8,
            )?;
        }
        Ok(())
    }

    pub fn ground(
        &mut self,
        half_size: f32,
        color: u32,
        y: f32,
        grid_m: Option<f32>,
    ) -> Result<()> {
        if !half_size.is_finite() || !y.is_finite() || half_size <= 0.0 {
            bail!("invalid ground parameters: half_size must be > 0 and y finite");
        }
        let spacing = match grid_m {
            Some(g) => {
                if !g.is_finite() || g < 0.0 {
                    bail!("invalid ground grid spacing ({g}): must be finite and >= 0");
                }
                g
            }
            None => 0.0,
        };
        self.ground_y = y;
        self.grid_spacing = spacing;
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

    pub fn build_uniforms(
        &self,
        width: u32,
        height: u32,
        pass: RenderPass,
    ) -> Result<CameraUniforms> {
        self.build_uniforms_ext(width, height, pass, false, None)
    }

    pub fn build_uniforms_ext(
        &self,
        width: u32,
        height: u32,
        pass: RenderPass,
        guides: bool,
        depth_range: Option<(f32, f32)>,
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
        // Anchor focal length to the long sensor edge so portrait (9:16) keeps realistic FOV.
        let focal_px = self.lens_mm * (width.max(height) as f32) / 36.0;
        let flags = (if guides && pass.is_visual() { 1 } else { 0 })
            | (if pass.is_clean() { 2 } else { 0 });
        let (depth_near, depth_far) = depth_range.unwrap_or((0.0, 0.0));

        Ok(CameraUniforms {
            origin: [self.cam.x, self.cam.y, self.cam.z, dist],
            forward: [forward.x, forward.y, forward.z, 0.035],
            horizontal: [right.x, right.y, right.z, focal_px],
            vertical: [up.x, up.y, up.z, self.far_fog],
            light: [sun_dir.x, sun_dir.y, sun_dir.z, shadow_flag],
            horizon: [
                self.low_rgb[0],
                self.low_rgb[1],
                self.low_rgb[2],
                width as f32,
            ],
            zenith: [
                self.high_rgb[0],
                self.high_rgb[1],
                self.high_rgb[2],
                height as f32,
            ],
            settings: [pass.shader_id(), 0, self.triangles.len() as u32, flags],
            extra: [self.ground_y, self.grid_spacing, depth_near, depth_far],
        })
    }
}
