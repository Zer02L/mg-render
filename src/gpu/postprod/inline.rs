use anyhow::{Context, Result, bail};

use crate::gpu::pipeline::create_target_texture;
use crate::gpu::readback::RING_SIZE;
use crate::gpu::shader_abi::{POST_UNIFORMS_SIZE, POSTPROD_VS_WGSL, PostUniforms};
use crate::postprod::{LutSpace, PostParams};

use super::types::{
    LutPassConfig, LutUniforms, MAX_POSTPROD_PASSES, POST_LUT_WGSL, PostPass, PostPassSpec, TexId,
    make_flex_bg, make_flex_bgl, make_fullscreen_pipeline, make_lut_bgl, make_pass_bg,
};

/// Configuration for optional in-VRAM post-production attached to `HeadlessRenderer`.
#[derive(Clone, Debug)]
pub struct InlinePostConfig {
    pub specs: Vec<PostPassSpec>,
    pub params: PostParams,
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
    width: u32,
    height: u32,
    half_size: Option<(u32, u32)>,
    passes: Vec<PostPass>,
    final_is_ping: bool,
    uniforms_full: [wgpu::Buffer; RING_SIZE],
    uniforms_half: Option<[wgpu::Buffer; RING_SIZE]>,
    ping_full_tex: wgpu::Texture,
    pong_full_tex: wgpu::Texture,
    ping_full_view: wgpu::TextureView,
    pong_full_view: wgpu::TextureView,
    _half_targets: Option<(
        wgpu::Texture,
        wgpu::Texture,
        wgpu::TextureView,
        wgpu::TextureView,
    )>,
    half_views: Option<(wgpu::TextureView, wgpu::TextureView)>,
}

impl InlinePostprod {
    #[allow(clippy::too_many_arguments)]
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
        let has_lut = cfg.lut.is_some();
        let effective_scales: Vec<u32> = cfg
            .specs
            .iter()
            .enumerate()
            .map(|(idx, s)| {
                let is_last = idx + 1 == cfg.specs.len() && !has_lut;
                if is_last || width < 4 || height < 4 || s.scale_div < 2 {
                    1
                } else {
                    2
                }
            })
            .collect();
        let needs_half = effective_scales.contains(&2);
        let half_size = needs_half.then_some(((width / 2).max(1), (height / 2).max(1)));

        let vs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("inline-postprod-vs"),
            source: wgpu::ShaderSource::Wgsl(POSTPROD_VS_WGSL.into()),
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("inline-postprod-sampler"),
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
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("{prefix}-{i}")),
                    size: POST_UNIFORMS_SIZE as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
        };
        let uniforms_full = create_uniforms("inline-pp-u-full");
        let uniforms_half = needs_half.then(|| create_uniforms("inline-pp-u-half"));

        let rt_usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        let ping_full_tex = create_target_texture(
            device,
            "inline-pp-ping-full",
            width,
            height,
            1,
            format,
            rt_usage,
        );
        let pong_full_tex = create_target_texture(
            device,
            "inline-pp-pong-full",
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
            let p0 = create_target_texture(device, "inline-pp-ping-half", hw, hh, 1, format, usage);
            let p1 = create_target_texture(device, "inline-pp-pong-half", hw, hh, 1, format, usage);
            let v0 = p0.create_view(&Default::default());
            let v1 = p1.create_view(&Default::default());
            (p0, p1, v0, v1)
        });
        let half_views = half_targets
            .as_ref()
            .map(|(_, _, v0, v1)| (v0.clone(), v1.clone()));

        let mut prev_tex = TexId::Orig;
        let mut full_flip = false;
        let mut half_flip = false;
        let mut passes = Vec::with_capacity(cfg.pass_count());

        let view_for = |id: TexId| -> Result<&wgpu::TextureView> {
            match id {
                TexId::Orig => Ok(orig_view),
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

        for (idx, spec) in cfg.specs.iter().enumerate() {
            let bgl = make_flex_bgl(
                device,
                spec.uses_orig_tex,
                spec.uses_depth_tex,
                spec.uses_normal_tex,
                spec.uses_matte_tex,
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
            let src_view = view_for(prev_tex)?;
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
                    &format!("inline-pp-bg-{idx}-s{i}"),
                )
            });
            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
        }

        if let Some(ref lut_cfg) = cfg.lut {
            let size = lut_cfg.lut.size;
            let lut_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("inline-pp-lut-3d"),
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
            queue.write_texture(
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
            let lut_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("inline-pp-lut-u"),
                size: std::mem::size_of::<LutUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&lut_buf, 0, bytemuck::bytes_of(&lut_u));
            let lut_bgl = make_lut_bgl(device);
            let lut_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("inline-pp-lut-pl"),
                bind_group_layouts: &[Some(&lut_bgl)],
                immediate_size: 0,
            });
            let pipeline = make_fullscreen_pipeline(
                device,
                &vs_module,
                POST_LUT_WGSL,
                &lut_pl,
                format,
                cache,
                "inline-pp-lut-pipeline",
            );
            let dst = if !full_flip {
                TexId::PingFull
            } else {
                TexId::PongFull
            };
            let src_view = view_for(prev_tex)?;
            let bgs: [wgpu::BindGroup; RING_SIZE] = std::array::from_fn(|i| {
                make_pass_bg(
                    device,
                    &lut_bgl,
                    &lut_buf,
                    src_view,
                    &sampler,
                    Some(&lut_view),
                    &format!("inline-pp-lut-bg-{i}"),
                )
            });
            passes.push(PostPass { pipeline, dst, bgs });
            prev_tex = dst;
        }

        let final_is_ping = matches!(prev_tex, TexId::PingFull);
        Ok(Self {
            width,
            height,
            half_size,
            passes,
            final_is_ping,
            uniforms_full,
            uniforms_half,
            ping_full_tex,
            pong_full_tex,
            ping_full_view,
            pong_full_view,
            _half_targets: half_targets,
            half_views,
        })
    }

    pub(crate) fn output_tex(&self) -> &wgpu::Texture {
        if self.final_is_ping {
            &self.ping_full_tex
        } else {
            &self.pong_full_tex
        }
    }

    pub(crate) fn output_view(&self) -> &wgpu::TextureView {
        if self.final_is_ping {
            &self.ping_full_view
        } else {
            &self.pong_full_view
        }
    }

    pub(crate) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        queue: &wgpu::Queue,
        slot_idx: usize,
        post_uniforms: &PostUniforms,
    ) -> Result<()> {
        let mut full_u = *post_uniforms;
        full_u.resolution = [
            self.width as f32,
            self.height as f32,
            1.0 / self.width.max(1) as f32,
            1.0 / self.height.max(1) as f32,
        ];
        queue.write_buffer(
            &self.uniforms_full[slot_idx],
            0,
            bytemuck::bytes_of(&full_u),
        );
        if let (Some(u_half), Some((hw, hh))) = (&self.uniforms_half, self.half_size) {
            let mut half_u = full_u;
            half_u.resolution = [hw as f32, hh as f32, 1.0 / hw as f32, 1.0 / hh as f32];
            queue.write_buffer(&u_half[slot_idx], 0, bytemuck::bytes_of(&half_u));
        }

        for pass_state in &self.passes {
            let dst_view = match pass_state.dst {
                TexId::PingFull => &self.ping_full_view,
                TexId::PongFull => &self.pong_full_view,
                TexId::PingHalf => {
                    &self
                        .half_views
                        .as_ref()
                        .context("half-resolution ping view missing")?
                        .0
                }
                TexId::PongHalf => {
                    &self
                        .half_views
                        .as_ref()
                        .context("half-resolution pong view missing")?
                        .1
                }
                TexId::Orig => bail!("internal error: orig texture cannot be a render destination"),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("inline-postprod-pass"),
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
        Ok(())
    }
}
