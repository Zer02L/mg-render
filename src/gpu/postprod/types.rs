use anyhow::{Result, bail};
use bytemuck::{Pod, Zeroable};
use clap::ValueEnum;
use std::num::NonZeroU64;

use crate::gpu::readback::RING_SIZE;
use crate::gpu::shader_abi::POST_UNIFORMS_SIZE;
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
