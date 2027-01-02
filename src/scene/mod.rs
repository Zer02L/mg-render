//! Scene state, GPU-aligned geometry/uniform layouts, math helpers, and primitive emitters.

mod math;
pub mod particles;
mod primitives;
mod shadow;
pub mod transition;
mod types;

use anyhow::{Result, bail};
use glam::{Mat3, Mat4, Vec3};

use crate::assets::{MeshHandle, ModelAnchor, ModelOpts};

pub use math::{
    Frame, aabb_corners, ease_in_out, ease_spring, hex_to_rgb255, ink, look_at_basis, noise_u32,
    pack_rgb, rx, ry, rz, smoothstep,
};
pub use particles::{MAX_PARTICLES_PER_CALL, ParticleShape, ParticleSpec};
pub use shadow::{
    CPU_SHADOW_MAP_RES, GPU_SHADOW_MAP_RES, compute_shadow_uniforms, is_shadow_caster_group,
    project_light_uvd,
};
pub use transition::{TransitionKind, TransitionSpec, blend_transition_rgba};
pub use types::{
    AxialPrimSpec, BallSpec, BoxSpec, CameraUniforms, INK_FLAG, INST_FLAG_CAST_SHADOW,
    INST_FLAG_OVERRIDE_COLOR, INST_FLAG_PBR, InstanceData, InstanceSpec, MAX_EFFECTIVE_TRIANGLES,
    MAX_INSTANCES, MESH_TRI_SMOOTH_NORMAL, MannequinSpec, MeshId, MeshTriangle, PbrMaterial,
    RenderPass, SceneInstance, ShadowMode, ShadowUniforms, Triangle, TubeSpec, decode_oct_normal,
    encode_oct_normal, group, normal_matrix,
};

#[derive(Debug)]
pub struct SceneData {
    pub triangles: Vec<Triangle>,
    pub instances: Vec<SceneInstance>,
    pub instanced_triangles: usize,
    pub cam: Vec3,
    pub look: Vec3,
    pub lens_mm: f32,
    pub roll: f32,
    pub far_fog: f32,
    pub low_rgb: [f32; 3],
    pub high_rgb: [f32; 3],
    pub sun: Vec3,
    pub ground_y: f32,
    pub ground_rgb: [f32; 3],
    pub ground_is_ink: bool,
    pub grid_spacing: f32,
    pub group: u32,
    pub shadows: bool,
    pub pbr: bool,
    pub transparent_bg: bool,
    pub clean: bool,
    pub camera_set: bool,
}

impl Default for SceneData {
    fn default() -> Self {
        Self {
            triangles: Vec::with_capacity(16_384),
            instances: Vec::with_capacity(1_024),
            instanced_triangles: 0,
            cam: Vec3::new(0.0, 2.0, 8.0),
            look: Vec3::ZERO,
            lens_mm: 35.0,
            roll: 0.0,
            far_fog: 90.0,
            low_rgb: [232.0, 225.0, 206.0],
            high_rgb: [117.0, 133.0, 150.0],
            sun: Vec3::new(0.65, 0.83, 0.42),
            ground_y: 0.0,
            ground_rgb: [141.0, 149.0, 155.0],
            ground_is_ink: false,
            grid_spacing: 0.0,
            group: group::GROUND,
            shadows: true,
            pbr: false,
            transparent_bg: false,
            clean: false,
            camera_set: false,
        }
    }
}

impl SceneData {
    pub fn reset(&mut self, clean: bool) {
        self.triangles.clear();
        self.instances.clear();
        self.instanced_triangles = 0;
        self.cam = Vec3::new(0.0, 2.0, 8.0);
        self.look = Vec3::ZERO;
        self.lens_mm = 35.0;
        self.roll = 0.0;
        self.far_fog = 90.0;
        self.low_rgb = [232.0, 225.0, 206.0];
        self.high_rgb = [117.0, 133.0, 150.0];
        self.sun = Vec3::new(0.65, 0.83, 0.42);
        self.ground_y = 0.0;
        self.ground_rgb = [141.0, 149.0, 155.0];
        self.ground_is_ink = false;
        self.grid_spacing = 0.0;
        self.group = group::GROUND;
        self.shadows = true;
        self.pbr = false;
        self.clean = clean;
        self.camera_set = false;
    }

    #[inline]
    pub fn total_triangles(&self) -> usize {
        self.triangles
            .len()
            .saturating_add(self.instanced_triangles)
    }

    pub fn push_instance(&mut self, spec: InstanceSpec) -> Result<()> {
        if !spec.model.is_finite() {
            bail!("invalid instance transform: matrix elements must be finite (got NaN/Inf)");
        }
        if self.clean && (2..=10).contains(&spec.group) {
            return Ok(());
        }
        if self.instances.len() >= MAX_INSTANCES {
            bail!(
                "instance limit exceeded ({} >= MAX_INSTANCES={})",
                self.instances.len(),
                MAX_INSTANCES
            );
        }
        let next_total = self
            .total_triangles()
            .saturating_add(spec.tri_count as usize);
        if next_total > MAX_EFFECTIVE_TRIANGLES {
            bail!(
                "effective triangle limit exceeded ({next_total} > MAX_EFFECTIVE_TRIANGLES={MAX_EFFECTIVE_TRIANGLES})"
            );
        }
        let flags = (if spec.override_color {
            INST_FLAG_OVERRIDE_COLOR
        } else {
            0
        }) | (if spec.cast_shadow {
            INST_FLAG_CAST_SHADOW
        } else {
            0
        }) | spec.pbr_flags;
        self.instances.push(SceneInstance {
            mesh_id: spec.mesh_id,
            tri_count: spec.tri_count,
            data: InstanceData {
                model: spec.model.to_cols_array_2d(),
                tint: spec.tint,
                group: spec.group,
                tri_offset: spec.tri_offset,
                flags,
            },
        });
        self.instanced_triangles = self
            .instanced_triangles
            .saturating_add(spec.tri_count as usize);
        Ok(())
    }

    /// Place an already-loaded retained mesh using auto-scale (`height`/`width`/`depth`),
    /// `anchor`, and optional color/tint/shadow overrides.
    pub fn push_mesh_instance(
        &mut self,
        mesh: MeshHandle,
        display_name: &str,
        frame: Frame,
        pos: Vec3,
        opts: &ModelOpts,
    ) -> Result<()> {
        if !pos.is_finite() || !frame.origin.is_finite() {
            bail!("invalid model placement: coordinates must be finite");
        }
        let dims = mesh.aabb_max - mesh.aabb_min;
        let specified = usize::from(opts.height.is_some())
            + usize::from(opts.width.is_some())
            + usize::from(opts.depth.is_some());
        if specified > 1 {
            bail!("scene:model accepts at most one of `height`, `width`, or `depth`");
        }
        let base_scale = if let Some(h) = opts.height {
            if !h.is_finite() || h <= 0.0 {
                bail!("scene:model `height` must be finite and > 0 (got {h})");
            }
            if dims.y <= 1e-6 {
                bail!("scene:model `{display_name}` has zero height; cannot scale by `height`");
            }
            h / dims.y
        } else if let Some(w) = opts.width {
            if !w.is_finite() || w <= 0.0 {
                bail!("scene:model `width` must be finite and > 0 (got {w})");
            }
            if dims.x <= 1e-6 {
                bail!("scene:model `{display_name}` has zero width; cannot scale by `width`");
            }
            w / dims.x
        } else if let Some(d) = opts.depth {
            if !d.is_finite() || d <= 0.0 {
                bail!("scene:model `depth` must be finite and > 0 (got {d})");
            }
            if dims.z <= 1e-6 {
                bail!("scene:model `{display_name}` has zero depth; cannot scale by `depth`");
            }
            d / dims.z
        } else {
            1.0
        };
        if !opts.scale.is_finite()
            || opts.scale.x.abs() < 1e-6
            || opts.scale.y.abs() < 1e-6
            || opts.scale.z.abs() < 1e-6
        {
            bail!("scene:model `scale` components must be finite and non-zero");
        }
        let scale_vec = opts.scale * base_scale;
        let pivot = match opts.anchor {
            ModelAnchor::BottomCenter => Vec3::new(
                (mesh.aabb_min.x + mesh.aabb_max.x) * 0.5,
                mesh.aabb_min.y,
                (mesh.aabb_min.z + mesh.aabb_max.z) * 0.5,
            ),
            ModelAnchor::Center => (mesh.aabb_min + mesh.aabb_max) * 0.5,
            ModelAnchor::TopCenter => Vec3::new(
                (mesh.aabb_min.x + mesh.aabb_max.x) * 0.5,
                mesh.aabb_max.y,
                (mesh.aabb_min.z + mesh.aabb_max.z) * 0.5,
            ),
            ModelAnchor::Origin => Vec3::ZERO,
        };
        let t = frame.at(pos, opts.rot);
        let model = Mat4::from_translation(t.origin)
            * Mat4::from_mat3(t.basis * Mat3::from_diagonal(scale_vec))
            * Mat4::from_translation(-pivot);
        let group = opts.group.unwrap_or(self.group);
        let cast_shadow = opts.shadows.unwrap_or(true);
        let (override_color, tint) = if let Some(c) = opts.color {
            (true, c)
        } else {
            (false, opts.tint.unwrap_or(0x00ff_ffff))
        };
        self.push_instance(InstanceSpec {
            mesh_id: mesh.id,
            tri_offset: mesh.tri_offset,
            tri_count: mesh.tri_count,
            model,
            tint,
            group,
            override_color,
            cast_shadow,
            pbr_flags: opts
                .material
                .map(crate::scene::PbrMaterial::pack_instance_flags)
                .unwrap_or(0),
        })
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
            | (if pass.is_clean() { 2 } else { 0 })
            | (if self.pbr { 4 } else { 0 })
            | (if self.transparent_bg && (pass == RenderPass::Guide || pass.is_clean()) {
                8
            } else {
                0
            });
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
            settings: [
                pass.shader_id(),
                0,
                self.total_triangles().min(u32::MAX as usize) as u32,
                flags,
            ],
            extra: [self.ground_y, self.grid_spacing, depth_near, depth_far],
            ground_color: [
                self.ground_rgb[0],
                self.ground_rgb[1],
                self.ground_rgb[2],
                if self.ground_is_ink { 1.0 } else { 0.0 },
            ],
        })
    }
}
