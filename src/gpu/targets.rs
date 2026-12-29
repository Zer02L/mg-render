//! GPU render-target bundles (main MSAA, MRT edge/G-buffer, shadow map, and ring buffers).

use crate::scene::{CameraUniforms, GPU_SHADOW_MAP_RES};

use super::nv12::Nv12Converter;
use super::pipeline::{
    PipelineSet, PipelineSpec, create_edge_pipeline, create_gbuf_f16_pipelines,
    create_gbuf_pipelines, create_pipelines, create_shadow_pipelines, create_target_texture,
    make_bind_group, make_edge_bind_group, make_shadow_sample_bg, make_shadow_write_bg,
};
use super::probe::EDGE_WGSL;
use super::readback::RING_SIZE;

pub(super) struct EdgeTargets {
    pub(super) texs: [wgpu::Texture; 3],
    pub(super) views: [wgpu::TextureView; 3],
    pub(super) gbuf_pipelines: PipelineSet,
    pub(super) uniforms: [wgpu::Buffer; RING_SIZE],
    pub(super) scene_bgs: [wgpu::BindGroup; RING_SIZE],
    pub(super) edge_pipeline: wgpu::RenderPipeline,
    pub(super) edge_bg: wgpu::BindGroup,
    pub(super) nv12_bgs: Option<[wgpu::BindGroup; 3]>,
    pub(super) rendered_frame_id: Option<usize>,
    pub(super) rendered_depth_range: [f32; 2],
}

impl EdgeTargets {
    #[allow(
        clippy::too_many_arguments,
        reason = "allocates/encodes explicit wgpu texture targets"
    )]
    pub(super) fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        pipeline_layout: &wgpu::PipelineLayout,
        instanced_pl: &wgpu::PipelineLayout,
        preview_shader: &wgpu::ShaderModule,
        scene_bgl: &wgpu::BindGroupLayout,
        tri_buffers: &[wgpu::Buffer; RING_SIZE],
        nv12: Option<&Nv12Converter>,
        cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let depth_format = wgpu::TextureFormat::Depth32Float;
        let usages = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        let texs = [
            create_target_texture(device, "edge-depth", width, height, 1, format, usages),
            create_target_texture(device, "edge-normal", width, height, 1, format, usages),
            create_target_texture(device, "edge-matte", width, height, 1, format, usages),
        ];
        let views: [wgpu::TextureView; 3] =
            std::array::from_fn(|i| texs[i].create_view(&Default::default()));
        let gbuf_pipelines = create_gbuf_pipelines(
            device,
            &PipelineSpec {
                pipeline_layout,
                instanced_pl,
                shader: preview_shader,
                color_format: format,
                depth_format,
                sample_count: 1,
                tag: "mrt",
                cache,
            },
        );
        let uniforms = create_uniform_ring(device, "gbuf-uniform");
        let scene_bgs = std::array::from_fn(|gs| {
            make_bind_group(
                device,
                scene_bgl,
                &uniforms[gs],
                &tri_buffers[gs],
                &format!("gbuf-scene-bg-g{gs}"),
            )
        });
        let edge_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("edge.wgsl"),
            source: wgpu::ShaderSource::Wgsl(EDGE_WGSL.into()),
        });
        let (edge_bgl, edge_pipeline) = create_edge_pipeline(device, &edge_shader, format, cache);
        let edge_bg = make_edge_bind_group(device, &edge_bgl, &views);
        let nv12_bgs = nv12.map(|conv| {
            std::array::from_fn(|i| {
                conv.make_bind_group(device, &views[i], &format!("nv12-bg-gbuf-{i}"))
            })
        });
        Self {
            texs,
            views,
            gbuf_pipelines,
            uniforms,
            scene_bgs,
            edge_pipeline,
            edge_bg,
            nv12_bgs,
            rendered_frame_id: None,
            rendered_depth_range: [0.0, 0.0],
        }
    }
}

pub(super) struct ShadowMapTargets {
    _tex: wgpu::Texture,
    pub(super) depth_view: wgpu::TextureView,
    pub(super) surf_pipeline: wgpu::RenderPipeline,
    pub(super) inst_pipeline: wgpu::RenderPipeline,
    pub(super) sample_bgs: [wgpu::BindGroup; RING_SIZE],
    pub(super) write_bgs: [wgpu::BindGroup; RING_SIZE],
}

impl ShadowMapTargets {
    #[allow(
        clippy::too_many_arguments,
        reason = "allocates/encodes explicit wgpu texture targets"
    )]
    pub(super) fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        scene_bgl: &wgpu::BindGroupLayout,
        instanced_bgl: &wgpu::BindGroupLayout,
        shadow_sample_bgl: &wgpu::BindGroupLayout,
        shadow_write_bgl: &wgpu::BindGroupLayout,
        shadow_uniforms: &[wgpu::Buffer; RING_SIZE],
        sampler: &wgpu::Sampler,
        cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let tex = create_target_texture(
            device,
            "shadow-map-depth",
            GPU_SHADOW_MAP_RES,
            GPU_SHADOW_MAP_RES,
            1,
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let depth_view = tex.create_view(&Default::default());
        let (surf_pipeline, inst_pipeline) = create_shadow_pipelines(
            device,
            shader,
            scene_bgl,
            instanced_bgl,
            shadow_write_bgl,
            cache,
        );
        let sample_bgs = std::array::from_fn(|i| {
            make_shadow_sample_bg(
                device,
                shadow_sample_bgl,
                &shadow_uniforms[i],
                &depth_view,
                sampler,
                &format!("shadow-sample-bg-{i}"),
            )
        });
        let write_bgs = std::array::from_fn(|i| {
            make_shadow_write_bg(
                device,
                shadow_write_bgl,
                &shadow_uniforms[i],
                &format!("shadow-write-bg-{i}"),
            )
        });
        Self {
            _tex: tex,
            depth_view,
            surf_pipeline,
            inst_pipeline,
            sample_bgs,
            write_bgs,
        }
    }
}

pub(super) struct GbufF16Targets {
    _texs: [wgpu::Texture; 3],
    pub(super) views: [wgpu::TextureView; 3],
    pub(super) pipelines: PipelineSet,
    pub(super) uniforms: [wgpu::Buffer; RING_SIZE],
    pub(super) scene_bgs: [wgpu::BindGroup; RING_SIZE],
}

impl GbufF16Targets {
    #[allow(
        clippy::too_many_arguments,
        reason = "allocates/encodes explicit wgpu texture targets"
    )]
    pub(super) fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        pipeline_layout: &wgpu::PipelineLayout,
        instanced_pl: &wgpu::PipelineLayout,
        preview_shader: &wgpu::ShaderModule,
        scene_bgl: &wgpu::BindGroupLayout,
        tri_buffers: &[wgpu::Buffer; RING_SIZE],
        cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let texs = [
            create_target_texture(
                device,
                "post-gbuf-depth-f16",
                width,
                height,
                1,
                wgpu::TextureFormat::Rgba16Float,
                usage,
            ),
            create_target_texture(
                device,
                "post-gbuf-normal",
                width,
                height,
                1,
                wgpu::TextureFormat::Rgba8Unorm,
                usage,
            ),
            create_target_texture(
                device,
                "post-gbuf-matte",
                width,
                height,
                1,
                wgpu::TextureFormat::Rgba8Unorm,
                usage,
            ),
        ];
        let views: [wgpu::TextureView; 3] =
            std::array::from_fn(|i| texs[i].create_view(&Default::default()));
        let pipelines = create_gbuf_f16_pipelines(
            device,
            &PipelineSpec {
                pipeline_layout,
                instanced_pl,
                shader: preview_shader,
                color_format: wgpu::TextureFormat::Rgba8Unorm,
                depth_format: wgpu::TextureFormat::Depth32Float,
                sample_count: 1,
                tag: "post",
                cache,
            },
        );
        let uniforms = create_uniform_ring(device, "post-gbuf-u");
        let scene_bgs = std::array::from_fn(|gs| {
            make_bind_group(
                device,
                scene_bgl,
                &uniforms[gs],
                &tri_buffers[gs],
                &format!("post-gbuf-scene-bg-g{gs}"),
            )
        });
        Self {
            _texs: texs,
            views,
            pipelines,
            uniforms,
            scene_bgs,
        }
    }
}

pub(super) struct RenderTargets {
    pub(super) color_tex: wgpu::Texture,
    pub(super) color_view: wgpu::TextureView,
    pub(super) depth_view: wgpu::TextureView,
    pub(super) msaa_color_view: Option<wgpu::TextureView>,
    pub(super) msaa_depth_view: Option<wgpu::TextureView>,
    pub(super) pipelines_1x: PipelineSet,
    pub(super) pipelines_msaa: Option<PipelineSet>,
}

pub(super) struct RenderTargetConfig<'a> {
    pub(super) pipeline_layout: &'a wgpu::PipelineLayout,
    pub(super) instanced_pl: &'a wgpu::PipelineLayout,
    pub(super) shader: &'a wgpu::ShaderModule,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) requested_msaa: u32,
    pub(super) cache: Option<&'a wgpu::PipelineCache>,
}

pub(super) fn create_render_targets(
    device: &wgpu::Device,
    adapter: &wgpu::Adapter,
    cfg: &RenderTargetConfig<'_>,
) -> (u32, RenderTargets) {
    let color_format = wgpu::TextureFormat::Rgba8Unorm;
    let depth_format = wgpu::TextureFormat::Depth32Float;
    let color_feats = adapter.get_texture_format_features(color_format).flags;
    let depth_feats = adapter.get_texture_format_features(depth_format).flags;
    let supports_msaa4 = color_feats.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4)
        && color_feats.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
        && depth_feats.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);
    let msaa_count = if cfg.requested_msaa >= 4 && supports_msaa4 {
        4
    } else {
        1
    };

    let pipelines_1x = create_pipelines(
        device,
        &PipelineSpec {
            pipeline_layout: cfg.pipeline_layout,
            instanced_pl: cfg.instanced_pl,
            shader: cfg.shader,
            color_format,
            depth_format,
            sample_count: 1,
            tag: "1x",
            cache: cfg.cache,
        },
    );

    let (pipelines_msaa, msaa_color_view, msaa_depth_view) = if msaa_count == 4 {
        let set = create_pipelines(
            device,
            &PipelineSpec {
                pipeline_layout: cfg.pipeline_layout,
                instanced_pl: cfg.instanced_pl,
                shader: cfg.shader,
                color_format,
                depth_format,
                sample_count: 4,
                tag: "4x",
                cache: cfg.cache,
            },
        );
        let mc = create_target_texture(
            device,
            "msaa-color-target",
            cfg.width,
            cfg.height,
            4,
            color_format,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let md = create_target_texture(
            device,
            "msaa-depth-target",
            cfg.width,
            cfg.height,
            4,
            depth_format,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        (
            Some(set),
            Some(mc.create_view(&wgpu::TextureViewDescriptor::default())),
            Some(md.create_view(&wgpu::TextureViewDescriptor::default())),
        )
    } else {
        (None, None, None)
    };

    let color_tex = create_target_texture(
        device,
        "color-target",
        cfg.width,
        cfg.height,
        1,
        color_format,
        wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
    );
    let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_tex = create_target_texture(
        device,
        "depth-target",
        cfg.width,
        cfg.height,
        1,
        depth_format,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
    );
    let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

    (
        msaa_count,
        RenderTargets {
            color_tex,
            color_view,
            depth_view,
            msaa_color_view,
            msaa_depth_view,
            pipelines_1x,
            pipelines_msaa,
        },
    )
}

pub(super) fn create_uniform_ring(
    device: &wgpu::Device,
    prefix: &str,
) -> [wgpu::Buffer; RING_SIZE] {
    let uniform_size = std::mem::size_of::<CameraUniforms>() as u64;
    std::array::from_fn(|i| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("{prefix}-{i}")),
            size: uniform_size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    })
}

pub(super) fn create_storage_buffer(
    device: &wgpu::Device,
    label: &str,
    initial_bytes: u64,
    max_binding_size: u64,
) -> (wgpu::Buffer, u64) {
    let cap = initial_bytes.min(max_binding_size);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: cap,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    (buf, cap)
}
