use anyhow::{Context, Result, bail};

use crate::postprod::LutSpace;

use super::super::pipeline::create_target_texture;
use super::super::readback::RING_SIZE;
use super::super::shader_abi::{POST_UNIFORMS_SIZE, PostUniforms};
use super::bind_groups::{make_fullscreen_pipeline, make_lut_bgl, make_pass_bg};
use super::config::{LutPassConfig, LutUniforms, POST_LUT_WGSL, PostPass, PostPassSpec, TexId};

pub(super) struct PostTargets {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) half_size: Option<(u32, u32)>,
    pub(super) ping_full_tex: wgpu::Texture,
    pub(super) pong_full_tex: wgpu::Texture,
    pub(super) ping_full_view: wgpu::TextureView,
    pub(super) pong_full_view: wgpu::TextureView,
    _half_texs: Option<(wgpu::Texture, wgpu::Texture)>,
    half_views: Option<(wgpu::TextureView, wgpu::TextureView)>,
}

impl PostTargets {
    pub(super) fn new(
        device: &wgpu::Device,
        label_prefix: &str,
        width: u32,
        height: u32,
        half_size: Option<(u32, u32)>,
        format: wgpu::TextureFormat,
    ) -> Self {
        let rt_usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        let ping_full_tex = create_target_texture(
            device,
            &format!("{label_prefix}-ping-full"),
            width,
            height,
            1,
            format,
            rt_usage,
        );
        let pong_full_tex = create_target_texture(
            device,
            &format!("{label_prefix}-pong-full"),
            width,
            height,
            1,
            format,
            rt_usage,
        );
        let ping_full_view = ping_full_tex.create_view(&Default::default());
        let pong_full_view = pong_full_tex.create_view(&Default::default());

        let (half_texs, half_views) = match half_size {
            Some((hw, hh)) => {
                let usage =
                    wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
                let p0 = create_target_texture(
                    device,
                    &format!("{label_prefix}-ping-half"),
                    hw,
                    hh,
                    1,
                    format,
                    usage,
                );
                let p1 = create_target_texture(
                    device,
                    &format!("{label_prefix}-pong-half"),
                    hw,
                    hh,
                    1,
                    format,
                    usage,
                );
                let v0 = p0.create_view(&Default::default());
                let v1 = p1.create_view(&Default::default());
                (Some((p0, p1)), Some((v0, v1)))
            }
            None => (None, None),
        };
        Self {
            width,
            height,
            half_size,
            ping_full_tex,
            pong_full_tex,
            ping_full_view,
            pong_full_view,
            _half_texs: half_texs,
            half_views,
        }
    }

    pub(super) fn view_for<'a>(
        &'a self,
        id: TexId,
        orig_view: &'a wgpu::TextureView,
    ) -> Result<&'a wgpu::TextureView> {
        match id {
            TexId::Orig => Ok(orig_view),
            TexId::PingFull => Ok(&self.ping_full_view),
            TexId::PongFull => Ok(&self.pong_full_view),
            TexId::PingHalf => Ok(&self
                .half_views
                .as_ref()
                .context("half-resolution ping target missing")?
                .0),
            TexId::PongHalf => Ok(&self
                .half_views
                .as_ref()
                .context("half-resolution pong target missing")?
                .1),
        }
    }

    pub(super) fn dst_view(&self, id: TexId) -> Result<&wgpu::TextureView> {
        match id {
            TexId::PingFull => Ok(&self.ping_full_view),
            TexId::PongFull => Ok(&self.pong_full_view),
            TexId::PingHalf => Ok(&self
                .half_views
                .as_ref()
                .context("half-resolution ping view missing")?
                .0),
            TexId::PongHalf => Ok(&self
                .half_views
                .as_ref()
                .context("half-resolution pong view missing")?
                .1),
            TexId::Orig => bail!("internal error: orig texture cannot be a render destination"),
        }
    }

    pub(super) fn final_tex(&self, final_is_ping: bool) -> &wgpu::Texture {
        if final_is_ping {
            &self.ping_full_tex
        } else {
            &self.pong_full_tex
        }
    }

    pub(super) fn final_view(&self, final_is_ping: bool) -> &wgpu::TextureView {
        if final_is_ping {
            &self.ping_full_view
        } else {
            &self.pong_full_view
        }
    }
}

pub(super) fn resolve_effective_scales(
    specs: &[PostPassSpec],
    width: u32,
    height: u32,
    has_trailing_pass: bool,
) -> (Vec<u32>, Option<(u32, u32)>) {
    let effective_scales: Vec<u32> = specs
        .iter()
        .enumerate()
        .map(|(idx, s)| {
            let is_overall_last = idx + 1 == specs.len() && !has_trailing_pass;
            if is_overall_last || width < 4 || height < 4 || s.scale_div < 2 {
                1
            } else {
                2
            }
        })
        .collect();
    let half_size = effective_scales
        .contains(&2)
        .then_some(((width / 2).max(1), (height / 2).max(1)));
    (effective_scales, half_size)
}

pub(super) fn next_ping_pong_dst(
    is_half: bool,
    full_flip: &mut bool,
    half_flip: &mut bool,
) -> TexId {
    let (flip, ping, pong) = if is_half {
        (half_flip, TexId::PingHalf, TexId::PongHalf)
    } else {
        (full_flip, TexId::PingFull, TexId::PongFull)
    };
    let dst = if !*flip { ping } else { pong };
    *flip = !*flip;
    dst
}

pub(super) fn create_post_sampler(device: &wgpu::Device, label: &str) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    })
}

pub(super) fn create_post_uniform_ring(
    device: &wgpu::Device,
    prefix: &str,
) -> [wgpu::Buffer; RING_SIZE] {
    std::array::from_fn(|i| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{prefix}-{i}")),
            size: POST_UNIFORMS_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    })
}

pub(super) fn make_ring_bgs(
    mut build: impl FnMut(usize) -> Result<wgpu::BindGroup>,
) -> Result<[wgpu::BindGroup; RING_SIZE]> {
    let mut bgs = Vec::with_capacity(RING_SIZE);
    for i in 0..RING_SIZE {
        bgs.push(build(i)?);
    }
    bgs.try_into()
        .map_err(|_| anyhow::anyhow!("bind group ring size mismatch"))
}

#[allow(
    clippy::too_many_arguments,
    reason = "passes explicit wgpu pass targets and encoder state"
)]
pub(super) fn build_lut_pass<'a>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    vs_module: &wgpu::ShaderModule,
    sampler: &wgpu::Sampler,
    format: wgpu::TextureFormat,
    cache: Option<&wgpu::PipelineCache>,
    label_prefix: &str,
    lut_cfg: &LutPassConfig,
    dst: TexId,
    mut src_view_for: impl FnMut(usize) -> Result<&'a wgpu::TextureView>,
) -> Result<PostPass> {
    let size = lut_cfg.lut.size;
    let lut_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&format!("{label_prefix}-lut-3d")),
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
        label: Some(&format!("{label_prefix}-lut-uniform")),
        size: std::mem::size_of::<LutUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&lut_buf, 0, bytemuck::bytes_of(&lut_u));
    let lut_bgl = make_lut_bgl(device);
    let lut_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(&format!("{label_prefix}-lut-pl")),
        bind_group_layouts: &[Some(&lut_bgl)],
        immediate_size: 0,
    });
    let pipeline = make_fullscreen_pipeline(
        device,
        vs_module,
        POST_LUT_WGSL,
        &lut_pl,
        format,
        cache,
        &format!("{label_prefix}-lut-pipeline"),
    );
    let bgs = make_ring_bgs(|i| {
        Ok(make_pass_bg(
            device,
            &lut_bgl,
            &lut_buf,
            src_view_for(i)?,
            sampler,
            Some(&lut_view),
            &format!("{label_prefix}-lut-bg-{i}"),
        ))
    })?;
    Ok(PostPass { pipeline, dst, bgs })
}

#[allow(
    clippy::too_many_arguments,
    reason = "passes explicit wgpu pass targets and encoder state"
)]
pub(super) fn write_post_uniforms(
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    half_size: Option<(u32, u32)>,
    uniforms_full: &[wgpu::Buffer; RING_SIZE],
    uniforms_half: Option<&[wgpu::Buffer; RING_SIZE]>,
    slot_idx: usize,
    post_uniforms: &PostUniforms,
) {
    let mut full_u = *post_uniforms;
    full_u.resolution = [
        width as f32,
        height as f32,
        1.0 / width.max(1) as f32,
        1.0 / height.max(1) as f32,
    ];
    queue.write_buffer(&uniforms_full[slot_idx], 0, bytemuck::bytes_of(&full_u));
    if let (Some(u_half), Some((hw, hh))) = (uniforms_half, half_size) {
        let mut half_u = full_u;
        half_u.resolution = [hw as f32, hh as f32, 1.0 / hw as f32, 1.0 / hh as f32];
        queue.write_buffer(&u_half[slot_idx], 0, bytemuck::bytes_of(&half_u));
    }
}

pub(super) fn encode_post_passes(
    encoder: &mut wgpu::CommandEncoder,
    targets: &PostTargets,
    passes: &[PostPass],
    slot_idx: usize,
    pass_label: &str,
) -> Result<()> {
    for pass_state in passes {
        let dst_view = targets.dst_view(pass_state.dst)?;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(pass_label),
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
