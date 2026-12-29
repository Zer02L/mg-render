use anyhow::{Result, bail};
use glam::{Mat3, Mat4, Vec3};

use crate::assets::{LocalAssetCache, ModelOpts, PrimitiveKey};

use super::SceneData;
use super::math::{Frame, hex_to_rgb255, ink, rx};
use super::types::{
    AxialPrimSpec, BallSpec, BoxSpec, INK_FLAG, InstanceSpec, MAX_EFFECTIVE_TRIANGLES,
    MAX_TRIANGLES, MannequinSpec, Triangle, TubeSpec, group,
};

impl SceneData {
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
        let next_total = self.total_triangles().saturating_add(extra);
        if next_total > MAX_EFFECTIVE_TRIANGLES {
            bail!(
                "effective triangle limit exceeded ({next_total} > MAX_EFFECTIVE_TRIANGLES={MAX_EFFECTIVE_TRIANGLES})"
            );
        }
        Ok(())
    }

    #[inline]
    fn push_raw_tri(&mut self, a: Vec3, b: Vec3, c: Vec3, color: u32) {
        self.triangles.push(Triangle {
            a: a.to_array(),
            color,
            b: b.to_array(),
            group: self.group,
            c: c.to_array(),
            _pad: 0,
        });
    }

    #[inline]
    fn push_raw_quad(&mut self, a: Vec3, b: Vec3, c: Vec3, d: Vec3, color: u32) {
        self.push_raw_tri(a, b, c, color);
        self.push_raw_tri(a, c, d, color);
    }

    fn push_unit_primitive(
        &mut self,
        assets: &mut LocalAssetCache,
        key: PrimitiveKey,
        t: Frame,
        scale: Vec3,
        color: u32,
    ) -> Result<()> {
        let mesh = assets.get_or_create_primitive(key)?;
        let model = Mat4::from_translation(t.origin)
            * Mat4::from_mat3(t.basis * Mat3::from_diagonal(scale));
        self.push_instance(InstanceSpec {
            mesh_id: mesh.id,
            tri_offset: mesh.tri_offset,
            tri_count: mesh.tri_count,
            model,
            tint: color,
            group: self.group,
            override_color: true,
            cast_shadow: true,
            pbr_flags: 0,
        })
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
        self.push_raw_tri(a, b, c, color);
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
        self.push_raw_quad(a, b, c, d, color);
        Ok(())
    }

    pub fn box_prim(&mut self, assets: &mut LocalAssetCache, spec: BoxSpec) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if spec.top_scale == Vec3::ONE && spec.shear == 0.0 {
            if !spec.pos.is_finite() || !spec.size.is_finite() || !spec.frame.origin.is_finite() {
                bail!("invalid box parameters: coordinates and size must be finite");
            }
            return self.push_unit_primitive(
                assets,
                PrimitiveKey::Box,
                spec.frame.at(spec.pos, spec.rot),
                spec.size,
                spec.color,
            );
        }
        let t = spec.frame.at(spec.pos, spec.rot);
        let mut pts = [Vec3::ZERO; 8];
        for (i, pt) in pts.iter_mut().enumerate() {
            let mut v = Vec3::new(
                if (i & 1) != 0 { 0.5 } else { -0.5 },
                if (i & 2) != 0 { 0.5 } else { -0.5 },
                if (i & 4) != 0 { 0.5 } else { -0.5 },
            ) * spec.size;
            if (i & 2) != 0 {
                v *= spec.top_scale;
                v.z += spec.shear;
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
            self.quad(pts[f[0]], pts[f[1]], pts[f[2]], pts[f[3]], spec.color)?;
        }
        Ok(())
    }

    pub fn ball(&mut self, assets: &mut LocalAssetCache, spec: BallSpec) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !spec.pos.is_finite() || !spec.size.is_finite() || !spec.frame.origin.is_finite() {
            bail!("invalid ball parameters: coordinates and size must be finite");
        }
        let n = spec.segments.clamp(4, 32) as u8;
        self.push_unit_primitive(
            assets,
            PrimitiveKey::Sphere(n),
            spec.frame.at(spec.pos, spec.rot),
            spec.size,
            spec.color,
        )
    }

    pub fn tube(&mut self, spec: TubeSpec) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !spec.a.is_finite()
            || !spec.b.is_finite()
            || !spec.r1.is_finite()
            || !spec.r2.is_finite()
            || !spec.flat.is_finite()
        {
            bail!("invalid triangle vertex: coordinates must be finite (got NaN/Inf)");
        }
        let diff = spec.b - spec.a;
        let len = diff.length();
        if len < 1e-6 {
            return Ok(());
        }
        let n = spec.segments.clamp(3, 48) as usize;
        let tris_per_seg = if spec.r2 <= 0.0 {
            if spec.r1 > 0.0 { 2 } else { 0 }
        } else if spec.r1 <= 0.0 {
            2
        } else {
            4
        };
        if tris_per_seg == 0 {
            return Ok(());
        }
        let tris_needed = n * tris_per_seg;
        self.check_cap(tris_needed)?;
        self.triangles.reserve(tris_needed);

        let u = diff / len;
        let axis = if u.x.abs() < 0.96 { Vec3::X } else { Vec3::Y };
        let v = axis.cross(u).normalize();
        let w = u.cross(v);
        let mut prev = v * spec.flat;
        for i in 1..=n {
            let th = std::f32::consts::TAU * (i as f32 / n as f32);
            let q = v * (th.cos() * spec.flat) + w * th.sin();
            if spec.r2 <= 0.0 {
                let p0 = spec.a + prev * spec.r1;
                let p1 = spec.a + q * spec.r1;
                self.push_raw_tri(p0, spec.b, p1, spec.color);
                self.push_raw_tri(spec.a, p0, p1, spec.color);
            } else if spec.r1 <= 0.0 {
                let p0 = spec.b + prev * spec.r2;
                let p1 = spec.b + q * spec.r2;
                self.push_raw_tri(spec.a, p0, p1, spec.color);
                self.push_raw_tri(spec.b, p1, p0, spec.color);
            } else {
                let a0 = spec.a + prev * spec.r1;
                let a1 = spec.a + q * spec.r1;
                let b0 = spec.b + prev * spec.r2;
                let b1 = spec.b + q * spec.r2;
                self.push_raw_quad(a0, b0, b1, a1, spec.color);
                self.push_raw_tri(spec.a, a0, a1, spec.color);
                self.push_raw_tri(spec.b, b1, b0, spec.color);
            }
            prev = q;
        }
        Ok(())
    }

    pub fn cylinder(&mut self, assets: &mut LocalAssetCache, spec: AxialPrimSpec) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !spec.pos.is_finite()
            || !spec.radius.is_finite()
            || !spec.height.is_finite()
            || !spec.frame.origin.is_finite()
        {
            bail!("invalid cylinder parameters: coordinates, radius, and height must be finite");
        }
        if spec.radius <= 0.0 || spec.height.abs() < 1e-6 {
            return Ok(());
        }
        let n = spec.segments.clamp(3, 48) as u8;
        self.push_unit_primitive(
            assets,
            PrimitiveKey::Cylinder(n),
            spec.frame.at(spec.pos, spec.rot),
            Vec3::new(spec.radius, spec.height, spec.radius),
            spec.color,
        )
    }

    pub fn cone(&mut self, assets: &mut LocalAssetCache, spec: AxialPrimSpec) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !spec.pos.is_finite()
            || !spec.radius.is_finite()
            || !spec.height.is_finite()
            || !spec.frame.origin.is_finite()
        {
            bail!("invalid cone parameters: coordinates, radius, and height must be finite");
        }
        if spec.radius <= 0.0 || spec.height.abs() < 1e-6 {
            return Ok(());
        }
        let n = spec.segments.clamp(3, 48) as u8;
        self.push_unit_primitive(
            assets,
            PrimitiveKey::Cone(n),
            spec.frame.at(spec.pos, spec.rot),
            Vec3::new(spec.radius, spec.height, spec.radius),
            spec.color,
        )
    }

    pub fn model(
        &mut self,
        assets: &mut LocalAssetCache,
        rel_path: &str,
        frame: Frame,
        pos: Vec3,
        opts: &ModelOpts,
    ) -> Result<()> {
        if opts.anim.is_some() || opts.time.is_some() {
            let t = opts.time.unwrap_or(0.0);
            let (tris, aabb_min, aabb_max) =
                assets.load_glb_animated(rel_path, opts.anim.as_deref(), t)?;
            let dims = aabb_max - aabb_min;
            let base_scale = if let Some(h) = opts.height {
                if dims.y > 1e-6 { h / dims.y } else { 1.0 }
            } else if let Some(w) = opts.width {
                if dims.x > 1e-6 { w / dims.x } else { 1.0 }
            } else if let Some(d) = opts.depth {
                if dims.z > 1e-6 { d / dims.z } else { 1.0 }
            } else {
                1.0
            };
            let scale_vec = opts.scale * base_scale;
            let pivot = match opts.anchor {
                crate::assets::ModelAnchor::BottomCenter => Vec3::new(
                    (aabb_min.x + aabb_max.x) * 0.5,
                    aabb_min.y,
                    (aabb_min.z + aabb_max.z) * 0.5,
                ),
                crate::assets::ModelAnchor::Center => (aabb_min + aabb_max) * 0.5,
                crate::assets::ModelAnchor::TopCenter => Vec3::new(
                    (aabb_min.x + aabb_max.x) * 0.5,
                    aabb_max.y,
                    (aabb_min.z + aabb_max.z) * 0.5,
                ),
                crate::assets::ModelAnchor::Origin => Vec3::ZERO,
            };
            let placed = frame.at(pos, opts.rot);
            let model_mat = Mat4::from_translation(placed.origin)
                * Mat4::from_mat3(placed.basis * Mat3::from_diagonal(scale_vec))
                * Mat4::from_translation(-pivot);
            let prev_group = self.group;
            if let Some(g) = opts.group {
                self.group = g;
            }
            for mt in tris {
                let wa = model_mat.transform_point3(Vec3::from_array(mt.a));
                let wb = model_mat.transform_point3(Vec3::from_array(mt.b));
                let wc = model_mat.transform_point3(Vec3::from_array(mt.c));
                let col = opts.color.unwrap_or(mt.color);
                self.tri(wa, wb, wc, col)?;
            }
            self.group = prev_group;
            return Ok(());
        }
        // Always load/validate so invalid paths or Draco files fail fast even on --pass clean.
        let mesh = assets.get_or_load_glb(rel_path)?;
        self.push_mesh_instance(mesh, rel_path, frame, pos, opts)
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
        self.tube(TubeSpec {
            a: from,
            b: mid,
            r1: r,
            r2: r,
            color,
            segments,
            flat: 1.0,
        })?;
        self.tube(TubeSpec {
            a: mid,
            b: to,
            r1: r * 2.4,
            r2: 0.0,
            color,
            segments,
            flat: 1.0,
        })
    }

    pub fn beam(&mut self, frame: Frame, mut spec: TubeSpec) -> Result<()> {
        spec.a = frame.transform_point(spec.a);
        spec.b = frame.transform_point(spec.b);
        self.tube(spec)
    }

    pub fn capsule(&mut self, assets: &mut LocalAssetCache, spec: AxialPrimSpec) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !spec.radius.is_finite()
            || !spec.height.is_finite()
            || spec.radius <= 0.0
            || spec.height < 0.0
        {
            bail!("invalid capsule dimensions: radius must be > 0 and height >= 0 (finite)");
        }
        if spec.height <= spec.radius * 2.0 + 1e-5 {
            return self.ball(
                assets,
                BallSpec {
                    frame: spec.frame,
                    pos: spec.pos,
                    size: Vec3::splat(spec.radius),
                    color: spec.color,
                    rot: spec.rot,
                    segments: spec.segments,
                },
            );
        }
        let t = spec.frame.at(spec.pos, spec.rot);
        let n = spec.segments.clamp(6, 32) as usize;
        let half_cyl = (spec.height - spec.radius * 2.0) * 0.5;
        let hemi_steps = (n / 4).max(2); // 2..=8 => max ring_count = (8 + 1) * 2 = 18.

        // Stack-allocated latitude rings from south pole (-PI/2) to north pole (+PI/2).
        let mut ring_pts = [(0.0_f32, 0.0_f32); 18];
        let mut ring_count = 0usize;
        for j in 0..=hemi_steps {
            let a = std::f32::consts::FRAC_PI_2 * (j as f32 / hemi_steps as f32 - 1.0);
            let (sa, ca) = a.sin_cos();
            ring_pts[ring_count] = (sa * spec.radius - half_cyl, ca * spec.radius);
            ring_count += 1;
        }
        for j in 0..=hemi_steps {
            let a = std::f32::consts::FRAC_PI_2 * (j as f32 / hemi_steps as f32);
            let (sa, ca) = a.sin_cos();
            ring_pts[ring_count] = (sa * spec.radius + half_cyl, ca * spec.radius);
            ring_count += 1;
        }

        let mut prev_ring = [Vec3::ZERO; 33];
        let mut curr_ring = [Vec3::ZERO; 33];
        let south_pole = t.transform_point(Vec3::new(0.0, -spec.radius - half_cyl, 0.0));
        let north_pole = t.transform_point(Vec3::new(0.0, spec.radius + half_cyl, 0.0));

        for (rj, &(y, r)) in ring_pts[..ring_count].iter().enumerate() {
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
                    self.tri(south_pole, curr_ring[i], curr_ring[i + 1], spec.color)?;
                }
            } else {
                for i in 0..n {
                    self.quad(
                        prev_ring[i],
                        prev_ring[i + 1],
                        curr_ring[i + 1],
                        curr_ring[i],
                        spec.color,
                    )?;
                }
            }
            if rj + 2 == ring_count {
                for i in 0..n {
                    self.tri(curr_ring[i], north_pole, curr_ring[i + 1], spec.color)?;
                }
            }
            prev_ring[..=n].copy_from_slice(&curr_ring[..=n]);
        }
        Ok(())
    }

    pub fn mannequin(&mut self, assets: &mut LocalAssetCache, spec: MannequinSpec) -> Result<()> {
        if self.skip_in_clean() {
            return Ok(());
        }
        if !spec.height.is_finite() || spec.height <= 0.05 {
            bail!(
                "invalid mannequin height ({}): must be finite and > 0.05",
                spec.height
            );
        }
        let s = spec.height / 1.80;
        let t = spec.frame.at(spec.pos, spec.rot);
        let bob = spec.stride_phase.sin().abs() * 0.08 * s;
        // Local +Z is forward, matching `look_at_basis`.
        let body = t.at(Vec3::new(0.0, 0.96 * s + bob, 0.0), rx(spec.lean));

        // Torso & head.
        self.box_prim(
            assets,
            BoxSpec {
                frame: body,
                pos: Vec3::new(0.0, 0.22 * s, 0.0),
                size: Vec3::new(0.40 * s, 0.56 * s, 0.28 * s),
                color: spec.color,
                rot: Mat3::IDENTITY,
                top_scale: Vec3::ONE,
                shear: 0.0,
            },
        )?;
        self.ball(
            assets,
            BallSpec {
                frame: body,
                pos: Vec3::new(0.0, 0.68 * s, 0.04 * s),
                size: Vec3::splat(0.15 * s),
                color: 0xffd19e,
                rot: Mat3::IDENTITY,
                segments: 10,
            },
        )?;

        let swing = spec.stride_phase.sin() * 0.65;
        for side in [-1.0_f32, 1.0_f32] {
            let hip = t.at(
                Vec3::new(side * 0.12 * s, 0.88 * s + bob, 0.0),
                rx(swing * side),
            );
            self.beam(
                hip,
                TubeSpec {
                    a: Vec3::ZERO,
                    b: Vec3::new(0.0, -0.45 * s, 0.0),
                    r1: 0.085 * s,
                    r2: 0.072 * s,
                    color: 0x1e2c3a,
                    segments: 8,
                    flat: 1.0,
                },
            )?;
            self.beam(
                hip,
                TubeSpec {
                    a: Vec3::new(0.0, -0.45 * s, 0.0),
                    b: Vec3::new(0.0, -0.88 * s, 0.0),
                    r1: 0.068 * s,
                    r2: 0.052 * s,
                    color: 0x2c3f52,
                    segments: 8,
                    flat: 1.0,
                },
            )?;
            let shoulder = t.at(
                Vec3::new(side * 0.26 * s, 1.38 * s + bob, 0.0),
                rx(-swing * side * 0.85),
            );
            self.beam(
                shoulder,
                TubeSpec {
                    a: Vec3::ZERO,
                    b: Vec3::new(0.0, -0.52 * s, 0.0),
                    r1: 0.058 * s,
                    r2: 0.044 * s,
                    color: spec.color,
                    segments: 8,
                    flat: 1.0,
                },
            )?;
        }

        if spec.show_gaze {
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
        self.ground_rgb = hex_to_rgb255(color);
        self.ground_is_ink = color >= INK_FLAG;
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
}
