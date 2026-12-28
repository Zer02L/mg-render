mod inline;
mod types;

pub use inline::InlinePostConfig;
pub(crate) use inline::InlinePostprod;
pub use types::{
    LutPassConfig, MAX_POSTPROD_PASSES, MaskCompositeConfig, MaskMode, PostPassSpec,
    PostprodExtras, WipeMode,
};

use crate::video::VideoPixelFormat;
use anyhow::{Context, Result, bail};

use super::context::GpuContext;
use super::nv12::{Nv12Converter, supports_nv12};
use super::pipeline::create_target_texture;
use super::probe::AdapterReport;
use super::readback::{FrameConsumer, FrameTag, RING_SIZE, ReadbackRing};
use super::renderer::encode_output_copy;
use super::shader_abi::{POSTPROD_VS_WGSL, PostUniforms};
use types::{
    MaskUniforms, POST_MASK_COMPOSITE_WGSL, POST_WIPE_WGSL, PostPass, PostTargets, TexId,
    WipeUniforms, build_lut_pass, create_post_sampler, create_post_uniform_ring,
    encode_post_passes, make_aux_orig_bgl, make_fullscreen_pipeline, make_pass_bg, make_post_bgl,
    make_ring_bgs, next_ping_pong_dst, resolve_effective_scales, write_post_uniforms,
};

/// Multi-pass GPU fullscreen post-production renderer using full/half-res ping-pong
/// `Rgba8Unorm` targets, optional GPU NV12 packing, and triple-buffered rings.
pub struct PostprodRenderer {
    ctx: GpuContext,
    targets: PostTargets,
    pixel_format: VideoPixelFormat,

    passes: Vec<PostPass>,
    final_is_ping: bool,
    uniforms_full: [wgpu::Buffer; RING_SIZE],
    uniforms_half: Option<[wgpu::Buffer; RING_SIZE]>,
    wipe_uniforms: Option<[wgpu::Buffer; RING_SIZE]>,
    orig_texs: [wgpu::Texture; RING_SIZE],
    nv12: Option<Nv12Converter>,
    nv12_bg_final: Option<wgpu::BindGroup>,

    readback: ReadbackRing,
}

impl PostprodRenderer {
    pub fn new(
        width: u32,
        height: u32,
        force_software: bool,
        specs: &[PostPassSpec],
        extras: &PostprodExtras,
        prefer_nv12: bool,
    ) -> Result<Self> {
        if specs.len() > MAX_POSTPROD_PASSES {
            bail!(
                "postprod shader graph allows at most {MAX_POSTPROD_PASSES} user/preset passes (got {})",
                specs.len()
            );
        }
        let total_passes = specs.len() + extras.pass_count();
        if total_passes == 0 {
            bail!(
                "postprod shader graph requires at least 1 pass (preset, shader, --lut, or --show-mask)"
            );
        }
        let ctx = GpuContext::new(force_software)?;
        let format = wgpu::TextureFormat::Rgba8Unorm;

        let (effective_scales, half_size) =
            resolve_effective_scales(specs, width, height, extras.pass_count() > 0);

        let vs_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("postprod-vs"),
                source: wgpu::ShaderSource::Wgsl(POSTPROD_VS_WGSL.into()),
            });
        let bgl3 = make_post_bgl(&ctx.device, false);
        let bgl4 = make_post_bgl(&ctx.device, true);
        let pl3 = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("postprod-pl-3"),
                bind_group_layouts: &[Some(&bgl3)],
                immediate_size: 0,
            });
        let pl4 = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("postprod-pl-4"),
                bind_group_layouts: &[Some(&bgl4)],
                immediate_size: 0,
            });

        let sampler = create_post_sampler(&ctx.device, "postprod-sampler");
        let uniforms_full = create_post_uniform_ring(&ctx.device, "postprod-uniform-full");
        let uniforms_half =
            half_size.map(|_| create_post_uniform_ring(&ctx.device, "postprod-uniform-half"));

        let orig_texs: [wgpu::Texture; RING_SIZE] = std::array::from_fn(|i| {
            create_target_texture(
                &ctx.device,
                &format!("postprod-orig-{i}"),
                width,
                height,
                1,
                format,
                wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            )
        });
        let orig_views: [wgpu::TextureView; RING_SIZE] =
            std::array::from_fn(|i| orig_texs[i].create_view(&Default::default()));

        let targets = PostTargets::new(&ctx.device, "postprod", width, height, half_size, format);

        let mut prev_tex = TexId::Orig;
        let mut full_flip = false;
        let mut half_flip = false;
        let mut passes = Vec::with_capacity(total_passes);

        for (idx, spec) in specs.iter().enumerate() {
            let pipeline = make_fullscreen_pipeline(
                &ctx.device,
                &vs_module,
                &spec.wgsl,
                if spec.uses_orig_tex { &pl4 } else { &pl3 },
                format,
                ctx.pipeline_cache.as_ref(),
                &format!("postprod-pipeline-{idx}"),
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
            let bgl = if spec.uses_orig_tex { &bgl4 } else { &bgl3 };
            let bgs = make_ring_bgs(|i| {
                Ok(make_pass_bg(
                    &ctx.device,
                    bgl,
                    &u_ring[i],
                    targets.view_for(prev_tex, &orig_views[i])?,
                    &sampler,
                    spec.uses_orig_tex.then_some(&orig_views[i]),
                    &format!("pp-pass{idx}-slot{i}"),
                ))
            })?;

            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
        }

        if let Some(ref lut_cfg) = extras.lut {
            let dst = next_ping_pong_dst(false, &mut full_flip, &mut half_flip);
            passes.push(build_lut_pass(
                &ctx.device,
                &ctx.queue,
                &vs_module,
                &sampler,
                format,
                ctx.pipeline_cache.as_ref(),
                "postprod",
                lut_cfg,
                dst,
                |i| targets.view_for(prev_tex, &orig_views[i]),
            )?);
            prev_tex = dst;
        }

        if let Some(mask_cfg) = extras.mask_composite {
            let mask_u = MaskUniforms {
                resolution: [
                    width as f32,
                    height as f32,
                    1.0 / width.max(1) as f32,
                    1.0 / height.max(1) as f32,
                ],
                params: [
                    mask_cfg.feather_px.max(0.0),
                    if mask_cfg.show_mask { 1.0 } else { 0.0 },
                    0.0,
                    0.0,
                ],
            };
            let mask_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("postprod-mask-uniform"),
                size: std::mem::size_of::<MaskUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue
                .write_buffer(&mask_buf, 0, bytemuck::bytes_of(&mask_u));
            let mask_bgl = make_aux_orig_bgl(
                &ctx.device,
                std::mem::size_of::<MaskUniforms>() as u64,
                "postprod-mask-bgl",
            );
            let mask_pl = ctx
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("postprod-mask-pl"),
                    bind_group_layouts: &[Some(&mask_bgl)],
                    immediate_size: 0,
                });
            let pipeline = make_fullscreen_pipeline(
                &ctx.device,
                &vs_module,
                POST_MASK_COMPOSITE_WGSL,
                &mask_pl,
                format,
                ctx.pipeline_cache.as_ref(),
                "postprod-mask-pipeline",
            );
            let dst = next_ping_pong_dst(false, &mut full_flip, &mut half_flip);
            let bgs = make_ring_bgs(|i| {
                Ok(make_pass_bg(
                    &ctx.device,
                    &mask_bgl,
                    &mask_buf,
                    targets.view_for(prev_tex, &orig_views[i])?,
                    &sampler,
                    Some(&orig_views[i]),
                    &format!("pp-mask-slot{i}"),
                ))
            })?;
            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
        }

        let wipe_uniforms = if extras.wipe.is_some() {
            let w_bufs: [wgpu::Buffer; RING_SIZE] = std::array::from_fn(|i| {
                ctx.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("postprod-wipe-uniform-{i}")),
                    size: std::mem::size_of::<WipeUniforms>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            });
            let wipe_bgl = make_aux_orig_bgl(
                &ctx.device,
                std::mem::size_of::<WipeUniforms>() as u64,
                "postprod-wipe-bgl",
            );
            let wipe_pl = ctx
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("postprod-wipe-pl"),
                    bind_group_layouts: &[Some(&wipe_bgl)],
                    immediate_size: 0,
                });
            let pipeline = make_fullscreen_pipeline(
                &ctx.device,
                &vs_module,
                POST_WIPE_WGSL,
                &wipe_pl,
                format,
                ctx.pipeline_cache.as_ref(),
                "postprod-wipe-pipeline",
            );
            let dst = next_ping_pong_dst(false, &mut full_flip, &mut half_flip);
            let bgs = make_ring_bgs(|i| {
                Ok(make_pass_bg(
                    &ctx.device,
                    &wipe_bgl,
                    &w_bufs[i],
                    targets.view_for(prev_tex, &orig_views[i])?,
                    &sampler,
                    Some(&orig_views[i]),
                    &format!("pp-wipe-slot{i}"),
                ))
            })?;
            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
            Some(w_bufs)
        } else {
            None
        };

        let final_is_ping = matches!(prev_tex, TexId::PingFull);
        let final_view = targets.final_view(final_is_ping);

        let (nv12, nv12_bg_final, pixel_format, readback) =
            if prefer_nv12 && supports_nv12(&ctx.adapter, width, height) {
                let conv = Nv12Converter::new_for_adapter(
                    &ctx.adapter,
                    &ctx.device,
                    width,
                    height,
                    ctx.pipeline_cache.as_ref(),
                );
                let bg = conv.make_bind_group(&ctx.device, final_view, "nv12-bg-postprod");
                let ring = conv.make_readback_ring(&ctx.device, width, height);
                (Some(conv), Some(bg), VideoPixelFormat::Nv12, ring)
            } else {
                let ring = ReadbackRing::new(&ctx.device, width, height);
                (None, None, VideoPixelFormat::Rgba, ring)
            };

        ctx.save_pipeline_cache();

        Ok(Self {
            ctx,
            targets,
            pixel_format,
            passes,
            final_is_ping,
            uniforms_full,
            uniforms_half,
            wipe_uniforms,
            orig_texs,
            nv12,
            nv12_bg_final,
            readback,
        })
    }

    pub fn adapter_info(&self) -> &AdapterReport {
        &self.ctx.adapter_info
    }

    pub fn is_zero_copy_readback(&self) -> bool {
        self.readback.is_zero_copy()
    }

    pub fn pixel_format(&self) -> VideoPixelFormat {
        self.pixel_format
    }

    pub fn submit_frame(
        &mut self,
        tag: FrameTag,
        rgba_in: &[u8],
        post_uniforms: &PostUniforms,
        wipe_split_x: Option<f32>,
        consumer: &mut impl FrameConsumer,
    ) -> Result<()> {
        let w = self.targets.width;
        let h = self.targets.height;
        let expected = (w as usize) * (h as usize) * 4;
        if rgba_in.len() != expected {
            bail!(
                "postprod frame byte size mismatch (got {}, expected {expected})",
                rgba_in.len()
            );
        }

        let slot_idx = self.readback.acquire_slot();
        self.readback
            .collect_slot(&self.ctx.device, slot_idx, consumer)?;

        self.ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.orig_texs[slot_idx],
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_in,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        write_post_uniforms(
            &self.ctx.queue,
            w,
            h,
            self.targets.half_size,
            &self.uniforms_full,
            self.uniforms_half.as_ref(),
            slot_idx,
            post_uniforms,
        );
        if let Some(ref w_bufs) = self.wipe_uniforms {
            let wu = WipeUniforms {
                resolution: [
                    w as f32,
                    h as f32,
                    1.0 / w.max(1) as f32,
                    1.0 / h.max(1) as f32,
                ],
                params: [wipe_split_x.unwrap_or(0.5).clamp(0.0, 1.0), 2.0, 0.0, 0.0],
            };
            self.ctx
                .queue
                .write_buffer(&w_bufs[slot_idx], 0, bytemuck::bytes_of(&wu));
        }

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("postprod-encoder"),
            });
        encode_post_passes(
            &mut encoder,
            &self.targets,
            &self.passes,
            slot_idx,
            "postprod-pass",
        )?;

        let nv12_pair = self.nv12.as_ref().zip(self.nv12_bg_final.as_ref());
        encode_output_copy(
            &mut encoder,
            nv12_pair,
            self.targets.final_tex(self.final_is_ping),
            &self.readback,
            slot_idx,
            w,
            h,
        );

        let sub_idx = self.ctx.queue.submit([encoder.finish()]);
        self.readback.schedule_map(slot_idx, tag, sub_idx);
        Ok(())
    }

    pub fn flush(&mut self, consumer: &mut impl FrameConsumer) -> Result<()> {
        self.readback.flush(&self.ctx.device, consumer)
    }
}

#[cfg(test)]
mod tests {
    use super::types::POST_LUT_WGSL;
    use super::*;

    #[test]
    fn internal_postprod_wgsl_shaders_validate_with_naga() {
        for (name, src) in [
            ("post_lut.wgsl", POST_LUT_WGSL),
            ("post_mask_composite.wgsl", POST_MASK_COMPOSITE_WGSL),
            ("post_wipe.wgsl", POST_WIPE_WGSL),
        ] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{name} parse failed: {}", e.emit_to_string(src)));
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::default(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("{name} validation failed: {e}"));
        }
    }

    #[test]
    fn wipe_mode_parse_and_sweep() {
        assert_eq!(WipeMode::parse("sweep").unwrap(), WipeMode::Sweep);
        assert_eq!(WipeMode::parse("0.35").unwrap(), WipeMode::Static(0.35));
        assert!(WipeMode::parse("1.5").is_err());
        assert!(WipeMode::parse("nope").is_err());
        assert!((WipeMode::Sweep.split_x(0, 10) - 0.1).abs() < 1e-4);
        assert!((WipeMode::Sweep.split_x(5, 11) - 0.9).abs() < 1e-4);
    }
}
