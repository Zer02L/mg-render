use anyhow::Result;

use crate::assets::AssetRegistry;
use crate::scene::{CameraUniforms, MeshTriangle, RenderPass, SceneInstance, Triangle};
use crate::video::VideoPixelFormat;

use super::batch::{DrawBatch, InstanceBatcher, grow_storage_buffer};
use super::context::GpuContext;
use super::nv12::{Nv12Converter, supports_nv12};
use super::pipeline::{
    PipelineSet, PipelineSpec, create_bind_group_layouts, create_edge_pipeline,
    create_gbuf_pipelines, create_pipelines, create_target_texture, make_bind_group,
    make_edge_bind_group, make_instanced_bind_group,
};
use super::probe::{AdapterReport, EDGE_WGSL, PREVIEW_WGSL};
use super::readback::{FrameConsumer, FrameTag, RING_SIZE, ReadbackRing};

const INITIAL_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_MESH_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_INSTANCE_BYTES: u64 = 256 * 1024;

struct EdgeTargets {
    texs: [wgpu::Texture; 3],
    views: [wgpu::TextureView; 3],
    gbuf_pipelines: PipelineSet,
    uniforms: [wgpu::Buffer; RING_SIZE],
    scene_bgs: [wgpu::BindGroup; RING_SIZE],
    edge_pipeline: wgpu::RenderPipeline,
    edge_bg: wgpu::BindGroup,
    nv12_bgs: Option<[wgpu::BindGroup; 3]>,
    rendered_frame_id: Option<usize>,
    rendered_depth_range: [f32; 2],
}

impl EdgeTargets {
    #[allow(clippy::too_many_arguments)]
    fn new(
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
        let uniform_size = std::mem::size_of::<CameraUniforms>() as u64;
        let uniforms: [wgpu::Buffer; RING_SIZE] = std::array::from_fn(|i| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("gbuf-uniform-{i}")),
                size: uniform_size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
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

pub struct HeadlessRenderer {
    ctx: GpuContext,
    width: u32,
    height: u32,
    msaa_count: u32,
    pixel_format: VideoPixelFormat,
    use_mrt_gbuf: bool,

    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    instanced_pl: wgpu::PipelineLayout,

    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    msaa_color_view: Option<wgpu::TextureView>,
    msaa_depth_view: Option<wgpu::TextureView>,
    edge_targets: Option<EdgeTargets>,
    nv12: Option<Nv12Converter>,
    nv12_bg_color: Option<wgpu::BindGroup>,

    pipelines_1x: PipelineSet,
    pipelines_msaa: Option<PipelineSet>,
    bind_group_layout: wgpu::BindGroupLayout,
    instanced_bgl: wgpu::BindGroupLayout,
    uniform_main: [wgpu::Buffer; RING_SIZE],
    uniform_shadow: [wgpu::Buffer; RING_SIZE],
    tri_buffers: [wgpu::Buffer; RING_SIZE],
    tri_capacities: [u64; RING_SIZE],
    mesh_tri_buffer: wgpu::Buffer,
    mesh_tri_capacity: u64,
    uploaded_mesh_tris: usize,
    instance_buffers: [wgpu::Buffer; RING_SIZE],
    instance_capacities: [u64; RING_SIZE],
    geo_slot: usize,
    geo_upload_count: usize,

    current_tri_count: u32,
    batcher: InstanceBatcher,

    bg_main: [[wgpu::BindGroup; RING_SIZE]; RING_SIZE],
    bg_shadow: [[wgpu::BindGroup; RING_SIZE]; RING_SIZE],
    bg_instanced: [wgpu::BindGroup; RING_SIZE],

    readback: ReadbackRing,
}

struct RenderTargets {
    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    msaa_color_view: Option<wgpu::TextureView>,
    msaa_depth_view: Option<wgpu::TextureView>,
    pipelines_1x: PipelineSet,
    pipelines_msaa: Option<PipelineSet>,
}

struct RenderTargetConfig<'a> {
    pipeline_layout: &'a wgpu::PipelineLayout,
    instanced_pl: &'a wgpu::PipelineLayout,
    shader: &'a wgpu::ShaderModule,
    width: u32,
    height: u32,
    requested_msaa: u32,
    cache: Option<&'a wgpu::PipelineCache>,
}

fn create_render_targets(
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

fn create_uniform_ring(device: &wgpu::Device, prefix: &str) -> [wgpu::Buffer; RING_SIZE] {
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

fn create_storage_buffer(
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

fn draw_geometry<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    surf_pl: &'a wgpu::RenderPipeline,
    inst_pl: &'a wgpu::RenderPipeline,
    scene_bg: &'a wgpu::BindGroup,
    inst_bg: &'a wgpu::BindGroup,
    tri_count: u32,
    batches: &[DrawBatch],
) {
    if tri_count > 0 {
        pass.set_pipeline(surf_pl);
        pass.set_bind_group(0, scene_bg, &[]);
        pass.draw(0..3, 0..tri_count);
    }
    if !batches.is_empty() {
        pass.set_pipeline(inst_pl);
        pass.set_bind_group(0, scene_bg, &[]);
        pass.set_bind_group(1, inst_bg, &[]);
        for b in batches {
            let verts = b.mesh_tri_count * 3;
            pass.draw(
                0..verts,
                b.first_instance..(b.first_instance + b.instance_count),
            );
        }
    }
}

impl HeadlessRenderer {
    #[allow(dead_code)]
    pub fn new(width: u32, height: u32, force_software: bool, requested_msaa: u32) -> Result<Self> {
        Self::new_ext(width, height, force_software, requested_msaa, false)
    }

    pub fn new_ext(
        width: u32,
        height: u32,
        force_software: bool,
        requested_msaa: u32,
        prefer_nv12: bool,
    ) -> Result<Self> {
        let ctx = GpuContext::new(force_software)?;
        let shader = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("preview.wgsl"),
                source: wgpu::ShaderSource::Wgsl(PREVIEW_WGSL.into()),
            });

        let (bind_group_layout, instanced_bgl) = create_bind_group_layouts(&ctx.device);
        let pipeline_layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("scene-pl"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });
        let instanced_pl = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("instanced-pl"),
                bind_group_layouts: &[Some(&bind_group_layout), Some(&instanced_bgl)],
                immediate_size: 0,
            });

        let (msaa_count, targets) = create_render_targets(
            &ctx.device,
            &ctx.adapter,
            &RenderTargetConfig {
                pipeline_layout: &pipeline_layout,
                instanced_pl: &instanced_pl,
                shader: &shader,
                width,
                height,
                requested_msaa,
                cache: ctx.pipeline_cache.as_ref(),
            },
        );

        let uniform_main = create_uniform_ring(&ctx.device, "uniform-main");
        let uniform_shadow = create_uniform_ring(&ctx.device, "uniform-shadow");
        let max_ssbo = ctx.max_storage_binding_size;

        let tri_pairs: [(wgpu::Buffer, u64); RING_SIZE] = std::array::from_fn(|gs| {
            create_storage_buffer(
                &ctx.device,
                &format!("triangles-ssbo-{gs}"),
                INITIAL_TRI_BYTES,
                max_ssbo,
            )
        });
        let tri_capacities = std::array::from_fn(|gs| tri_pairs[gs].1);
        let tri_buffers = tri_pairs.map(|(buf, _)| buf);

        let (mesh_tri_buffer, mesh_tri_capacity) = create_storage_buffer(
            &ctx.device,
            "mesh-triangles-ssbo",
            INITIAL_MESH_TRI_BYTES,
            max_ssbo,
        );

        let inst_pairs: [(wgpu::Buffer, u64); RING_SIZE] = std::array::from_fn(|gs| {
            create_storage_buffer(
                &ctx.device,
                &format!("instances-ssbo-{gs}"),
                INITIAL_INSTANCE_BYTES,
                max_ssbo,
            )
        });
        let instance_capacities = std::array::from_fn(|gs| inst_pairs[gs].1);
        let instance_buffers = inst_pairs.map(|(buf, _)| buf);

        let bg_main = std::array::from_fn(|gs| {
            std::array::from_fn(|i| {
                make_bind_group(
                    &ctx.device,
                    &bind_group_layout,
                    &uniform_main[i],
                    &tri_buffers[gs],
                    &format!("bg-main-g{gs}-u{i}"),
                )
            })
        });
        let bg_shadow = std::array::from_fn(|gs| {
            std::array::from_fn(|i| {
                make_bind_group(
                    &ctx.device,
                    &bind_group_layout,
                    &uniform_shadow[i],
                    &tri_buffers[gs],
                    &format!("bg-shadow-g{gs}-u{i}"),
                )
            })
        });
        let bg_instanced = std::array::from_fn(|gs| {
            make_instanced_bind_group(
                &ctx.device,
                &instanced_bgl,
                &mesh_tri_buffer,
                &instance_buffers[gs],
            )
        });

        let (nv12, nv12_bg_color, pixel_format, readback) =
            if prefer_nv12 && supports_nv12(&ctx.adapter, width, height) {
                let conv = Nv12Converter::new_for_adapter(
                    &ctx.adapter,
                    &ctx.device,
                    width,
                    height,
                    ctx.pipeline_cache.as_ref(),
                );
                let bg = conv.make_bind_group(&ctx.device, &targets.color_view, "nv12-bg-color");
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
            msaa_count,
            pixel_format,
            use_mrt_gbuf: false,
            shader,
            pipeline_layout,
            instanced_pl,
            color_tex: targets.color_tex,
            color_view: targets.color_view,
            depth_view: targets.depth_view,
            msaa_color_view: targets.msaa_color_view,
            msaa_depth_view: targets.msaa_depth_view,
            edge_targets: None,
            nv12,
            nv12_bg_color,
            pipelines_1x: targets.pipelines_1x,
            pipelines_msaa: targets.pipelines_msaa,
            bind_group_layout,
            instanced_bgl,
            uniform_main,
            uniform_shadow,
            tri_buffers,
            tri_capacities,
            mesh_tri_buffer,
            mesh_tri_capacity,
            uploaded_mesh_tris: 0,
            instance_buffers,
            instance_capacities,
            geo_slot: 0,
            geo_upload_count: 0,
            current_tri_count: 0,
            batcher: InstanceBatcher::default(),
            bg_main,
            bg_shadow,
            bg_instanced,
            readback,
        })
    }

    pub fn adapter_info(&self) -> &AdapterReport {
        &self.ctx.adapter_info
    }

    pub fn is_zero_copy_readback(&self) -> bool {
        self.readback.is_zero_copy()
    }

    pub fn msaa_samples(&self) -> u32 {
        self.msaa_count
    }

    pub fn pixel_format(&self) -> VideoPixelFormat {
        self.pixel_format
    }

    /// Enable the 1-pass MRT G-buffer cache when rendering `edge` or >=2 of (`depth`,`matte`,`normal`).
    pub fn configure_passes(&mut self, passes: &[RenderPass]) {
        let gbuf_count = passes
            .iter()
            .filter(|p| {
                matches!(
                    p,
                    RenderPass::Depth | RenderPass::Matte | RenderPass::Normal | RenderPass::Edge
                )
            })
            .count();
        self.use_mrt_gbuf = passes.contains(&RenderPass::Edge) || gbuf_count >= 2;
    }

    fn sync_retained_meshes(&mut self, registry: &AssetRegistry) -> Result<()> {
        let inner = registry.read();
        let total = inner.all_triangles.len();
        if total <= self.uploaded_mesh_tris {
            return Ok(());
        }
        let elem_bytes = std::mem::size_of::<MeshTriangle>() as u64;
        let needed_bytes = (total as u64) * elem_bytes;
        if let Some((buf, new_cap)) = grow_storage_buffer(
            &self.ctx.device,
            "mesh-triangles-ssbo",
            self.mesh_tri_capacity,
            INITIAL_MESH_TRI_BYTES,
            needed_bytes,
            self.ctx.max_storage_binding_size,
        )? {
            self.mesh_tri_buffer = buf;
            self.mesh_tri_capacity = new_cap;
            self.bg_instanced = std::array::from_fn(|gs| {
                make_instanced_bind_group(
                    &self.ctx.device,
                    &self.instanced_bgl,
                    &self.mesh_tri_buffer,
                    &self.instance_buffers[gs],
                )
            });
            self.ctx.queue.write_buffer(
                &self.mesh_tri_buffer,
                0,
                bytemuck::cast_slice(&inner.all_triangles),
            );
        } else {
            let byte_offset = (self.uploaded_mesh_tris as u64) * elem_bytes;
            let new_slice = &inner.all_triangles[self.uploaded_mesh_tris..total];
            self.ctx.queue.write_buffer(
                &self.mesh_tri_buffer,
                byte_offset,
                bytemuck::cast_slice(new_slice),
            );
        }
        self.uploaded_mesh_tris = total;
        Ok(())
    }

    /// Upload retained meshes (append-only), immediate triangles, and batched instances once per frame.
    /// Advances `geo_slot` strictly once per call so all subsequent `submit_pass` calls share the same
    /// geometry buffers without SHADER_READ -> COPY_DST pipeline barriers between frames.
    pub fn upload_frame(
        &mut self,
        registry: &AssetRegistry,
        triangles: &[Triangle],
        instances: &[SceneInstance],
    ) -> Result<()> {
        self.sync_retained_meshes(registry)?;

        let gs = self.geo_upload_count % RING_SIZE;
        self.geo_slot = gs;
        self.geo_upload_count = self.geo_upload_count.wrapping_add(1);

        if !triangles.is_empty() {
            let bytes = bytemuck::cast_slice(triangles);
            if let Some((buf, new_cap)) = grow_storage_buffer(
                &self.ctx.device,
                &format!("triangles-ssbo-{gs}"),
                self.tri_capacities[gs],
                INITIAL_TRI_BYTES,
                bytes.len() as u64,
                self.ctx.max_storage_binding_size,
            )? {
                self.tri_buffers[gs] = buf;
                self.tri_capacities[gs] = new_cap;
                self.bg_main[gs] = std::array::from_fn(|i| {
                    make_bind_group(
                        &self.ctx.device,
                        &self.bind_group_layout,
                        &self.uniform_main[i],
                        &self.tri_buffers[gs],
                        &format!("bg-main-g{gs}-u{i}"),
                    )
                });
                self.bg_shadow[gs] = std::array::from_fn(|i| {
                    make_bind_group(
                        &self.ctx.device,
                        &self.bind_group_layout,
                        &self.uniform_shadow[i],
                        &self.tri_buffers[gs],
                        &format!("bg-shadow-g{gs}-u{i}"),
                    )
                });
                if let Some(ref mut edge) = self.edge_targets {
                    edge.scene_bgs[gs] = make_bind_group(
                        &self.ctx.device,
                        &self.bind_group_layout,
                        &edge.uniforms[gs],
                        &self.tri_buffers[gs],
                        &format!("gbuf-scene-bg-g{gs}"),
                    );
                }
            }
            self.ctx.queue.write_buffer(&self.tri_buffers[gs], 0, bytes);
        }
        self.current_tri_count = triangles.len() as u32;

        self.batcher.pack(instances);
        let sorted = self.batcher.sorted_instances();
        if !sorted.is_empty() {
            let needed_bytes = std::mem::size_of_val(sorted) as u64;
            if let Some((buf, new_cap)) = grow_storage_buffer(
                &self.ctx.device,
                &format!("instances-ssbo-{gs}"),
                self.instance_capacities[gs],
                INITIAL_INSTANCE_BYTES,
                needed_bytes,
                self.ctx.max_storage_binding_size,
            )? {
                self.instance_buffers[gs] = buf;
                self.instance_capacities[gs] = new_cap;
                self.bg_instanced[gs] = make_instanced_bind_group(
                    &self.ctx.device,
                    &self.instanced_bgl,
                    &self.mesh_tri_buffer,
                    &self.instance_buffers[gs],
                );
            }
            self.ctx.queue.write_buffer(
                &self.instance_buffers[gs],
                0,
                bytemuck::cast_slice(sorted),
            );
        }
        Ok(())
    }

    /// Submit one render pass into the triple-buffered readback ring using already-uploaded geometry.
    pub fn submit_pass(
        &mut self,
        tag: FrameTag,
        uniforms: &CameraUniforms,
        consumer: &mut impl FrameConsumer,
    ) -> Result<()> {
        let slot_idx = self.readback.acquire_slot();
        self.readback
            .collect_slot(&self.ctx.device, slot_idx, consumer)?;
        let gs = self.geo_slot;

        let pass_id = uniforms.settings[0];
        let use_mrt_path = (pass_id == 5 || (self.use_mrt_gbuf && (2..=4).contains(&pass_id)))
            && (uniforms.settings[3] & 3) == 0;
        if use_mrt_path {
            let mut created_edge = false;
            let edge = self.edge_targets.get_or_insert_with(|| {
                created_edge = true;
                EdgeTargets::new(
                    &self.ctx.device,
                    self.width,
                    self.height,
                    &self.pipeline_layout,
                    &self.instanced_pl,
                    &self.shader,
                    &self.bind_group_layout,
                    &self.tri_buffers,
                    self.nv12.as_ref(),
                    self.ctx.pipeline_cache.as_ref(),
                )
            });
            if created_edge {
                self.ctx.save_pipeline_cache();
            }

            let depth_range = [uniforms.extra[2], uniforms.extra[3]];
            let need_gbuf = edge.rendered_frame_id != Some(self.geo_upload_count)
                || edge.rendered_depth_range != depth_range;

            let mut encoder =
                self.ctx
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("mrt-gbuf-encoder"),
                    });

            if need_gbuf {
                let mut sub_u = *uniforms;
                sub_u.settings[0] = 2;
                sub_u.settings[1] = 0;
                sub_u.settings[3] = 0;
                sub_u.light[3] = 0.0;
                self.ctx
                    .queue
                    .write_buffer(&edge.uniforms[gs], 0, bytemuck::bytes_of(&sub_u));

                let batches = self.batcher.batches();
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("mrt-gbuf-pass"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: &edge.views[0],
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &edge.views[1],
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &edge.views[2],
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        }),
                    ],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &self.depth_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(0.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(&edge.gbuf_pipelines.sky);
                pass.set_bind_group(0, &edge.scene_bgs[gs], &[]);
                pass.draw(0..3, 0..1);
                draw_geometry(
                    &mut pass,
                    &edge.gbuf_pipelines.surface,
                    &edge.gbuf_pipelines.instanced,
                    &edge.scene_bgs[gs],
                    &self.bg_instanced[gs],
                    self.current_tri_count,
                    batches,
                );
                edge.rendered_frame_id = Some(self.geo_upload_count);
                edge.rendered_depth_range = depth_range;
            }

            if pass_id == 5 {
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("edge-compose-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &self.color_view,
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
                    pass.set_pipeline(&edge.edge_pipeline);
                    pass.set_bind_group(0, &edge.edge_bg, &[]);
                    pass.draw(0..3, 0..1);
                }
                if let (Some(nv12), Some(bg)) = (&self.nv12, &self.nv12_bg_color) {
                    nv12.encode_and_copy(
                        &mut encoder,
                        bg,
                        self.readback.staging_buffer(slot_idx),
                        self.readback.padded_bpr(),
                    );
                } else {
                    encoder.copy_texture_to_buffer(
                        wgpu::TexelCopyTextureInfo {
                            texture: &self.color_tex,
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
            } else {
                let gbuf_idx = match pass_id {
                    2 => 0,
                    4 => 1,
                    _ => 2,
                };
                if let (Some(nv12), Some(bgs)) = (&self.nv12, &edge.nv12_bgs) {
                    nv12.encode_and_copy(
                        &mut encoder,
                        &bgs[gbuf_idx],
                        self.readback.staging_buffer(slot_idx),
                        self.readback.padded_bpr(),
                    );
                } else {
                    encoder.copy_texture_to_buffer(
                        wgpu::TexelCopyTextureInfo {
                            texture: &edge.texs[gbuf_idx],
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
            }
            let sub_idx = self.ctx.queue.submit([encoder.finish()]);
            self.readback.schedule_map(slot_idx, tag, sub_idx);
            return Ok(());
        }

        self.ctx.queue.write_buffer(
            &self.uniform_main[slot_idx],
            0,
            bytemuck::bytes_of(uniforms),
        );

        let batches = self.batcher.batches();
        let has_geo = self.current_tri_count > 0 || !batches.is_empty();
        let draw_shadows = uniforms.light[3] > 0.0 && has_geo;
        if draw_shadows {
            let mut shadow_u = *uniforms;
            shadow_u.settings[1] = 1;
            self.ctx.queue.write_buffer(
                &self.uniform_shadow[slot_idx],
                0,
                bytemuck::bytes_of(&shadow_u),
            );
        }

        // Apply 4x MSAA only to visual passes (guide, clean, wire); keep depth/matte/normal/edge crisp 1x.
        let msaa_bundle = if self.msaa_count == 4 && uniforms.settings[0] <= 1 {
            match (
                self.msaa_color_view.as_ref(),
                self.msaa_depth_view.as_ref(),
                self.pipelines_msaa.as_ref(),
            ) {
                (Some(cv), Some(dv), Some(pls)) => Some((cv, dv, pls)),
                _ => None,
            }
        } else {
            None
        };
        let use_msaa = msaa_bundle.is_some();

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame-encoder"),
            });

        {
            let (color_view, resolve_target, depth_view, pls) = match msaa_bundle {
                Some((cv, dv, pls)) => (cv, Some(&self.color_view), dv, pls),
                None => (&self.color_view, None, &self.depth_view, &self.pipelines_1x),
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
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(&pls.sky);
            pass.set_bind_group(0, &self.bg_main[gs][slot_idx], &[]);
            pass.draw(0..3, 0..1);

            if draw_shadows {
                draw_geometry(
                    &mut pass,
                    &pls.surface,
                    &pls.instanced,
                    &self.bg_shadow[gs][slot_idx],
                    &self.bg_instanced[gs],
                    self.current_tri_count,
                    batches,
                );
            }
            draw_geometry(
                &mut pass,
                &pls.surface,
                &pls.instanced,
                &self.bg_main[gs][slot_idx],
                &self.bg_instanced[gs],
                self.current_tri_count,
                batches,
            );
        }

        if let (Some(nv12), Some(bg)) = (&self.nv12, &self.nv12_bg_color) {
            nv12.encode_and_copy(
                &mut encoder,
                bg,
                self.readback.staging_buffer(slot_idx),
                self.readback.padded_bpr(),
            );
        } else {
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.color_tex,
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

    /// Drain all pending readback slots in strict FIFO submission order.
    pub fn flush(&mut self, consumer: &mut impl FrameConsumer) -> Result<()> {
        self.readback.flush(&self.ctx.device, consumer)
    }
}
