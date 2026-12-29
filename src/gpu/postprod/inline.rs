use anyhow::{Context, Result, bail};

use crate::gpu::readback::RING_SIZE;
use crate::gpu::shader_abi::{POSTPROD_VS_WGSL, PostUniforms};

use super::types::{
    LutPassConfig, MAX_POSTPROD_PASSES, PostPass, PostPassSpec, PostTargets, TexId, build_lut_pass,
    create_post_sampler, create_post_uniform_ring, encode_post_passes, make_flex_bg, make_flex_bgl,
    make_fullscreen_pipeline, next_ping_pong_dst, resolve_effective_scales, write_post_uniforms,
};

/// Configuration for optional in-VRAM post-production attached to `HeadlessRenderer`.
#[derive(Clone, Debug)]
pub struct InlinePostConfig {
    pub specs: Vec<PostPassSpec>,
    pub params: crate::postprod::PostParams,
    pub lut: Option<LutPassConfig>,
}

impl InlinePostConfig {
    pub fn uses_gbuffer(&self) -> bool {
        self.specs.iter().any(PostPassSpec::uses_gbuffer)
    }

    pub fn pass_count(&self) -> usize {
        self.specs.len() + usize::from(self.lut.is_some())
    }
}

/// Shared-device fullscreen post-production graph reading `HeadlessRenderer`'s color (and optional
/// `Rgba16Float` depth + `Rgba8Unorm` normal/matte) textures directly in VRAM without encode/decode.
pub(crate) struct InlinePostprod {
    targets: PostTargets,
    passes: Vec<PostPass>,
    final_is_ping: bool,
    uniforms_full: [wgpu::Buffer; RING_SIZE],
    uniforms_half: Option<[wgpu::Buffer; RING_SIZE]>,
}

impl InlinePostprod {
    #[allow(
        clippy::too_many_arguments,
        reason = "passes explicit wgpu render targets and G-buffer views"
    )]
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        cache: Option<&wgpu::PipelineCache>,
        width: u32,
        height: u32,
        cfg: &InlinePostConfig,
        orig_view: &wgpu::TextureView,
        gbuf_views: Option<&[wgpu::TextureView; 3]>,
    ) -> Result<Self> {
        if cfg.specs.len() > MAX_POSTPROD_PASSES {
            bail!(
                "inline postprod allows at most {MAX_POSTPROD_PASSES} passes (got {})",
                cfg.specs.len()
            );
        }
        if cfg.pass_count() == 0 {
            bail!("inline postprod requires at least 1 pass");
        }
        if cfg.uses_gbuffer() && gbuf_views.is_none() {
            bail!("internal error: inline postprod shader requires G-buffer views");
        }

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let (effective_scales, half_size) =
            resolve_effective_scales(&cfg.specs, width, height, cfg.lut.is_some());

        let vs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("inline-postprod-vs"),
            source: wgpu::ShaderSource::Wgsl(POSTPROD_VS_WGSL.into()),
        });
        let sampler = create_post_sampler(device, "inline-postprod-sampler");
        let uniforms_full = create_post_uniform_ring(device, "inline-pp-u-full");
        let uniforms_half = half_size.map(|_| create_post_uniform_ring(device, "inline-pp-u-half"));
        let targets = PostTargets::new(device, "inline-pp", width, height, half_size, format);

        let mut prev_tex = TexId::Orig;
        let mut full_flip = false;
        let mut half_flip = false;
        let mut passes = Vec::with_capacity(cfg.pass_count());

        for (idx, spec) in cfg.specs.iter().enumerate() {
            let bgl = make_flex_bgl(
                device,
                spec.uses_orig_tex,
                spec.uses_depth_tex,
                spec.uses_normal_tex,
                spec.uses_matte_tex,
                false,
                &format!("inline-pp-bgl-{idx}"),
            );
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(&format!("inline-pp-pl-{idx}")),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });
            let pipeline = make_fullscreen_pipeline(
                device,
                &vs_module,
                &spec.wgsl,
                &pl,
                format,
                cache,
                &format!("inline-pp-pipeline-{idx}"),
            );
            let is_half = effective_scales[idx] == 2;
            let dst = next_ping_pong_dst(is_half, &mut full_flip, &mut half_flip);
            let u_ring = if is_half {
                uniforms_half
                    .as_ref()
                    .context("half-resolution uniform ring missing")?
            } else {
                &uniforms_full
            };
            let src_view = targets.view_for(prev_tex, orig_view)?;
            let depth_v = spec
                .uses_depth_tex
                .then(|| gbuf_views.map(|g| &g[0]))
                .flatten();
            let normal_v = spec
                .uses_normal_tex
                .then(|| gbuf_views.map(|g| &g[1]))
                .flatten();
            let matte_v = spec
                .uses_matte_tex
                .then(|| gbuf_views.map(|g| &g[2]))
                .flatten();
            let bgs: [wgpu::BindGroup; RING_SIZE] = std::array::from_fn(|i| {
                make_flex_bg(
                    device,
                    &bgl,
                    &u_ring[i],
                    src_view,
                    &sampler,
                    spec.uses_orig_tex.then_some(orig_view),
                    depth_v,
                    normal_v,
                    matte_v,
                    None,
                    &format!("inline-pp-bg-{idx}-s{i}"),
                )
            });
            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
        }

        if let Some(ref lut_cfg) = cfg.lut {
            let dst = next_ping_pong_dst(false, &mut full_flip, &mut half_flip);
            let src_view = targets.view_for(prev_tex, orig_view)?;
            passes.push(build_lut_pass(
                device,
                queue,
                &vs_module,
                &sampler,
                format,
                cache,
                "inline-pp",
                lut_cfg,
                dst,
                |_| Ok(src_view),
            )?);
            prev_tex = dst;
        }

        Ok(Self {
            targets,
            passes,
            final_is_ping: matches!(prev_tex, TexId::PingFull),
            uniforms_full,
            uniforms_half,
        })
    }

    pub(crate) fn output_tex(&self) -> &wgpu::Texture {
        self.targets.final_tex(self.final_is_ping)
    }

    pub(crate) fn output_view(&self) -> &wgpu::TextureView {
        self.targets.final_view(self.final_is_ping)
    }

    pub(crate) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        slot_idx: usize,
        post_uniforms: &PostUniforms,
    ) -> Result<()> {
        write_post_uniforms(
            queue,
            self.targets.width,
            self.targets.height,
            self.targets.half_size,
            &self.uniforms_full,
            self.uniforms_half.as_ref(),
            slot_idx,
            post_uniforms,
        );
        encode_post_passes(
            encoder,
            &self.targets,
            &self.passes,
            slot_idx,
            "inline-postprod-pass",
        )
    }
}
