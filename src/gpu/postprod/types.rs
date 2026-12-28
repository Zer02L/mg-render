use anyhow::{Context, Result, bail};
use bytemuck::{Pod, Zeroable};
use clap::ValueEnum;
use std::num::NonZeroU64;

use crate::gpu::pipeline::create_target_texture;
use crate::gpu::readback::RING_SIZE;
use crate::gpu::shader_abi::{POST_UNIFORMS_SIZE, PostUniforms};
use crate::postprod::{CubeLut, LutSpace};

pub const MAX_POSTPROD_PASSES: usize = 8;

pub(super) const POST_LUT_WGSL: &str = include_str!("../../shader/post_lut.wgsl");
pub(super) const POST_MASK_COMPOSITE_WGSL: &str =
    include_str!("../../shader/post_mask_composite.wgsl");
pub(super) const POST_WIPE_WGSL: &str = include_str!("../../shader/post_wipe.wgsl");

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum MaskMode {
    #[default]
    Auto,
    Composite,
    Shader,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub enum WipeMode {
    Static(f32),
    Sweep,
}

impl WipeMode {
    pub fn parse(s: &str) -> Result<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("sweep") {
            return Ok(Self::Sweep);
        }
        let x: f32 = trimmed.parse().map_err(|_| {
            anyhow::anyhow!(
                "invalid --wipe value {trimmed:?}; expected \"sweep\" or a float in 0..=1"
            )
        })?;
        if !x.is_finite() || !(0.0..=1.0).contains(&x) {
            bail!("--wipe split position must be in 0.0..=1.0 (got {x})");
        }
        Ok(Self::Static(x))
    }

    pub fn split_x(self, clip_frame_idx: usize, total_frames: usize) -> f32 {
        match self {
            Self::Static(x) => x,
            Self::Sweep => {
                if total_frames <= 1 {
                    0.5
                } else {
                    let u = clip_frame_idx as f32 / (total_frames - 1) as f32;
                    0.5 - 0.4 * (std::f32::consts::TAU * u).cos()
                }
            }
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Static(x) => format!("{x:.3}"),
            Self::Sweep => "sweep".to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LutPassConfig {
    pub lut: CubeLut,
    pub mix: f32,
    pub space: LutSpace,
}

#[derive(Copy, Clone, Debug)]
pub struct MaskCompositeConfig {
    pub feather_px: f32,
    pub show_mask: bool,
}

#[derive(Clone, Debug, Default)]
pub struct PostprodExtras {
    pub lut: Option<LutPassConfig>,
    pub mask_composite: Option<MaskCompositeConfig>,
    pub wipe: Option<WipeMode>,
}

impl PostprodExtras {
    pub fn pass_count(&self) -> usize {
        usize::from(self.lut.is_some())
            + usize::from(self.mask_composite.is_some())
            + usize::from(self.wipe.is_some())
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(super) struct LutUniforms {
    pub(super) domain_min_size: [f32; 4],
    pub(super) domain_max_mix: [f32; 4],
    pub(super) flags: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(super) struct MaskUniforms {
    pub(super) resolution: [f32; 4],
    pub(super) params: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(super) struct WipeUniforms {
    pub(super) resolution: [f32; 4],
    pub(super) params: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<LutUniforms>() == 48);
const _: () = assert!(std::mem::size_of::<MaskUniforms>() == 32);
const _: () = assert!(std::mem::size_of::<WipeUniforms>() == 32);

/// Specification for one fullscreen fragment pass inside `PostprodRenderer` or inline `render`.
#[derive(Clone, Debug)]
pub struct PostPassSpec {
    pub wgsl: String,
    pub uses_orig_tex: bool,
    pub uses_depth_tex: bool,
    pub uses_normal_tex: bool,
    pub uses_matte_tex: bool,
    pub scale_div: u32,
}

impl PostPassSpec {
    pub fn uses_gbuffer(&self) -> bool {
        self.uses_depth_tex || self.uses_normal_tex || self.uses_matte_tex
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum TexId {
    Orig,
    PingFull,
    PongFull,
    PingHalf,
    PongHalf,
}

pub(super) struct PostPass {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) dst: TexId,
    pub(super) bgs: [wgpu::BindGroup; RING_SIZE],
}

pub(super) fn make_lut_bgl(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("postprod-lut-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<LutUniforms>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3,
                    multisampled: false,
                },
                count: None,
            },
        ],
    })
}

pub(super) fn make_aux_orig_bgl(
    device: &wgpu::Device,
    uniform_bytes: u64,
    label: &str,
) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(uniform_bytes),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    })
}

pub(super) fn make_fullscreen_pipeline(
    device: &wgpu::Device,
    vs_module: &wgpu::ShaderModule,
    wgsl: &str,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    cache: Option<&wgpu::PipelineCache>,
    label: &str,
) -> wgpu::RenderPipeline {
    let fs_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(&format!("{label}-fs")),
        source: wgpu::ShaderSource::Wgsl(wgsl.into()),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: vs_module,
            entry_point: Some("vs_post"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &fs_module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            ..Default::default()
        },
        multiview_mask: None,
        cache,
    })
}

pub(super) fn make_flex_bgl(
    device: &wgpu::Device,
    include_orig: bool,
    include_depth: bool,
    include_normal: bool,
    include_matte: bool,
    label: &str,
) -> wgpu::BindGroupLayout {
    let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let mut entries = vec![
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(POST_UNIFORMS_SIZE as u64),
            },
            count: None,
        },
        tex_entry(1),
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ];
    if include_orig {
        entries.push(tex_entry(3));
    }
    if include_depth {
        entries.push(tex_entry(4));
    }
    if include_normal {
        entries.push(tex_entry(5));
    }
    if include_matte {
        entries.push(tex_entry(6));
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn make_flex_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    src_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    orig_view: Option<&wgpu::TextureView>,
    depth_view: Option<&wgpu::TextureView>,
    normal_view: Option<&wgpu::TextureView>,
    matte_view: Option<&wgpu::TextureView>,
    label: &str,
) -> wgpu::BindGroup {
    let mut entries = vec![
        wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
            binding: 1,
            resource: wgpu::BindingResource::TextureView(src_view),
        },
        wgpu::BindGroupEntry {
            binding: 2,
            resource: wgpu::BindingResource::Sampler(sampler),
        },
    ];
    if let Some(v) = orig_view {
        entries.push(wgpu::BindGroupEntry {
            binding: 3,
            resource: wgpu::BindingResource::TextureView(v),
        });
    }
    if let Some(v) = depth_view {
        entries.push(wgpu::BindGroupEntry {
            binding: 4,
            resource: wgpu::BindingResource::TextureView(v),
        });
    }
    if let Some(v) = normal_view {
        entries.push(wgpu::BindGroupEntry {
            binding: 5,
            resource: wgpu::BindingResource::TextureView(v),
        });
    }
    if let Some(v) = matte_view {
        entries.push(wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::TextureView(v),
        });
    }
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &entries,
    })
}

pub(super) fn make_post_bgl(device: &wgpu::Device, include_orig: bool) -> wgpu::BindGroupLayout {
    let mut entries = vec![
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(POST_UNIFORMS_SIZE as u64),
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ];
    if include_orig {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(if include_orig {
            "postprod-bgl-4"
        } else {
            "postprod-bgl-3"
        }),
        entries: &entries,
    })
}

pub(super) fn make_pass_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    src_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    orig_view: Option<&wgpu::TextureView>,
    label: &str,
) -> wgpu::BindGroup {
    if let Some(ov) = orig_view {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(ov),
                },
            ],
        })
    } else {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }
}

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

#[allow(clippy::too_many_arguments)]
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

#[allow(clippy::too_many_arguments)]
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
