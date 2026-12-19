use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::num::NonZeroU64;

use crate::assets::AssetRegistry;
use crate::scene::{CameraUniforms, InstanceData, MeshTriangle, SceneInstance, Triangle};

pub const PREVIEW_WGSL: &str = include_str!("shader/preview.wgsl");
pub const RING_SIZE: usize = 3;
const INITIAL_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_MESH_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_INSTANCE_BYTES: u64 = 256 * 1024;

#[derive(Copy, Clone, Debug)]
pub struct DrawBatch {
    pub mesh_tri_count: u32,
    pub first_instance: u32,
    pub instance_count: u32,
}

#[derive(Clone, Debug)]
pub struct UploadedFrame {
    pub tri_count: u32,
    pub batches: Vec<DrawBatch>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AdapterReport {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub is_fallback: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct GpuProbe {
    pub available: bool,
    pub selected: Option<AdapterReport>,
    pub adapters: Vec<AdapterReport>,
    pub error: Option<String>,
    pub hint: Option<String>,
}

/// Validate the built-in WGSL shader on CPU via `naga` (no GPU required).
pub fn validate_builtin_wgsl() -> Result<()> {
    let module = naga::front::wgsl::parse_str(PREVIEW_WGSL).map_err(|e| {
        anyhow!(
            "preview.wgsl parse error: {}",
            e.emit_to_string(PREVIEW_WGSL)
        )
    })?;
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    );
    validator.validate(&module).map_err(|e| {
        anyhow!(
            "preview.wgsl validation error: {}",
            e.emit_to_string(PREVIEW_WGSL)
        )
    })?;
    Ok(())
}

pub const fn align_to(value: u32, alignment: u32) -> u32 {
    let rem = value % alignment;
    if rem == 0 {
        value
    } else {
        value + (alignment - rem)
    }
}

pub const fn padded_bytes_per_row(width: u32) -> u32 {
    align_to(width * 4, wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

fn create_instance() -> wgpu::Instance {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::PRIMARY;
    wgpu::Instance::new(desc)
}

fn adapter_report(adapter: &wgpu::Adapter, is_fallback: bool) -> AdapterReport {
    let info = adapter.get_info();
    AdapterReport {
        name: info.name,
        backend: format!("{:?}", info.backend),
        device_type: format!("{:?}", info.device_type),
        driver: info.driver,
        driver_info: info.driver_info,
        is_fallback,
    }
}

#[cfg(target_os = "linux")]
fn find_nix_vulkan_loader_lib() -> Option<String> {
    let entries = std::fs::read_dir("/nix/store").ok()?;
    let mut candidates: Vec<(String, std::path::PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.contains("-vulkan-loader-") || name_str.ends_with("-dev") {
            continue;
        }
        let lib_dir = entry.path().join("lib");
        if lib_dir.join("libvulkan.so.1").is_file() {
            let sort_key = name_str
                .split_once("-vulkan-loader-")
                .map(|(_, rest)| rest.to_string())
                .unwrap_or_else(|| name_str.to_string());
            candidates.push((sort_key, lib_dir));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, p)| p.display().to_string())
}

#[cfg(target_os = "linux")]
pub fn vulkan_missing_hint() -> String {
    let has_system_loader = std::path::Path::new("/lib/libvulkan.so.1").exists()
        || std::path::Path::new("/usr/lib/libvulkan.so.1").exists();
    if !has_system_loader && let Some(vk_lib) = find_nix_vulkan_loader_lib() {
        return format!(
            "No Vulkan adapter found. On NixOS, run with `export LD_LIBRARY_PATH=\"{vk_lib}:/run/opengl-driver/lib:$LD_LIBRARY_PATH\"`, \
             or pass `--cpu-raster` (built-in pure-Rust fallback)."
        );
    }
    if std::path::Path::new("/etc/NIXOS").exists() || std::path::Path::new("/nix/store").is_dir() {
        "No Vulkan adapter found. Ensure libvulkan.so.1 and mesa/GPU ICDs are visible \
         (on NixOS: `nix-shell -p vulkan-loader mesa` or add vulkan-loader/lib and /run/opengl-driver/lib to LD_LIBRARY_PATH), \
         or pass `--cpu-raster` (built-in pure-Rust fallback)."
            .to_string()
    } else {
        "No Vulkan adapter found. Ensure libvulkan.so.1 and mesa-vulkan-drivers (lavapipe) or GPU ICDs are installed, \
         or pass `--cpu-raster` (built-in pure-Rust fallback)."
            .to_string()
    }
}

#[cfg(not(target_os = "linux"))]
pub fn vulkan_missing_hint() -> String {
    "No supported GPU adapter found for this platform. Pass `--cpu-raster` to use the built-in pure-Rust fallback."
        .to_string()
}

pub fn probe_gpu() -> GpuProbe {
    let instance = create_instance();
    let enumerated = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::PRIMARY));
    let adapters: Vec<AdapterReport> = enumerated
        .iter()
        .map(|a| {
            let is_cpu = matches!(a.get_info().device_type, wgpu::DeviceType::Cpu);
            adapter_report(a, is_cpu)
        })
        .collect();

    if adapters.is_empty() {
        return GpuProbe {
            available: false,
            selected: None,
            adapters,
            error: Some("no suitable wgpu adapter found".to_string()),
            hint: Some(vulkan_missing_hint()),
        };
    }

    let selected = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
        apply_limit_buckets: false,
    }))
    .ok()
    .map(|a| {
        let is_cpu = matches!(a.get_info().device_type, wgpu::DeviceType::Cpu);
        adapter_report(&a, is_cpu)
    })
    .or_else(|| adapters.first().cloned());

    GpuProbe {
        available: selected.is_some(),
        selected,
        adapters,
        error: None,
        hint: None,
    }
}

#[derive(Copy, Clone, Debug)]
pub struct FrameTag {
    pub frame_idx: usize,
    pub pass_idx: usize,
    pub shot_num: usize,
    pub lens_mm: f32,
}

type PendingReadback = (
    FrameTag,
    Option<wgpu::SubmissionIndex>,
    crossbeam_channel::Receiver<std::result::Result<(), wgpu::BufferAsyncError>>,
);

struct ReadbackSlot {
    staging: wgpu::Buffer,
    pending: Option<PendingReadback>,
}

pub struct HeadlessRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    width: u32,
    height: u32,
    unpadded_bpr: u32,
    padded_bpr: u32,
    msaa_count: u32,
    max_storage_binding_size: u64,
    adapter_info: AdapterReport,

    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    msaa_color_view: Option<wgpu::TextureView>,
    msaa_depth_view: Option<wgpu::TextureView>,

    sky_pipeline: wgpu::RenderPipeline,
    surface_pipeline: wgpu::RenderPipeline,
    instanced_pipeline: wgpu::RenderPipeline,
    sky_pipeline_msaa: Option<wgpu::RenderPipeline>,
    surface_pipeline_msaa: Option<wgpu::RenderPipeline>,
    instanced_pipeline_msaa: Option<wgpu::RenderPipeline>,
    bind_group_layout: wgpu::BindGroupLayout,
    instanced_bgl: wgpu::BindGroupLayout,
    uniform_main: [wgpu::Buffer; RING_SIZE],
    uniform_shadow: [wgpu::Buffer; RING_SIZE],
    tri_buffer: wgpu::Buffer,
    tri_capacity: u64,
    mesh_tri_buffer: wgpu::Buffer,
    mesh_tri_capacity: u64,
    uploaded_mesh_tris: usize,
    instance_buffer: wgpu::Buffer,
    instance_capacity: u64,
    sorted_instances: Vec<InstanceData>,
    order_indices: Vec<usize>,
    bg_main: [wgpu::BindGroup; RING_SIZE],
    bg_shadow: [wgpu::BindGroup; RING_SIZE],
    bg_instanced: wgpu::BindGroup,

    slots: [ReadbackSlot; RING_SIZE],
    next_slot: usize,
}

#[allow(clippy::too_many_arguments)]
fn create_pipelines(
    device: &wgpu::Device,
    pipeline_layout: &wgpu::PipelineLayout,
    instanced_pl: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    color_format: wgpu::TextureFormat,
    depth_format: wgpu::TextureFormat,
    sample_count: u32,
    tag: &str,
) -> (
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
    wgpu::RenderPipeline,
) {
    let multisample = wgpu::MultisampleState {
        count: sample_count,
        ..Default::default()
    };
    let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&format!("sky-pipeline-{tag}")),
        layout: Some(pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_sky"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_sky"),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample,
        multiview_mask: None,
        cache: None,
    });

    let surface_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&format!("surface-pipeline-{tag}")),
        layout: Some(pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_surface"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_surface"),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample,
        multiview_mask: None,
        cache: None,
    });

    let instanced_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(&format!("instanced-pipeline-{tag}")),
        layout: Some(instanced_pl),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_instanced"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_surface"),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample,
        multiview_mask: None,
        cache: None,
    });

    (sky_pipeline, surface_pipeline, instanced_pipeline)
}

impl HeadlessRenderer {
    pub fn new(width: u32, height: u32, force_software: bool, requested_msaa: u32) -> Result<Self> {
        let instance = create_instance();
        let (adapter, is_fallback) = if force_software {
            let a = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: true,
                compatible_surface: None,
                apply_limit_buckets: false,
            }))
            .map_err(|e| anyhow!("no software/fallback Vulkan adapter available: {e}"))?;
            (a, true)
        } else {
            match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
                apply_limit_buckets: false,
            })) {
                Ok(a) => {
                    let is_cpu = matches!(a.get_info().device_type, wgpu::DeviceType::Cpu);
                    (a, is_cpu)
                }
                Err(primary_err) => {
                    eprintln!(
                        "warning: no hardware GPU adapter found ({primary_err}); trying software fallback adapter"
                    );
                    let a = pollster::block_on(instance.request_adapter(
                        &wgpu::RequestAdapterOptions {
                            power_preference: wgpu::PowerPreference::LowPower,
                            force_fallback_adapter: true,
                            compatible_surface: None,
                            apply_limit_buckets: false,
                        },
                    ))
                    .map_err(|e| {
                        anyhow!(
                            "failed to find any GPU or fallback adapter ({e}). {}",
                            vulkan_missing_hint()
                        )
                    })?;
                    (a, true)
                }
            }
        };

        let adapter_info = adapter_report(&adapter, is_fallback);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("mg-render-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
            default_queue: wgpu::QueueDescriptor::default(),
        }))
        .context("failed to request logical wgpu device")?;

        let max_storage_binding_size = device.limits().max_storage_buffer_binding_size;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview.wgsl"),
            source: wgpu::ShaderSource::Wgsl(PREVIEW_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<CameraUniforms>() as u64
                        ),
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
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<MeshTriangle>() as u64
                        ),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(
                            std::mem::size_of::<InstanceData>() as u64
                        ),
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let instanced_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("instanced-pl"),
            bind_group_layouts: &[Some(&bind_group_layout), Some(&instanced_bgl)],
            immediate_size: 0,
        });

        let color_format = wgpu::TextureFormat::Rgba8Unorm;
        let depth_format = wgpu::TextureFormat::Depth32Float;

        let color_feats = adapter.get_texture_format_features(color_format).flags;
        let depth_feats = adapter.get_texture_format_features(depth_format).flags;
        let supports_msaa4 = color_feats.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4)
            && color_feats.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
            && depth_feats.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);
        let msaa_count = if requested_msaa >= 4 && supports_msaa4 {
            4
        } else {
            1
        };

        let (sky_pipeline, surface_pipeline, instanced_pipeline) = create_pipelines(
            &device,
            &pipeline_layout,
            &instanced_pl,
            &shader,
            color_format,
            depth_format,
            1,
            "1x",
        );

        let (
            sky_pipeline_msaa,
            surface_pipeline_msaa,
            instanced_pipeline_msaa,
            msaa_color_view,
            msaa_depth_view,
        ) = if msaa_count == 4 {
            let (sm, sfm, im) = create_pipelines(
                &device,
                &pipeline_layout,
                &instanced_pl,
                &shader,
                color_format,
                depth_format,
                4,
                "4x",
            );
            let mc = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("msaa-color-target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 4,
                dimension: wgpu::TextureDimension::D2,
                format: color_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let md = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("msaa-depth-target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 4,
                dimension: wgpu::TextureDimension::D2,
                format: depth_format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            (
                Some(sm),
                Some(sfm),
                Some(im),
                Some(mc.create_view(&wgpu::TextureViewDescriptor::default())),
                Some(md.create_view(&wgpu::TextureViewDescriptor::default())),
            )
        } else {
            (None, None, None, None, None)
        };

        let color_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("color-target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: color_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("depth-target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: depth_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let uniform_size = std::mem::size_of::<CameraUniforms>() as u64;
        let uniform_main = std::array::from_fn(|i| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("uniform-main-{i}")),
                size: uniform_size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let uniform_shadow = std::array::from_fn(|i| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("uniform-shadow-{i}")),
                size: uniform_size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });

        let tri_capacity = INITIAL_TRI_BYTES.min(max_storage_binding_size);
        let tri_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("triangles-ssbo"),
            size: tri_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mesh_tri_capacity = INITIAL_MESH_TRI_BYTES.min(max_storage_binding_size);
        let mesh_tri_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("mesh-triangles-ssbo"),
            size: mesh_tri_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let instance_capacity = INITIAL_INSTANCE_BYTES.min(max_storage_binding_size);
        let instance_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances-ssbo"),
            size: instance_capacity,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bg_main = std::array::from_fn(|i| {
            make_bind_group(
                &device,
                &bind_group_layout,
                &uniform_main[i],
                &tri_buffer,
                &format!("bg-main-{i}"),
            )
        });
        let bg_shadow = std::array::from_fn(|i| {
            make_bind_group(
                &device,
                &bind_group_layout,
                &uniform_shadow[i],
                &tri_buffer,
                &format!("bg-shadow-{i}"),
            )
        });
        let bg_instanced =
            make_instanced_bind_group(&device, &instanced_bgl, &mesh_tri_buffer, &instance_buffer);

        let unpadded_bpr = width * 4;
        let padded_bpr = padded_bytes_per_row(width);
        let staging_size = (padded_bpr as u64) * (height as u64);

        let slots = std::array::from_fn(|i| ReadbackSlot {
            staging: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("readback-staging-{i}")),
                size: staging_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            pending: None,
        });

        Ok(Self {
            device,
            queue,
            width,
            height,
            unpadded_bpr,
            padded_bpr,
            msaa_count,
            max_storage_binding_size,
            adapter_info,
            color_tex,
            color_view,
            depth_view,
            msaa_color_view,
            msaa_depth_view,
            sky_pipeline,
            surface_pipeline,
            instanced_pipeline,
            sky_pipeline_msaa,
            surface_pipeline_msaa,
            instanced_pipeline_msaa,
            bind_group_layout,
            instanced_bgl,
            uniform_main,
            uniform_shadow,
            tri_buffer,
            tri_capacity,
            mesh_tri_buffer,
            mesh_tri_capacity,
            uploaded_mesh_tris: 0,
            instance_buffer,
            instance_capacity,
            sorted_instances: Vec::new(),
            order_indices: Vec::new(),
            bg_main,
            bg_shadow,
            bg_instanced,
            slots,
            next_slot: 0,
        })
    }

    pub fn adapter_info(&self) -> &AdapterReport {
        &self.adapter_info
    }

    pub fn is_zero_copy_readback(&self) -> bool {
        self.unpadded_bpr == self.padded_bpr
    }

    pub fn msaa_samples(&self) -> u32 {
        self.msaa_count
    }

    fn ensure_tri_capacity(&mut self, needed_bytes: u64) -> Result<()> {
        if needed_bytes <= self.tri_capacity {
            return Ok(());
        }
        if needed_bytes > self.max_storage_binding_size {
            bail!(
                "immediate triangle buffer ({needed_bytes} B) exceeds GPU max_storage_buffer_binding_size ({} B)",
                self.max_storage_binding_size
            );
        }
        let new_cap = needed_bytes
            .next_power_of_two()
            .max(INITIAL_TRI_BYTES)
            .min(self.max_storage_binding_size);
        self.tri_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("triangles-ssbo"),
            size: new_cap,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.tri_capacity = new_cap;
        self.bg_main = std::array::from_fn(|i| {
            make_bind_group(
                &self.device,
                &self.bind_group_layout,
                &self.uniform_main[i],
                &self.tri_buffer,
                &format!("bg-main-{i}"),
            )
        });
        self.bg_shadow = std::array::from_fn(|i| {
            make_bind_group(
                &self.device,
                &self.bind_group_layout,
                &self.uniform_shadow[i],
                &self.tri_buffer,
                &format!("bg-shadow-{i}"),
            )
        });
        Ok(())
    }

    fn sync_retained_meshes(&mut self, registry: &AssetRegistry) -> Result<()> {
        let inner = registry.read();
        let total = inner.all_triangles.len();
        if total <= self.uploaded_mesh_tris {
            return Ok(());
        }
        let elem_bytes = std::mem::size_of::<MeshTriangle>() as u64;
        let needed_bytes = (total as u64) * elem_bytes;
        if needed_bytes > self.max_storage_binding_size {
            bail!(
                "retained mesh buffer ({needed_bytes} B) exceeds GPU max_storage_buffer_binding_size ({} B)",
                self.max_storage_binding_size
            );
        }
        if needed_bytes > self.mesh_tri_capacity {
            let new_cap = needed_bytes
                .next_power_of_two()
                .max(INITIAL_MESH_TRI_BYTES)
                .min(self.max_storage_binding_size);
            self.mesh_tri_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("mesh-triangles-ssbo"),
                size: new_cap,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.mesh_tri_capacity = new_cap;
            self.bg_instanced = make_instanced_bind_group(
                &self.device,
                &self.instanced_bgl,
                &self.mesh_tri_buffer,
                &self.instance_buffer,
            );
            let all_bytes = bytemuck::cast_slice(&inner.all_triangles);
            self.queue.write_buffer(&self.mesh_tri_buffer, 0, all_bytes);
        } else {
            let byte_offset = (self.uploaded_mesh_tris as u64) * elem_bytes;
            let new_slice = &inner.all_triangles[self.uploaded_mesh_tris..total];
            self.queue.write_buffer(
                &self.mesh_tri_buffer,
                byte_offset,
                bytemuck::cast_slice(new_slice),
            );
        }
        self.uploaded_mesh_tris = total;
        Ok(())
    }

    fn ensure_instance_capacity(&mut self, needed_bytes: u64) -> Result<()> {
        if needed_bytes <= self.instance_capacity {
            return Ok(());
        }
        if needed_bytes > self.max_storage_binding_size {
            bail!(
                "instance buffer ({needed_bytes} B) exceeds GPU max_storage_buffer_binding_size ({} B)",
                self.max_storage_binding_size
            );
        }
        let new_cap = needed_bytes
            .next_power_of_two()
            .max(INITIAL_INSTANCE_BYTES)
            .min(self.max_storage_binding_size);
        self.instance_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("instances-ssbo"),
            size: new_cap,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.instance_capacity = new_cap;
        self.bg_instanced = make_instanced_bind_group(
            &self.device,
            &self.instanced_bgl,
            &self.mesh_tri_buffer,
            &self.instance_buffer,
        );
        Ok(())
    }

    /// Upload retained meshes (append-only), immediate triangles, and batched instances once per frame.
    /// Subsequent `submit_pass` calls share these buffers across all requested passes.
    pub fn upload_frame(
        &mut self,
        registry: &AssetRegistry,
        triangles: &[Triangle],
        instances: &[SceneInstance],
    ) -> Result<UploadedFrame> {
        self.sync_retained_meshes(registry)?;

        if !triangles.is_empty() {
            let bytes = bytemuck::cast_slice(triangles);
            self.ensure_tri_capacity(bytes.len() as u64)?;
            self.queue.write_buffer(&self.tri_buffer, 0, bytes);
        }

        let mut batches = Vec::new();
        if !instances.is_empty() {
            self.order_indices.clear();
            self.order_indices.extend(0..instances.len());
            self.order_indices
                .sort_by_key(|&idx| instances[idx].mesh_id.0);

            self.sorted_instances.clear();
            self.sorted_instances.reserve(instances.len());
            let mut cur_mesh = instances[self.order_indices[0]].mesh_id;
            let mut cur_tris = instances[self.order_indices[0]].tri_count;
            let mut cur_start = 0u32;

            for &idx in &self.order_indices {
                let inst = &instances[idx];
                if inst.mesh_id != cur_mesh {
                    let cur_pos = self.sorted_instances.len() as u32;
                    batches.push(DrawBatch {
                        mesh_tri_count: cur_tris,
                        first_instance: cur_start,
                        instance_count: cur_pos - cur_start,
                    });
                    cur_mesh = inst.mesh_id;
                    cur_tris = inst.tri_count;
                    cur_start = cur_pos;
                }
                self.sorted_instances.push(inst.data);
            }
            let end_pos = self.sorted_instances.len() as u32;
            batches.push(DrawBatch {
                mesh_tri_count: cur_tris,
                first_instance: cur_start,
                instance_count: end_pos - cur_start,
            });

            let needed_bytes =
                (self.sorted_instances.len() * std::mem::size_of::<InstanceData>()) as u64;
            self.ensure_instance_capacity(needed_bytes)?;
            let bytes = bytemuck::cast_slice(&self.sorted_instances);
            self.queue.write_buffer(&self.instance_buffer, 0, bytes);
        }

        Ok(UploadedFrame {
            tri_count: triangles.len() as u32,
            batches,
        })
    }

    /// Submit one render pass into the triple-buffered readback ring using already-uploaded geometry.
    /// If the reused slot holds an older in-flight frame, it is waited on, copied into `get_buf()`,
    /// and delivered to `on_frame(tag, rgba_buf)` before submitting the new pass.
    pub fn submit_pass<G, F>(
        &mut self,
        tag: FrameTag,
        uniforms: &CameraUniforms,
        uploaded: &UploadedFrame,
        mut get_buf: G,
        mut on_frame: F,
    ) -> Result<()>
    where
        G: FnMut(FrameTag) -> Vec<u8>,
        F: FnMut(FrameTag, Vec<u8>) -> Result<()>,
    {
        let slot_idx = self.next_slot % RING_SIZE;
        self.next_slot += 1;

        self.collect_slot(slot_idx, &mut get_buf, &mut on_frame)?;

        self.queue.write_buffer(
            &self.uniform_main[slot_idx],
            0,
            bytemuck::bytes_of(uniforms),
        );

        let has_geo = uploaded.tri_count > 0 || !uploaded.batches.is_empty();
        let draw_shadows = uniforms.light[3] > 0.0 && has_geo;
        if draw_shadows {
            let mut shadow_u = *uniforms;
            shadow_u.settings[1] = 1;
            self.queue.write_buffer(
                &self.uniform_shadow[slot_idx],
                0,
                bytemuck::bytes_of(&shadow_u),
            );
        }

        // Apply 4x MSAA only to visual passes (guide, clean, wire); keep depth/matte/normal crisp 1x.
        let use_msaa = self.msaa_count == 4
            && uniforms.settings[0] <= 1
            && self.msaa_color_view.is_some()
            && self.msaa_depth_view.is_some();

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame-encoder"),
            });

        {
            let (color_view, resolve_target, depth_view, sky_pl, surf_pl, inst_pl) = if use_msaa {
                (
                    self.msaa_color_view.as_ref().expect("msaa color"),
                    Some(&self.color_view),
                    self.msaa_depth_view.as_ref().expect("msaa depth"),
                    self.sky_pipeline_msaa.as_ref().expect("msaa sky pipeline"),
                    self.surface_pipeline_msaa
                        .as_ref()
                        .expect("msaa surface pipeline"),
                    self.instanced_pipeline_msaa
                        .as_ref()
                        .expect("msaa instanced pipeline"),
                )
            } else {
                (
                    &self.color_view,
                    None,
                    &self.depth_view,
                    &self.sky_pipeline,
                    &self.surface_pipeline,
                    &self.instanced_pipeline,
                )
            };

            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    resolve_target,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: if use_msaa {
                            wgpu::StoreOp::Discard
                        } else {
                            wgpu::StoreOp::Store
                        },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(sky_pl);
            pass.set_bind_group(0, &self.bg_main[slot_idx], &[]);
            pass.draw(0..3, 0..1);

            if draw_shadows {
                if uploaded.tri_count > 0 {
                    pass.set_pipeline(surf_pl);
                    pass.set_bind_group(0, &self.bg_shadow[slot_idx], &[]);
                    pass.draw(0..3, 0..uploaded.tri_count);
                }
                if !uploaded.batches.is_empty() {
                    pass.set_pipeline(inst_pl);
                    pass.set_bind_group(0, &self.bg_shadow[slot_idx], &[]);
                    pass.set_bind_group(1, &self.bg_instanced, &[]);
                    for b in &uploaded.batches {
                        let verts = b.mesh_tri_count * 3;
                        pass.draw(
                            0..verts,
                            b.first_instance..(b.first_instance + b.instance_count),
                        );
                    }
                }
            }

            if uploaded.tri_count > 0 {
                pass.set_pipeline(surf_pl);
                pass.set_bind_group(0, &self.bg_main[slot_idx], &[]);
                pass.draw(0..3, 0..uploaded.tri_count);
            }
            if !uploaded.batches.is_empty() {
                pass.set_pipeline(inst_pl);
                pass.set_bind_group(0, &self.bg_main[slot_idx], &[]);
                pass.set_bind_group(1, &self.bg_instanced, &[]);
                for b in &uploaded.batches {
                    let verts = b.mesh_tri_count * 3;
                    pass.draw(
                        0..verts,
                        b.first_instance..(b.first_instance + b.instance_count),
                    );
                }
            }
        }

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.slots[slot_idx].staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_bpr),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );

        let sub_idx = self.queue.submit([encoder.finish()]);
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.slots[slot_idx]
            .staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        self.slots[slot_idx].pending = Some((tag, sub_idx, rx));
        Ok(())
    }

    /// Drain all pending readback slots in strict FIFO submission order.
    pub fn flush<G, F>(&mut self, mut get_buf: G, mut on_frame: F) -> Result<()>
    where
        G: FnMut(FrameTag) -> Vec<u8>,
        F: FnMut(FrameTag, Vec<u8>) -> Result<()>,
    {
        for offset in 0..RING_SIZE {
            let slot_idx = (self.next_slot + offset) % RING_SIZE;
            self.collect_slot(slot_idx, &mut get_buf, &mut on_frame)?;
        }
        Ok(())
    }

    fn collect_slot<G, F>(
        &mut self,
        slot_idx: usize,
        get_buf: &mut G,
        on_frame: &mut F,
    ) -> Result<()>
    where
        G: FnMut(FrameTag) -> Vec<u8>,
        F: FnMut(FrameTag, Vec<u8>) -> Result<()>,
    {
        let Some((tag, sub_idx, rx)) = self.slots[slot_idx].pending.take() else {
            return Ok(());
        };
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: sub_idx,
                timeout: None,
            })
            .context("wgpu device poll failed during readback")?;
        rx.recv()
            .context("readback channel closed unexpectedly")?
            .map_err(|e| anyhow!("staging buffer map_async failed: {e}"))?;

        let frame_bytes = (self.unpadded_bpr as usize) * (self.height as usize);
        let mut out = get_buf(tag);
        out.resize(frame_bytes, 0);

        {
            let mapped = self.slots[slot_idx]
                .staging
                .slice(..)
                .get_mapped_range()
                .context("staging buffer get_mapped_range failed")?;
            if self.unpadded_bpr == self.padded_bpr {
                out.copy_from_slice(&mapped[..frame_bytes]);
            } else {
                let src_stride = self.padded_bpr as usize;
                let dst_stride = self.unpadded_bpr as usize;
                for y in 0..self.height as usize {
                    let s0 = y * src_stride;
                    let d0 = y * dst_stride;
                    out[d0..d0 + dst_stride].copy_from_slice(&mapped[s0..s0 + dst_stride]);
                }
            }
        }
        self.slots[slot_idx].staging.unmap();
        on_frame(tag, out)
    }
}

fn make_bind_group(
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

fn make_instanced_bind_group(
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
