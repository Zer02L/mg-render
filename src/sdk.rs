//! Optional typed Rust SDK over `mg-render` core types (zero Luau required).
//!
//! Lets Rust developers author statically typed scenes with primitives, procedural SDFs,
//! `.glb` models, and PBR materials and render via GPU (`HeadlessRenderer`), pure-Rust CPU
//! fallback (`CpuRasterizer`), or cross-platform compute BVH path tracing.

use anyhow::Result;
use glam::{Mat3, Mat4, Vec3};
use std::path::Path;
use std::sync::Arc;

use crate::assets::{AssetRegistry, LocalAssetCache, ModelOpts, SdfNode};
use crate::cpu_raster::CpuRasterizer;
use crate::gpu::{
    FrameConsumer, FrameTag, HeadlessRenderer, PathtraceConfig, render_pathtrace_still,
};
use crate::inspect::write_png_rgba;
use crate::scene::{BallSpec, BoxSpec, Frame, PbrMaterial, RenderPass, SceneData};

/// Ergonomic statically-typed scene builder wrapping `SceneData` + `AssetRegistry`.
pub struct SdkScene {
    pub data: SceneData,
    pub registry: Arc<AssetRegistry>,
    assets: LocalAssetCache,
}

impl Default for SdkScene {
    fn default() -> Self {
        Self::new()
    }
}

impl SdkScene {
    pub fn new() -> Self {
        let registry = Arc::new(AssetRegistry::for_inspect());
        let assets = LocalAssetCache::new(Arc::clone(&registry));
        Self {
            data: SceneData::default(),
            registry,
            assets,
        }
    }

    pub fn with_assets_dir(assets_dir: impl AsRef<Path>) -> Self {
        let root = assets_dir.as_ref().to_path_buf();
        let registry = Arc::new(AssetRegistry::new(root, None));
        let assets = LocalAssetCache::new(Arc::clone(&registry));
        Self {
            data: SceneData::default(),
            registry,
            assets,
        }
    }

    pub fn sky(&mut self, low_hex: u32, high_hex: u32, sun: Vec3, far_fog: f32) -> &mut Self {
        self.data
            .set_sky(low_hex, high_hex, Some(sun), Some(far_fog));
        self
    }

    pub fn ground(
        &mut self,
        half_size: f32,
        color_hex: u32,
        y: f32,
        grid_m: Option<f32>,
    ) -> Result<&mut Self> {
        self.data.ground(half_size, color_hex, y, grid_m)?;
        Ok(self)
    }

    pub fn camera(&mut self, cam: Vec3, look: Vec3, lens_mm: f32) -> &mut Self {
        self.data.set_camera(cam, look, lens_mm, 0.0);
        self
    }

    pub fn pbr(&mut self, enabled: bool) -> &mut Self {
        self.data.pbr = enabled;
        self
    }

    pub fn group(&mut self, group_id: u32) -> &mut Self {
        self.data.group = group_id;
        self
    }

    pub fn box_at(&mut self, pos: Vec3, size: Vec3, color_hex: u32) -> Result<&mut Self> {
        self.data.box_prim(
            &mut self.assets,
            BoxSpec {
                frame: Frame::default(),
                pos,
                size,
                color: color_hex,
                rot: Mat3::IDENTITY,
                top_scale: Vec3::ONE,
                shear: 0.0,
            },
        )?;
        Ok(self)
    }

    pub fn ball_at(&mut self, pos: Vec3, radius: f32, color_hex: u32) -> Result<&mut Self> {
        self.data.ball(
            &mut self.assets,
            BallSpec {
                frame: Frame::default(),
                pos,
                size: Vec3::splat(radius * 2.0),
                color: color_hex,
                rot: Mat3::IDENTITY,
                segments: 20,
            },
        )?;
        Ok(self)
    }

    pub fn sdf_at(
        &mut self,
        nodes: &[SdfNode],
        pos: Vec3,
        resolution: usize,
        color_hex: u32,
        material: Option<PbrMaterial>,
    ) -> Result<&mut Self> {
        let mesh = self.assets.get_or_create_sdf(nodes, resolution, None)?;
        let opts = ModelOpts {
            color: Some(color_hex),
            material,
            ..ModelOpts::default()
        };
        self.data
            .push_mesh_instance(mesh, "sdk-sdf", Frame::default(), pos, &opts)?;
        Ok(self)
    }

    pub fn model_at(
        &mut self,
        glb_path: impl AsRef<Path>,
        pos: Vec3,
        opts: &ModelOpts,
    ) -> Result<&mut Self> {
        let mesh = self.registry.load_glb_direct(glb_path.as_ref())?;
        let handle = crate::assets::MeshHandle::from(mesh.as_ref());
        let name = glb_path
            .as_ref()
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("model");
        self.data
            .push_mesh_instance(handle, name, Frame::default(), pos, opts)?;
        Ok(self)
    }

    /// Render a single frame into RGBA8 bytes using GPU (`wgpu`) or CPU fallback.
    pub fn render_rgba(
        &self,
        width: u32,
        height: u32,
        pass: RenderPass,
        cpu_raster: bool,
        software: bool,
    ) -> Result<Vec<u8>> {
        let u = self.data.build_uniforms(width, height, pass)?;
        if cpu_raster {
            let mut cpu = CpuRasterizer::new(width, height);
            return cpu.render_one(
                &u,
                &self.data.triangles,
                &self.data.instances,
                &self.registry,
            );
        }
        struct OneShot(Option<Vec<u8>>);
        impl FrameConsumer for OneShot {
            fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
                Vec::new()
            }
            fn on_frame(&mut self, _tag: FrameTag, buf: Vec<u8>) -> Result<()> {
                self.0 = Some(buf);
                Ok(())
            }
        }
        let mut gpu = HeadlessRenderer::new(width, height, software, 4)?;
        let tag = FrameTag {
            frame_idx: 0,
            pass_idx: 0,
            shot_num: 1,
            lens_mm: self.data.lens_mm,
        };
        let mut sink = OneShot(None);
        gpu.upload_frame(&self.registry, &self.data.triangles, &self.data.instances)?;
        gpu.submit_pass_with_post(tag, &u, None, &mut sink)?;
        gpu.flush(&mut sink)?;
        sink.0
            .ok_or_else(|| anyhow::anyhow!("GPU renderer returned no frame"))
    }

    /// Render a single frame directly to PNG via GPU or CPU rasterizer.
    pub fn render_still_png(
        &self,
        out_path: impl AsRef<Path>,
        width: u32,
        height: u32,
        pass: RenderPass,
        cpu_raster: bool,
        software: bool,
    ) -> Result<()> {
        let rgba = self.render_rgba(width, height, pass, cpu_raster, software)?;
        write_png_rgba(out_path.as_ref(), width, height, &rgba)
    }

    /// Render a single frame via cross-platform compute BVH path tracing on `wgpu`.
    pub fn render_pathtrace_png(
        &self,
        out_path: impl AsRef<Path>,
        width: u32,
        height: u32,
        cfg: &PathtraceConfig,
    ) -> Result<()> {
        let base_u = self.data.build_uniforms(width, height, RenderPass::Guide)?;
        let (rgba, _, _) = render_pathtrace_still(
            &base_u,
            &self.data.triangles,
            &self.data.instances,
            &self.registry,
            cfg,
        )?;
        write_png_rgba(out_path.as_ref(), width, height, &rgba)
    }

    /// Utility to construct a `Mat4` TRS matrix for custom `SceneInstance` pushes.
    pub fn trs(pos: Vec3, rot: Mat3, scale: Vec3) -> Mat4 {
        Mat4::from_translation(pos) * Mat4::from_mat3(rot * Mat3::from_diagonal(scale))
    }
}
