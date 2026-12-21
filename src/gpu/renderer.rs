use anyhow::Result;

use crate::assets::AssetRegistry;
use crate::scene::{CameraUniforms, MeshTriangle, SceneInstance, Triangle};

use super::batch::{DrawBatch, InstanceBatcher, grow_storage_buffer};
use super::context::GpuContext;
use super::pipeline::{
    PipelineSet, PipelineSpec, create_bind_group_layouts, create_edge_pipeline, create_pipelines,
    create_target_texture, make_bind_group, make_edge_bind_group, make_instanced_bind_group,
};
use super::probe::{AdapterReport, EDGE_WGSL, PREVIEW_WGSL};
use super::readback::{FrameConsumer, FrameTag, RING_SIZE, ReadbackRing};

const INITIAL_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_MESH_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_INSTANCE_BYTES: u64 = 256 * 1024;

struct EdgeTargets {
    _texs: [wgpu::Texture; 3],
    views: [wgpu::TextureView; 3],
    uniforms: [wgpu::Buffer; 3],
    scene_bgs: [[wgpu::BindGroup; 3]; RING_SIZE],
    pipeline: wgpu::RenderPipeline,
    bg: wgpu::BindGroup,
}

impl EdgeTargets {
    fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        scene_bgl: &wgpu::BindGroupLayout,
        tri_buffers: &[wgpu::Buffer; RING_SIZE],
    ) -> Self {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texs = [
            create_target_texture(
                device,
                "edge-depth",
                width,
                height,
                1,
                format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            ),
            create_target_texture(
                device,
                "edge-normal",
                width,
                height,
                1,
                format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            ),
            create_target_texture(
                device,
                "edge-matte",
                width,
                height,
                1,
                format,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            ),
        ];
        let views = std::array::from_fn(|i| texs[i].create_view(&Default::default()));
        let uniform_size = std::mem::size_of::<CameraUniforms>() as u64;
        let uniforms: [wgpu::Buffer; 3] = std::array::from_fn(|i| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("edge-uniform-{i}")),
                size: uniform_size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let scene_bgs = std::array::from_fn(|gs| {
            std::array::from_fn(|i| {
                make_bind_group(
                    device,
                    scene_bgl,
                    &uniforms[i],
                    &tri_buffers[gs],
                    &format!("edge-scene-bg-g{gs}-p{i}"),
                )
            })
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("edge.wgsl"),
            source: wgpu::ShaderSource::Wgsl(EDGE_WGSL.into()),
        });
        let (edge_bgl, pipeline) = create_edge_pipeline(device, &shader, format);
        let bg = make_edge_bind_group(device, &edge_bgl, &views);
        Self {
            _texs: texs,
            views,
            uniforms,
            scene_bgs,
            pipeline,
            bg,
        }
    }
}

pub struct HeadlessRenderer {
    ctx: GpuContext,
    width: u32,
    height: u32,
    msaa_count: u32,

    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    msaa_color_view: Option<wgpu::TextureView>,
    msaa_depth_view: Option<wgpu::TextureView>,
    edge_targets: Option<EdgeTargets>,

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
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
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
    pub fn new(width: u32, height: u32, force_software: bool, requested_msaa: u32) -> Result<Self> {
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

        let readback = ReadbackRing::new(&ctx.device, width, height);

        Ok(Self {
            ctx,
            width,
            height,
            msaa_count,
            color_tex: targets.color_tex,
            color_view: targets.color_view,
            depth_view: targets.depth_view,
            msaa_color_view: targets.msaa_color_view,
            msaa_depth_view: targets.msaa_depth_view,
            edge_targets: None,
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
                    edge.scene_bgs[gs] = std::array::from_fn(|i| {
                        make_bind_group(
                            &self.ctx.device,
                            &self.bind_group_layout,
                            &edge.uniforms[i],
                            &self.tri_buffers[gs],
                            &format!("edge-scene-bg-g{gs}-p{i}"),
                        )
                    });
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

        if uniforms.settings[0] == 5 {
            let edge = self.edge_targets.get_or_insert_with(|| {
                EdgeTargets::new(
                    &self.ctx.device,
                    self.width,
                    self.height,
                    &self.bind_group_layout,
                    &self.tri_buffers,
                )
            });
            for (k, pass_id) in [2u32, 4u32, 3u32].into_iter().enumerate() {
                let mut sub_u = *uniforms;
                sub_u.settings[0] = pass_id;
                sub_u.settings[1] = 0;
                sub_u.settings[3] = 0;
                sub_u.light[3] = 0.0;
                self.ctx
                    .queue
                    .write_buffer(&edge.uniforms[k], 0, bytemuck::bytes_of(&sub_u));
            }
            let batches = self.batcher.batches();
            let mut encoder =
                self.ctx
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("edge-frame-encoder"),
                    });
            for k in 0..3 {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("edge-sub-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &edge.views[k],
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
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
                pass.set_pipeline(&self.pipelines_1x.sky);
                pass.set_bind_group(0, &edge.scene_bgs[gs][k], &[]);
                pass.draw(0..3, 0..1);
                draw_geometry(
                    &mut pass,
                    &self.pipelines_1x.surface,
                    &self.pipelines_1x.instanced,
                    &edge.scene_bgs[gs][k],
                    &self.bg_instanced[gs],
                    self.current_tri_count,
                    batches,
                );
            }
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
                pass.set_pipeline(&edge.pipeline);
                pass.set_bind_group(0, &edge.bg, &[]);
                pass.draw(0..3, 0..1);
            }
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
        let use_msaa = self.msaa_count == 4
            && uniforms.settings[0] <= 1
            && self.msaa_color_view.is_some()
            && self.msaa_depth_view.is_some();

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame-encoder"),
            });

        {
            let (color_view, resolve_target, depth_view, pls) = if use_msaa {
                (
                    self.msaa_color_view.as_ref().expect("msaa color"),
                    Some(&self.color_view),
                    self.msaa_depth_view.as_ref().expect("msaa depth"),
                    self.pipelines_msaa.as_ref().expect("msaa pipelines"),
                )
            } else {
                (&self.color_view, None, &self.depth_view, &self.pipelines_1x)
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

        let sub_idx = self.ctx.queue.submit([encoder.finish()]);
        self.readback.schedule_map(slot_idx, tag, sub_idx);
        Ok(())
    }

    /// Drain all pending readback slots in strict FIFO submission order.
    pub fn flush(&mut self, consumer: &mut impl FrameConsumer) -> Result<()> {
        self.readback.flush(&self.ctx.device, consumer)
    }
}
