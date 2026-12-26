use std::num::NonZeroU64;

use crate::scene::{CameraUniforms, InstanceData, MeshTriangle, ShadowUniforms, Triangle};

pub(crate) struct PipelineSet {
    pub(crate) sky: wgpu::RenderPipeline,
    pub(crate) surface: wgpu::RenderPipeline,
    pub(crate) instanced: wgpu::RenderPipeline,
}

pub(crate) struct PipelineSpec<'a> {
    pub(crate) pipeline_layout: &'a wgpu::PipelineLayout,
    pub(crate) instanced_pl: &'a wgpu::PipelineLayout,
    pub(crate) shader: &'a wgpu::ShaderModule,
    pub(crate) color_format: wgpu::TextureFormat,
    pub(crate) depth_format: wgpu::TextureFormat,
    pub(crate) sample_count: u32,
    pub(crate) tag: &'a str,
    pub(crate) cache: Option<&'a wgpu::PipelineCache>,
}

struct SinglePipelineArgs<'a> {
    label: String,
    layout: &'a wgpu::PipelineLayout,
    shader: &'a wgpu::ShaderModule,
    vs_entry: &'a str,
    fs_entry: &'a str,
    color_format: wgpu::TextureFormat,
    color_target_count: usize,
    depth_format: wgpu::TextureFormat,
    depth_write: bool,
    depth_compare: wgpu::CompareFunction,
    sample_count: u32,
    cache: Option<&'a wgpu::PipelineCache>,
}

fn build_pipeline(device: &wgpu::Device, args: SinglePipelineArgs<'_>) -> wgpu::RenderPipeline {
    let target = Some(wgpu::ColorTargetState {
        format: args.color_format,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    let targets = vec![target; args.color_target_count];
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&args.label),
        layout: Some(args.layout),
        vertex: wgpu::VertexState {
            module: args.shader,
            entry_point: Some(args.vs_entry),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: args.shader,
            entry_point: Some(args.fs_entry),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: args.depth_format,
            depth_write_enabled: Some(args.depth_write),
            depth_compare: Some(args.depth_compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: args.sample_count,
            ..Default::default()
        },
        multiview_mask: None,
        cache: args.cache,
    })
}

pub(crate) fn create_pipelines(device: &wgpu::Device, spec: &PipelineSpec<'_>) -> PipelineSet {
    let sky = build_pipeline(
        device,
        SinglePipelineArgs {
            label: format!("sky-pipeline-{}", spec.tag),
            layout: spec.pipeline_layout,
            shader: spec.shader,
            vs_entry: "vs_sky",
            fs_entry: "fs_sky",
            color_format: spec.color_format,
            color_target_count: 1,
            depth_format: spec.depth_format,
            depth_write: false,
            depth_compare: wgpu::CompareFunction::Always,
            sample_count: spec.sample_count,
            cache: spec.cache,
        },
    );
    let surface = build_pipeline(
        device,
        SinglePipelineArgs {
            label: format!("surface-pipeline-{}", spec.tag),
            layout: spec.pipeline_layout,
            shader: spec.shader,
            vs_entry: "vs_surface",
            fs_entry: "fs_surface",
            color_format: spec.color_format,
            color_target_count: 1,
            depth_format: spec.depth_format,
            depth_write: true,
            depth_compare: wgpu::CompareFunction::GreaterEqual,
            sample_count: spec.sample_count,
            cache: spec.cache,
        },
    );
    let instanced = build_pipeline(
        device,
        SinglePipelineArgs {
            label: format!("instanced-pipeline-{}", spec.tag),
            layout: spec.instanced_pl,
            shader: spec.shader,
            vs_entry: "vs_instanced",
            fs_entry: "fs_surface",
            color_format: spec.color_format,
            color_target_count: 1,
            depth_format: spec.depth_format,
            depth_write: true,
            depth_compare: wgpu::CompareFunction::GreaterEqual,
            sample_count: spec.sample_count,
            cache: spec.cache,
        },
    );
    PipelineSet {
        sky,
        surface,
        instanced,
    }
}

pub(crate) fn create_gbuf_pipelines(device: &wgpu::Device, spec: &PipelineSpec<'_>) -> PipelineSet {
    let sky = build_pipeline(
        device,
        SinglePipelineArgs {
            label: format!("sky-gbuf-pipeline-{}", spec.tag),
            layout: spec.pipeline_layout,
            shader: spec.shader,
            vs_entry: "vs_sky",
            fs_entry: "fs_sky_gbuf",
            color_format: spec.color_format,
            color_target_count: 3,
            depth_format: spec.depth_format,
            depth_write: false,
            depth_compare: wgpu::CompareFunction::Always,
            sample_count: 1,
            cache: spec.cache,
        },
    );
    let surface = build_pipeline(
        device,
        SinglePipelineArgs {
            label: format!("surface-gbuf-pipeline-{}", spec.tag),
            layout: spec.pipeline_layout,
            shader: spec.shader,
            vs_entry: "vs_surface",
            fs_entry: "fs_surface_gbuf",
            color_format: spec.color_format,
            color_target_count: 3,
            depth_format: spec.depth_format,
            depth_write: true,
            depth_compare: wgpu::CompareFunction::GreaterEqual,
            sample_count: 1,
            cache: spec.cache,
        },
    );
    let instanced = build_pipeline(
        device,
        SinglePipelineArgs {
            label: format!("instanced-gbuf-pipeline-{}", spec.tag),
            layout: spec.instanced_pl,
            shader: spec.shader,
            vs_entry: "vs_instanced",
            fs_entry: "fs_surface_gbuf",
            color_format: spec.color_format,
            color_target_count: 3,
            depth_format: spec.depth_format,
            depth_write: true,
            depth_compare: wgpu::CompareFunction::GreaterEqual,
            sample_count: 1,
            cache: spec.cache,
        },
    );
    PipelineSet {
        sky,
        surface,
        instanced,
    }
}

pub(crate) fn create_bind_group_layouts(
    device: &wgpu::Device,
) -> (wgpu::BindGroupLayout, wgpu::BindGroupLayout) {
    let scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<CameraUniforms>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<Triangle>() as u64),
                },
                count: None,
            },
        ],
    });

    let instanced_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("instanced-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<MeshTriangle>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<InstanceData>() as u64),
                },
                count: None,
            },
        ],
    });

    (scene_bgl, instanced_bgl)
}

pub(crate) fn create_target_texture(
    device: &wgpu::Device,
    label: &str,
    width: u32,
    height: u32,
    sample_count: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

pub(crate) fn make_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    tri_buf: &wgpu::Buffer,
    label: &str,
) -> wgpu::BindGroup {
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
                resource: tri_buf.as_entire_binding(),
            },
        ],
    })
}

pub(crate) fn make_instanced_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    mesh_tri_buf: &wgpu::Buffer,
    instance_buf: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bg-instanced"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: mesh_tri_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: instance_buf.as_entire_binding(),
            },
        ],
    })
}

pub(crate) fn create_gbuf_f16_pipelines(
    device: &wgpu::Device,
    spec: &PipelineSpec<'_>,
) -> PipelineSet {
    let f16_target = Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba16Float,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    let u8_target = Some(wgpu::ColorTargetState {
        format: wgpu::TextureFormat::Rgba8Unorm,
        blend: None,
        write_mask: wgpu::ColorWrites::ALL,
    });
    let targets = [f16_target, u8_target.clone(), u8_target];
    let build = |label: String,
                 layout: &wgpu::PipelineLayout,
                 vs_entry: &str,
                 fs_entry: &str,
                 depth_write: bool,
                 depth_compare: wgpu::CompareFunction| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: spec.shader,
                entry_point: Some(vs_entry),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: spec.shader,
                entry_point: Some(fs_entry),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: spec.depth_format,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(depth_compare),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                ..Default::default()
            },
            multiview_mask: None,
            cache: spec.cache,
        })
    };
    PipelineSet {
        sky: build(
            format!("sky-gbuf-f16-{}", spec.tag),
            spec.pipeline_layout,
            "vs_sky",
            "fs_sky_gbuf",
            false,
            wgpu::CompareFunction::Always,
        ),
        surface: build(
            format!("surface-gbuf-f16-{}", spec.tag),
            spec.pipeline_layout,
            "vs_surface",
            "fs_surface_gbuf_f16",
            true,
            wgpu::CompareFunction::GreaterEqual,
        ),
        instanced: build(
            format!("instanced-gbuf-f16-{}", spec.tag),
            spec.instanced_pl,
            "vs_instanced",
            "fs_surface_gbuf_f16",
            true,
            wgpu::CompareFunction::GreaterEqual,
        ),
    }
}

pub(crate) fn create_shadow_bgls(
    device: &wgpu::Device,
) -> (wgpu::BindGroupLayout, wgpu::BindGroupLayout) {
    let sample_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("shadow-sample-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(std::mem::size_of::<ShadowUniforms>() as u64),
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
        ],
    });
    let write_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("shadow-write-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(std::mem::size_of::<ShadowUniforms>() as u64),
            },
            count: None,
        }],
    });
    (sample_bgl, write_bgl)
}

pub(crate) fn create_shadow_pipelines(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    scene_bgl: &wgpu::BindGroupLayout,
    instanced_bgl: &wgpu::BindGroupLayout,
    shadow_write_bgl: &wgpu::BindGroupLayout,
    cache: Option<&wgpu::PipelineCache>,
) -> (wgpu::RenderPipeline, wgpu::RenderPipeline) {
    let surf_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow-surf-pl"),
        bind_group_layouts: &[Some(scene_bgl), None, Some(shadow_write_bgl)],
        immediate_size: 0,
    });
    let inst_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("shadow-inst-pl"),
        bind_group_layouts: &[Some(scene_bgl), Some(instanced_bgl), Some(shadow_write_bgl)],
        immediate_size: 0,
    });
    let make = |label: &str, layout: &wgpu::PipelineLayout, vs_entry: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(vs_entry),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState {
                count: 1,
                ..Default::default()
            },
            multiview_mask: None,
            cache,
        })
    };
    (
        make("shadow-surface-pipeline", &surf_pl, "vs_shadow_surface"),
        make("shadow-instanced-pipeline", &inst_pl, "vs_shadow_instanced"),
    )
}

pub(crate) fn make_shadow_sample_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    depth_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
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
                resource: wgpu::BindingResource::TextureView(depth_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

pub(crate) fn make_shadow_write_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: uniform.as_entire_binding(),
        }],
    })
}

pub(crate) fn create_edge_pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    color_format: wgpu::TextureFormat,
    cache: Option<&wgpu::PipelineCache>,
) -> (wgpu::BindGroupLayout, wgpu::RenderPipeline) {
    let entry = |binding: u32| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("edge-bgl"),
        entries: &[entry(0), entry(1), entry(2)],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("edge-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("edge-pipeline"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_edge"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_edge"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: color_format,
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
    });
    (bgl, pipeline)
}

pub(crate) fn make_edge_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    views: &[wgpu::TextureView; 3],
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("bg-edge"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&views[0]),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&views[1]),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&views[2]),
            },
        ],
    })
}
