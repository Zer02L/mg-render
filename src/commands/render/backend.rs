use anyhow::{Result, anyhow};

use crate::assets::AssetRegistry;
use crate::cpu_raster::CpuRasterizer;
use crate::gpu::{AdapterReport, FrameConsumer, FrameTag, HeadlessRenderer};
use crate::scene::{CameraUniforms, RenderPass, SceneInstance, Triangle};

pub(crate) enum FrameRenderer {
    Gpu(Box<HeadlessRenderer>),
    Cpu(CpuRasterizer),
}

struct VecFrameCollector {
    results: Vec<Option<Vec<u8>>>,
    frame_bytes: usize,
}

impl FrameConsumer for VecFrameCollector {
    fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
        Vec::with_capacity(self.frame_bytes)
    }

    fn on_frame(&mut self, tag: FrameTag, buf: Vec<u8>) -> Result<()> {
        self.results[tag.pass_idx] = Some(buf);
        Ok(())
    }
}

impl FrameRenderer {
    pub(crate) fn open(
        width: u32,
        height: u32,
        force_software: bool,
        force_cpu_raster: bool,
        requested_msaa: u32,
    ) -> Self {
        if force_cpu_raster {
            return Self::Cpu(CpuRasterizer::new(width, height));
        }
        match HeadlessRenderer::new(width, height, force_software, requested_msaa) {
            Ok(gpu) => Self::Gpu(Box::new(gpu)),
            Err(err) => {
                eprintln!(
                    "warning: no Vulkan adapter available ({err:#}); falling back to built-in CPU rasterizer"
                );
                Self::Cpu(CpuRasterizer::new(width, height))
            }
        }
    }

    pub(crate) fn adapter_info(&self) -> &AdapterReport {
        match self {
            Self::Gpu(r) => r.adapter_info(),
            Self::Cpu(r) => r.adapter_info(),
        }
    }

    pub(crate) fn is_zero_copy_readback(&self) -> bool {
        match self {
            Self::Gpu(r) => r.is_zero_copy_readback(),
            Self::Cpu(r) => r.is_zero_copy_readback(),
        }
    }

    pub(crate) fn msaa_samples(&self) -> u32 {
        match self {
            Self::Gpu(r) => r.msaa_samples(),
            Self::Cpu(_) => 1,
        }
    }

    pub(crate) fn render_passes_one(
        &mut self,
        base_uniforms: &CameraUniforms,
        triangles: &[Triangle],
        instances: &[SceneInstance],
        registry: &AssetRegistry,
        passes: &[RenderPass],
        guides: bool,
    ) -> Result<Vec<Vec<u8>>> {
        let base_shadow = base_uniforms.light[3];
        match self {
            Self::Gpu(gpu) => {
                gpu.upload_frame(registry, triangles, instances)?;
                let mut collector = VecFrameCollector {
                    results: vec![None; passes.len()],
                    frame_bytes: frame_bytes_for_uniforms(base_uniforms),
                };
                for (pass_idx, &pass) in passes.iter().enumerate() {
                    let u = uniforms_for_pass(base_uniforms, pass, base_shadow, guides);
                    let tag = FrameTag {
                        frame_idx: 0,
                        pass_idx,
                        shot_num: 1,
                        lens_mm: 35.0,
                    };
                    gpu.submit_pass(tag, &u, &mut collector)?;
                }
                gpu.flush(&mut collector)?;
                collector
                    .results
                    .into_iter()
                    .map(|r| r.ok_or_else(|| anyhow!("missing pass output from GPU")))
                    .collect()
            }
            Self::Cpu(cpu) => {
                let mut out = Vec::with_capacity(passes.len());
                for &pass in passes {
                    let u = uniforms_for_pass(base_uniforms, pass, base_shadow, guides);
                    out.push(cpu.render_one(&u, triangles, instances, registry)?);
                }
                Ok(out)
            }
        }
    }
}

pub(crate) fn frame_bytes_for_uniforms(u: &CameraUniforms) -> usize {
    (u.horizon[3] as usize) * (u.zenith[3] as usize) * 4
}

pub(crate) fn uniforms_for_pass(
    base: &CameraUniforms,
    pass: RenderPass,
    base_shadow: f32,
    guides: bool,
) -> CameraUniforms {
    let mut u = *base;
    u.settings[0] = pass.shader_id();
    u.settings[1] = 0;
    let guides_bit = if guides && pass.is_visual() { 1 } else { 0 };
    let clean_bit = if pass.is_clean() { 2 } else { 0 };
    u.settings[3] = guides_bit | clean_bit;
    u.light[3] = if pass == RenderPass::Guide {
        base_shadow
    } else {
        0.0
    };
    u
}
