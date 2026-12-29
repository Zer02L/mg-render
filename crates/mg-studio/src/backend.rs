//! GPU/CPU live-preview backend wrapper for `mg-studio` with cached WGSL transition runners.

use anyhow::Result;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use mg_render::assets::AssetRegistry;
use mg_render::cpu_raster::CpuRasterizer;
use mg_render::gpu::{
    FrameTag, GpuTransitionRunner, HeadlessRenderer, SingleFrameConsumer, TransitionBlendCtx,
    blend_transition_frame,
};
use mg_render::scene::{CameraUniforms, RenderPass, SceneInstance, TransitionSpec, Triangle};

enum BackendKind {
    Gpu(Box<HeadlessRenderer>),
    Cpu(Box<CpuRasterizer>),
}

/// Parameters for rendering a single RGBA preview frame through `PreviewBackend`.
pub struct PreviewFrameRequest<'a> {
    pub pass: RenderPass,
    pub uniforms: &'a CameraUniforms,
    pub triangles: &'a [Triangle],
    pub instances: &'a [SceneInstance],
    pub registry: &'a Arc<AssetRegistry>,
    pub width: u32,
    pub height: u32,
    pub overlay: Option<&'a [u8]>,
}

/// Parameters for blending a shot transition frame through `PreviewBackend`'s cached runners.
pub struct PreviewTransitionRequest<'a> {
    pub spec: &'a TransitionSpec,
    pub prev_rgba: &'a [u8],
    pub curr_rgba: &'a [u8],
    pub t: f32,
    pub registry: &'a AssetRegistry,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub total_frames: usize,
    pub frame_idx: usize,
    pub force_software: bool,
}

pub struct PreviewBackend {
    kind: BackendKind,
    tr_runners: HashMap<PathBuf, GpuTransitionRunner>,
    warned_cpu_wgsl: bool,
}

impl PreviewBackend {
    pub fn from_cpu(cpu: CpuRasterizer) -> Self {
        Self {
            kind: BackendKind::Cpu(Box::new(cpu)),
            tr_runners: HashMap::new(),
            warned_cpu_wgsl: false,
        }
    }

    pub fn into_cpu(self) -> Option<CpuRasterizer> {
        match self.kind {
            BackendKind::Cpu(c) => Some(*c),
            BackendKind::Gpu(_) => None,
        }
    }

    pub fn is_gpu(&self) -> bool {
        matches!(self.kind, BackendKind::Gpu(_))
    }

    pub fn open(width: u32, height: u32, software: bool, cpu_raster: bool) -> Self {
        let kind = if cpu_raster {
            BackendKind::Cpu(Box::new(CpuRasterizer::new(width, height)))
        } else {
            match HeadlessRenderer::new_ext(width, height, software, 4, false) {
                Ok(g) => BackendKind::Gpu(Box::new(g)),
                Err(e) => {
                    eprintln!("warning: GPU init failed ({e:#}); using CPU rasterizer");
                    BackendKind::Cpu(Box::new(CpuRasterizer::new(width, height)))
                }
            }
        };
        Self {
            kind,
            tr_runners: HashMap::new(),
            warned_cpu_wgsl: false,
        }
    }

    pub fn label(&self) -> String {
        match &self.kind {
            BackendKind::Gpu(g) => {
                format!("{} ({})", g.adapter_info().name, g.adapter_info().backend)
            }
            BackendKind::Cpu(_) => "CPU Rasterizer".to_string(),
        }
    }

    pub fn render_one_rgba(&mut self, req: &PreviewFrameRequest<'_>) -> Result<Vec<u8>> {
        let frame_bytes = (req.width as usize) * (req.height as usize) * 4;
        match &mut self.kind {
            BackendKind::Gpu(g) => {
                g.configure_passes(&[req.pass]);
                g.upload_frame(req.registry, req.triangles, req.instances)?;
                if let Some(ov) = req.overlay {
                    g.upload_overlay(ov);
                } else {
                    g.clear_overlay();
                }
                let mut sink = SingleFrameConsumer::new(frame_bytes);
                g.submit_pass_with_post(
                    FrameTag {
                        frame_idx: 0,
                        pass_idx: 0,
                        shot_num: 1,
                        lens_mm: 35.0,
                    },
                    req.uniforms,
                    None,
                    &mut sink,
                )?;
                g.flush(&mut sink)?;
                Ok(sink.take().unwrap_or_else(|| vec![0u8; frame_bytes]))
            }
            BackendKind::Cpu(c) => {
                let mut buf = vec![0u8; frame_bytes];
                c.render_into(
                    req.uniforms,
                    req.triangles,
                    req.instances,
                    req.registry,
                    &mut buf,
                );
                Ok(buf)
            }
        }
    }

    /// Blend a shot transition frame, reusing cached GPU WGSL transition runners across frames.
    pub fn blend_transition(&mut self, req: &PreviewTransitionRequest<'_>) -> Result<Vec<u8>> {
        let is_gpu = self.is_gpu();
        let mut tr_ctx = TransitionBlendCtx {
            registry: req.registry,
            width: req.width,
            height: req.height,
            fps: req.fps,
            total_frames: req.total_frames,
            frame_idx: req.frame_idx,
            is_gpu,
            force_software: req.force_software,
            runners: &mut self.tr_runners,
            warned_cpu_wgsl: &mut self.warned_cpu_wgsl,
        };
        blend_transition_frame(req.spec, req.prev_rgba, req.curr_rgba, req.t, &mut tr_ctx)
    }
}
