mod inline;
mod types;

pub use inline::InlinePostConfig;
pub(crate) use inline::InlinePostprod;
pub use types::{
    LutPassConfig, MAX_POSTPROD_PASSES, MaskCompositeConfig, MaskMode, PostPassSpec,
    PostprodExtras, WipeMode,
};

use crate::postprod::LutSpace;
use crate::video::VideoPixelFormat;
use anyhow::{Context, Result, bail};

use super::context::GpuContext;
use super::nv12::{Nv12Converter, supports_nv12};
use super::pipeline::create_target_texture;
use super::probe::AdapterReport;
use super::readback::{FrameConsumer, FrameTag, RING_SIZE, ReadbackRing};
use super::shader_abi::{POST_UNIFORMS_SIZE, POSTPROD_VS_WGSL, PostUniforms};
use types::{
    LutUniforms, MaskUniforms, POST_LUT_WGSL, POST_MASK_COMPOSITE_WGSL, POST_WIPE_WGSL, PostPass,
    TexId, WipeUniforms, make_aux_orig_bgl, make_fullscreen_pipeline, make_lut_bgl, make_pass_bg,
    make_post_bgl,
};

/// Multi-pass GPU fullscreen post-production renderer using full/half-res ping-pong
/// `Rgba8Unorm` targets, optional GPU NV12 packing, and triple-buffered rings.
pub struct PostprodRenderer {
    ctx: GpuContext,
    width: u32,
    height: u32,
    half_size: Option<(u32, u32)>,
    pixel_format: VideoPixelFormat,

    passes: Vec<PostPass>,
    final_is_ping: bool,
    uniforms_full: [wgpu::Buffer; RING_SIZE],
    uniforms_half: Option<[wgpu::Buffer; RING_SIZE]>,
    wipe_uniforms: Option<[wgpu::Buffer; RING_SIZE]>,
    orig_texs: [wgpu::Texture; RING_SIZE],
    ping_full_tex: wgpu::Texture,
    pong_full_tex: wgpu::Texture,
    ping_full_view: wgpu::TextureView,
    pong_full_view: wgpu::TextureView,
    half_targets: Option<(
        wgpu::Texture,
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::TextureView,
    )>,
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

        let effective_scales: Vec<u32> = specs
            .iter()
            .enumerate()
            .map(|(idx, s)| {
                let is_overall_last = idx + 1 == specs.len() && extras.pass_count() == 0;
                if is_overall_last || width < 4 || height < 4 || s.scale_div < 2 {
                    1
                } else {
                    2
                }
            })
            .collect();
        let needs_half = effective_scales.contains(&2);
        let half_size = needs_half.then_some(((width / 2).max(1), (height / 2).max(1)));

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

        let sampler = ctx.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("postprod-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let create_uniforms = |prefix: &str| -> [wgpu::Buffer; RING_SIZE] {
            std::array::from_fn(|i| {
                ctx.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("{prefix}-{i}")),
                    size: POST_UNIFORMS_SIZE as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
        };
        let uniforms_full = create_uniforms("postprod-uniform-full");
        let uniforms_half = needs_half.then(|| create_uniforms("postprod-uniform-half"));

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

        let rt_usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        let ping_full_tex = create_target_texture(
            &ctx.device,
            "postprod-ping-full",
            width,
            height,
            1,
            format,
            rt_usage,
        );
        let pong_full_tex = create_target_texture(
            &ctx.device,
            "postprod-pong-full",
            width,
            height,
            1,
            format,
            rt_usage,
        );
        let ping_full_view = ping_full_tex.create_view(&Default::default());
        let pong_full_view = pong_full_tex.create_view(&Default::default());

        let half_targets = half_size.map(|(hw, hh)| {
            let usage =
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            let p0 =
                create_target_texture(&ctx.device, "postprod-ping-half", hw, hh, 1, format, usage);
            let p1 =
                create_target_texture(&ctx.device, "postprod-pong-half", hw, hh, 1, format, usage);
            let v0 = p0.create_view(&Default::default());
            let v1 = p1.create_view(&Default::default());
            (p0, p1, v0, v1)
        });

        let mut prev_tex = TexId::Orig;
        let mut full_flip = false;
        let mut half_flip = false;
        let mut passes = Vec::with_capacity(total_passes);

        let view_for = |id: TexId, slot: usize| -> Result<&wgpu::TextureView> {
            match id {
                TexId::Orig => Ok(&orig_views[slot]),
                TexId::PingFull => Ok(&ping_full_view),
                TexId::PongFull => Ok(&pong_full_view),
                TexId::PingHalf => Ok(&half_targets
                    .as_ref()
                    .context("half-resolution ping target missing")?
                    .2),
                TexId::PongHalf => Ok(&half_targets
                    .as_ref()
                    .context("half-resolution pong target missing")?
                    .3),
            }
        };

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
            let dst = if is_half {
                let id = if !half_flip {
                    TexId::PingHalf
                } else {
                    TexId::PongHalf
                };
                half_flip = !half_flip;
                id
            } else {
                let id = if !full_flip {
                    TexId::PingFull
                } else {
                    TexId::PongFull
                };
                full_flip = !full_flip;
                id
            };

            let u_ring = if is_half {
                uniforms_half
                    .as_ref()
                    .context("half-resolution uniform ring missing")?
            } else {
                &uniforms_full
            };
            let bgl = if spec.uses_orig_tex { &bgl4 } else { &bgl3 };
            let mut bgs_vec = Vec::with_capacity(RING_SIZE);
            for i in 0..RING_SIZE {
                let src_view = view_for(prev_tex, i)?;
                bgs_vec.push(make_pass_bg(
                    &ctx.device,
                    bgl,
                    &u_ring[i],
                    src_view,
                    &sampler,
                    spec.uses_orig_tex.then_some(&orig_views[i]),
                    &format!("pp-pass{idx}-slot{i}"),
                ));
            }
            let bgs: [wgpu::BindGroup; RING_SIZE] = bgs_vec
                .try_into()
                .map_err(|_| anyhow::anyhow!("bind group ring size mismatch"))?;

            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
        }

        if let Some(ref lut_cfg) = extras.lut {
            let size = lut_cfg.lut.size;
            let lut_tex = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("postprod-lut-3d"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: size,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            ctx.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &lut_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &lut_cfg.lut.data_rgba8,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size * 4),
                    rows_per_image: Some(size),
                },
                wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: size,
                },
            );
            let lut_view = lut_tex.create_view(&Default::default());
            let lut_u = LutUniforms {
                domain_min_size: [
                    lut_cfg.lut.domain_min[0],
                    lut_cfg.lut.domain_min[1],
                    lut_cfg.lut.domain_min[2],
                    size as f32,
                ],
                domain_max_mix: [
                    lut_cfg.lut.domain_max[0],
                    lut_cfg.lut.domain_max[1],
                    lut_cfg.lut.domain_max[2],
                    lut_cfg.mix.clamp(0.0, 1.0),
                ],
                flags: [
                    if lut_cfg.space == LutSpace::Linear {
                        1.0
                    } else {
                        0.0
                    },
                    0.0,
                    0.0,
                    0.0,
                ],
            };
            let lut_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("postprod-lut-uniform"),
                size: std::mem::size_of::<LutUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue
                .write_buffer(&lut_buf, 0, bytemuck::bytes_of(&lut_u));
            let lut_bgl = make_lut_bgl(&ctx.device);
            let lut_pl = ctx
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("postprod-lut-pl"),
                    bind_group_layouts: &[Some(&lut_bgl)],
                    immediate_size: 0,
                });
            let pipeline = make_fullscreen_pipeline(
                &ctx.device,
                &vs_module,
                POST_LUT_WGSL,
                &lut_pl,
                format,
                ctx.pipeline_cache.as_ref(),
                "postprod-lut-pipeline",
            );
            let dst = if !full_flip {
                TexId::PingFull
            } else {
                TexId::PongFull
            };
            full_flip = !full_flip;
            let mut bgs_vec = Vec::with_capacity(RING_SIZE);
            for i in 0..RING_SIZE {
                bgs_vec.push(make_pass_bg(
                    &ctx.device,
                    &lut_bgl,
                    &lut_buf,
                    view_for(prev_tex, i)?,
                    &sampler,
                    Some(&lut_view),
                    &format!("pp-lut-slot{i}"),
                ));
            }
            let bgs: [wgpu::BindGroup; RING_SIZE] = bgs_vec
                .try_into()
                .map_err(|_| anyhow::anyhow!("bind group ring size mismatch"))?;
            passes.push(PostPass { pipeline, dst, bgs });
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
            let dst = if !full_flip {
                TexId::PingFull
            } else {
                TexId::PongFull
            };
            full_flip = !full_flip;
            let mut bgs_vec = Vec::with_capacity(RING_SIZE);
            for (i, ov) in orig_views.iter().enumerate() {
                bgs_vec.push(make_pass_bg(
                    &ctx.device,
                    &mask_bgl,
                    &mask_buf,
                    view_for(prev_tex, i)?,
                    &sampler,
                    Some(ov),
                    &format!("pp-mask-slot{i}"),
                ));
            }
            let bgs: [wgpu::BindGroup; RING_SIZE] = bgs_vec
                .try_into()
                .map_err(|_| anyhow::anyhow!("bind group ring size mismatch"))?;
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
            let dst = if !full_flip {
                TexId::PingFull
            } else {
                TexId::PongFull
            };
            let mut bgs_vec = Vec::with_capacity(RING_SIZE);
            for i in 0..RING_SIZE {
                bgs_vec.push(make_pass_bg(
                    &ctx.device,
                    &wipe_bgl,
                    &w_bufs[i],
                    view_for(prev_tex, i)?,
                    &sampler,
                    Some(&orig_views[i]),
                    &format!("pp-wipe-slot{i}"),
                ));
            }
            let bgs: [wgpu::BindGroup; RING_SIZE] = bgs_vec
                .try_into()
                .map_err(|_| anyhow::anyhow!("bind group ring size mismatch"))?;
            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
            Some(w_bufs)
        } else {
            None
        };

        let final_is_ping = matches!(prev_tex, TexId::PingFull);
        let final_view = if final_is_ping {
            &ping_full_view
        } else {
            &pong_full_view
        };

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
            width,
            height,
            half_size,
            pixel_format,
            passes,
            final_is_ping,
            uniforms_full,
            uniforms_half,
            wipe_uniforms,
            orig_texs,
            ping_full_tex,
            pong_full_tex,
            ping_full_view,
            pong_full_view,
            half_targets,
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
        let expected = (self.width as usize) * (self.height as usize) * 4;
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
                bytes_per_row: Some(self.width * 4),
                rows_per_image: Some(self.height),
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.write_buffer(
            &self.uniforms_full[slot_idx],
            0,
            bytemuck::bytes_of(post_uniforms),
        );
        if let (Some(u_half), Some((hw, hh))) = (&self.uniforms_half, self.half_size) {
            let mut half_u = *post_uniforms;
            half_u.resolution = [hw as f32, hh as f32, 1.0 / hw as f32, 1.0 / hh as f32];
            self.ctx
                .queue
                .write_buffer(&u_half[slot_idx], 0, bytemuck::bytes_of(&half_u));
        }
        if let Some(ref w_bufs) = self.wipe_uniforms {
            let wu = WipeUniforms {
                resolution: [
                    self.width as f32,
                    self.height as f32,
                    1.0 / self.width.max(1) as f32,
                    1.0 / self.height.max(1) as f32,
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

        for pass_state in &self.passes {
            let dst_view = match pass_state.dst {
                TexId::PingFull => &self.ping_full_view,
                TexId::PongFull => &self.pong_full_view,
                TexId::PingHalf => {
                    &self
                        .half_targets
                        .as_ref()
                        .context("half-resolution ping target missing")?
                        .2
                }
                TexId::PongHalf => {
                    &self
                        .half_targets
                        .as_ref()
                        .context("half-resolution pong target missing")?
                        .3
                }
                TexId::Orig => bail!("internal error: orig texture cannot be a render destination"),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("postprod-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: dst_view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pass_state.pipeline);
            pass.set_bind_group(0, &pass_state.bgs[slot_idx], &[]);
            pass.draw(0..3, 0..1);
        }

        if let (Some(nv12), Some(bg)) = (&self.nv12, &self.nv12_bg_final) {
            nv12.encode_and_copy(
                &mut encoder,
                bg,
                self.readback.staging_buffer(slot_idx),
                self.readback.padded_bpr(),
            );
        } else {
            let final_tex = if self.final_is_ping {
                &self.ping_full_tex
            } else {
                &self.pong_full_tex
            };
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: final_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: self.readback.staging_buffer(slot_idx),
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(self.readback.padded_bpr()),
                        rows_per_image: Some(self.height),
                    },
                },
                wgpu::Extent3d {
                    width: self.width,
                    height: self.height,
                    depth_or_array_layers: 1,
                },
            );
        }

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
