use anyhow::Result;

use crate::assets::AssetRegistry;
use crate::common::VideoPixelFormat;
use crate::scene::{
    CameraUniforms, GPU_SHADOW_MAP_RES, MeshTriangle, RenderPass, SceneInstance, ShadowMode,
    ShadowUniforms, Triangle, compute_shadow_uniforms,
};

use super::batch::{DrawBatch, InstanceBatcher, grow_storage_buffer};
use super::context::GpuContext;
use super::nv12::{Nv12Converter, supports_nv12};
use super::overlay_comp::GpuOverlayCompositor;
use super::pipeline::{
    PipelineSet, create_bind_group_layouts, create_shadow_bgls, create_target_texture,
    make_bind_group, make_instanced_bind_group, make_shadow_sample_bg,
};
use super::postprod::{InlinePostConfig, InlinePostprod};
use super::probe::{AdapterReport, PREVIEW_WGSL};
use super::readback::{FrameConsumer, FrameTag, RING_SIZE, ReadbackRing};
use super::shader_abi::PostUniforms;
use super::shutter_accum::GpuShutterAccum;

const INITIAL_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_MESH_TRI_BYTES: u64 = 4 * 1024 * 1024;
const INITIAL_INSTANCE_BYTES: u64 = 256 * 1024;

use super::targets::{
    EdgeTargets, GbufF16Targets, RenderTargetConfig, ShadowMapTargets, create_render_targets,
    create_storage_buffer, create_uniform_ring,
};

pub struct HeadlessRenderer {
    ctx: GpuContext,
    width: u32,
    height: u32,
    msaa_count: u32,
    pixel_format: VideoPixelFormat,
    use_mrt_gbuf: bool,
    shadow_mode: ShadowMode,

    shader: wgpu::ShaderModule,
    pipeline_layout: wgpu::PipelineLayout,
    instanced_pl: wgpu::PipelineLayout,

    color_tex: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    msaa_color_view: Option<wgpu::TextureView>,
    msaa_depth_view: Option<wgpu::TextureView>,
    edge_targets: Option<EdgeTargets>,
    shadow_sample_bgl: wgpu::BindGroupLayout,
    shadow_write_bgl: wgpu::BindGroupLayout,
    shadow_sampler: wgpu::Sampler,
    shadow_uniforms: [wgpu::Buffer; RING_SIZE],
    shadow_slot_dirty: [bool; RING_SIZE],
    _dummy_shadow_tex: wgpu::Texture,
    dummy_shadow_bgs: [wgpu::BindGroup; RING_SIZE],
    shadow_map: Option<ShadowMapTargets>,
    gbuf_f16: Option<GbufF16Targets>,
    inline_post: Option<InlinePostprod>,
    inline_post_uses_gbuf: bool,
    inline_nv12_bg: Option<wgpu::BindGroup>,
    overlay_comp: Option<GpuOverlayCompositor>,
    has_pending_overlay: bool,
    shutter_accum: Option<GpuShutterAccum>,
    shutter_first: bool,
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

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors explicit wgpu render pass and readback parameters"
)]
pub(super) fn encode_output_copy(
    encoder: &mut wgpu::CommandEncoder,
    nv12: Option<(&Nv12Converter, &wgpu::BindGroup)>,
    src_tex: &wgpu::Texture,
    readback: &ReadbackRing,
    slot_idx: usize,
    width: u32,
    height: u32,
) {
    if let Some((conv, bg)) = nv12 {
        conv.encode_and_copy(
            encoder,
            bg,
            readback.staging_buffer(slot_idx),
            readback.padded_bpr(),
        );
    } else {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: src_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: readback.staging_buffer(slot_idx),
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(readback.padded_bpr()),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors explicit wgpu render pass and readback parameters"
)]
fn draw_geometry<'a>(
    pass: &mut wgpu::RenderPass<'a>,
    surf_pl: &'a wgpu::RenderPipeline,
    inst_pl: &'a wgpu::RenderPipeline,
    scene_bg: &'a wgpu::BindGroup,
    inst_bg: &'a wgpu::BindGroup,
    shadow_bg: &'a wgpu::BindGroup,
    tri_count: u32,
    batches: &[DrawBatch],
) {
    if tri_count > 0 {
        pass.set_pipeline(surf_pl);
        pass.set_bind_group(0, scene_bg, &[]);
        pass.set_bind_group(2, shadow_bg, &[]);
        pass.draw(0..3, 0..tri_count);
    }
    if !batches.is_empty() {
        pass.set_pipeline(inst_pl);
        pass.set_bind_group(0, scene_bg, &[]);
        pass.set_bind_group(1, inst_bg, &[]);
        pass.set_bind_group(2, shadow_bg, &[]);
        for b in batches {
            let verts = b.mesh_tri_count * 3;
            pass.draw(
                0..verts,
                b.first_instance..(b.first_instance + b.instance_count),
            );
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors explicit wgpu render pass and readback parameters"
)]
fn encode_gbuf_pass(
    encoder: &mut wgpu::CommandEncoder,
    queue: &wgpu::Queue,
    label: &str,
    base_uniforms: &CameraUniforms,
    uniform_buf: &wgpu::Buffer,
    views: &[wgpu::TextureView; 3],
    depth_view: &wgpu::TextureView,
    pipelines: &PipelineSet,
    scene_bg: &wgpu::BindGroup,
    inst_bg: &wgpu::BindGroup,
    dummy_shadow_bg: &wgpu::BindGroup,
    tri_count: u32,
    batches: &[DrawBatch],
) {
    let mut sub_u = *base_uniforms;
    sub_u.settings[0] = 2;
    sub_u.settings[1] = 0;
    sub_u.settings[3] = 0;
    sub_u.light[3] = 0.0;
    queue.write_buffer(uniform_buf, 0, bytemuck::bytes_of(&sub_u));

    let color_att = |view| {
        Some(wgpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })
    };
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[
            color_att(&views[0]),
            color_att(&views[1]),
            color_att(&views[2]),
        ],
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
    pass.set_pipeline(&pipelines.sky);
    pass.set_bind_group(0, scene_bg, &[]);
    pass.set_bind_group(2, dummy_shadow_bg, &[]);
    pass.draw(0..3, 0..1);
    draw_geometry(
        &mut pass,
        &pipelines.surface,
        &pipelines.instanced,
        scene_bg,
        inst_bg,
        dummy_shadow_bg,
        tri_count,
        batches,
    );
}

enum PassOutputView {
    Color,
    Inline,
    Gbuf(usize),
}

impl HeadlessRenderer {
    #[allow(dead_code, reason = "kept for GPU resource parity and diagnostics")]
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
        Self::new_with_ctx(ctx, width, height, requested_msaa, prefer_nv12)
    }

    /// Construct a renderer over an existing `GpuContext` (e.g. shared with a window surface).
    pub fn new_with_ctx(
        ctx: GpuContext,
        width: u32,
        height: u32,
        requested_msaa: u32,
        prefer_nv12: bool,
    ) -> Result<Self> {
        let shader = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("preview.wgsl"),
                source: wgpu::ShaderSource::Wgsl(PREVIEW_WGSL.into()),
            });

        let (bind_group_layout, instanced_bgl) = create_bind_group_layouts(&ctx.device);
        let (shadow_sample_bgl, shadow_write_bgl) = create_shadow_bgls(&ctx.device);
        let pipeline_layout = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("scene-pl"),
                bind_group_layouts: &[Some(&bind_group_layout), None, Some(&shadow_sample_bgl)],
                immediate_size: 0,
            });
        let instanced_pl = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("instanced-pl"),
                bind_group_layouts: &[
                    Some(&bind_group_layout),
                    Some(&instanced_bgl),
                    Some(&shadow_sample_bgl),
                ],
                immediate_size: 0,
            });

        let shadow_sampler = ctx.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow-comparison-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_uniform_size = std::mem::size_of::<ShadowUniforms>() as u64;
        let shadow_uniforms: [wgpu::Buffer; RING_SIZE] = std::array::from_fn(|i| {
            ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("shadow-uniform-{i}")),
                size: shadow_uniform_size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let disabled_su = ShadowUniforms {
            light_vp: glam::Mat4::IDENTITY.to_cols_array_2d(),
            params: [1.0, 0.0, 0.0, 0.0],
        };
        for buf in &shadow_uniforms {
            ctx.queue
                .write_buffer(buf, 0, bytemuck::bytes_of(&disabled_su));
        }
        let dummy_shadow_tex = create_target_texture(
            &ctx.device,
            "shadow-dummy-1x1",
            1,
            1,
            1,
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let dummy_shadow_view = dummy_shadow_tex.create_view(&Default::default());
        {
            let mut enc = ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("shadow-dummy-clear"),
                });
            let _ = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow-dummy-clear-pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &dummy_shadow_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            ctx.queue.submit([enc.finish()]);
        }
        let dummy_shadow_bgs: [wgpu::BindGroup; RING_SIZE] = std::array::from_fn(|i| {
            make_shadow_sample_bg(
                &ctx.device,
                &shadow_sample_bgl,
                &shadow_uniforms[i],
                &dummy_shadow_view,
                &shadow_sampler,
                &format!("shadow-dummy-bg-{i}"),
            )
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
            shadow_mode: ShadowMode::Planar,
            shader,
            pipeline_layout,
            instanced_pl,
            color_tex: targets.color_tex,
            color_view: targets.color_view,
            depth_view: targets.depth_view,
            msaa_color_view: targets.msaa_color_view,
            msaa_depth_view: targets.msaa_depth_view,
            edge_targets: None,
            shadow_sample_bgl,
            shadow_write_bgl,
            shadow_sampler,
            shadow_uniforms,
            shadow_slot_dirty: [false; RING_SIZE],
            _dummy_shadow_tex: dummy_shadow_tex,
            dummy_shadow_bgs,
            shadow_map: None,
            gbuf_f16: None,
            inline_post: None,
            inline_post_uses_gbuf: false,
            inline_nv12_bg: None,
            overlay_comp: None,
            has_pending_overlay: false,
            shutter_accum: None,
            shutter_first: true,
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

    pub fn context(&self) -> &GpuContext {
        &self.ctx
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

    pub fn set_shadow_mode(&mut self, mode: ShadowMode) {
        self.shadow_mode = mode;
    }

    /// Stage a premultiplied `Rgba8` 2D overlay (`tiny-skia` `Pixmap::data()`) to be composited
    /// onto the next visual `Guide`/`Clean` pass directly in VRAM before `cs_nv12_pack`.
    pub fn upload_overlay(&mut self, premul_rgba: &[u8]) {
        let comp = self.overlay_comp.get_or_insert_with(|| {
            GpuOverlayCompositor::new(
                &self.ctx.device,
                self.width,
                self.height,
                wgpu::TextureFormat::Rgba8Unorm,
                self.ctx.pipeline_cache.as_ref(),
            )
        });
        comp.upload(&self.ctx.queue, premul_rgba);
        self.has_pending_overlay = true;
    }

    pub fn clear_overlay(&mut self) {
        self.has_pending_overlay = false;
    }

    pub fn configure_inline_post(&mut self, cfg: &InlinePostConfig) -> Result<()> {
        let uses_gbuf = cfg.uses_gbuffer();
        if uses_gbuf && self.gbuf_f16.is_none() {
            self.gbuf_f16 = Some(GbufF16Targets::new(
                &self.ctx.device,
                self.width,
                self.height,
                &self.pipeline_layout,
                &self.instanced_pl,
                &self.shader,
                &self.bind_group_layout,
                &self.tri_buffers,
                self.ctx.pipeline_cache.as_ref(),
            ));
        }
        let gbuf_views = uses_gbuf.then(|| &self.gbuf_f16.as_ref().unwrap().views);
        let inline = InlinePostprod::new(
            &self.ctx.device,
            &self.ctx.queue,
            self.ctx.pipeline_cache.as_ref(),
            self.width,
            self.height,
            cfg,
            &self.color_view,
            gbuf_views,
        )?;
        if let (Some(accum), Some(inline_ref)) =
            (self.shutter_accum.as_mut(), self.inline_post.as_ref())
        {
            accum.set_inline_source(&self.ctx.device, inline_ref.output_view());
        }
        self.inline_nv12_bg = self.nv12.as_ref().map(|conv| {
            conv.make_bind_group(
                &self.ctx.device,
                inline.output_view(),
                "nv12-bg-inline-post",
            )
        });
        if let Some(accum) = self.shutter_accum.as_mut() {
            accum.set_inline_source(&self.ctx.device, inline.output_view());
        }
        self.inline_post = Some(inline);
        self.inline_post_uses_gbuf = uses_gbuf;
        self.ctx.save_pipeline_cache();
        Ok(())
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
                if let Some(ref mut gf16) = self.gbuf_f16 {
                    gf16.scene_bgs[gs] = make_bind_group(
                        &self.ctx.device,
                        &self.bind_group_layout,
                        &gf16.uniforms[gs],
                        &self.tri_buffers[gs],
                        &format!("post-gbuf-scene-bg-g{gs}"),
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

    /// Begin accumulating `samples` sub-frames in VRAM (`Rgba16Float`, lazily allocated).
    pub fn begin_shutter_frame(&mut self, samples: u32) {
        let mut created = false;
        let accum = self.shutter_accum.get_or_insert_with(|| {
            created = true;
            GpuShutterAccum::new(
                &self.ctx.device,
                self.width,
                self.height,
                &self.color_view,
                wgpu::TextureFormat::Rgba8Unorm,
                self.ctx.pipeline_cache.as_ref(),
            )
        });
        if created {
            if let Some(ref inline) = self.inline_post {
                accum.set_inline_source(&self.ctx.device, inline.output_view());
            }
            self.ctx.save_pipeline_cache();
        }
        accum.set_samples(&self.ctx.queue, samples);
        self.shutter_first = true;
    }

    /// Render one visual sub-frame and accumulate it additively into the VRAM `Rgba16Float` buffer.
    pub fn submit_shutter_sample(
        &mut self,
        uniforms: &CameraUniforms,
        post_uniforms: Option<&PostUniforms>,
    ) -> Result<()> {
        let slot_idx = self.geo_slot;
        let (mut encoder, out_kind) = self.encode_pass(slot_idx, uniforms, post_uniforms, false)?;
        let from_inline = matches!(out_kind, PassOutputView::Inline);
        if let Some(ref accum) = self.shutter_accum {
            accum.encode_accum(&mut encoder, from_inline, self.shutter_first);
        }
        self.shutter_first = false;
        self.ctx.queue.submit([encoder.finish()]);
        Ok(())
    }

    /// Resolve the accumulated VRAM shutter buffer into `color_view` and enqueue one readback
    /// (preserving `cs_nv12_pack` zero-copy readback).
    pub fn resolve_shutter_pass(
        &mut self,
        tag: FrameTag,
        consumer: &mut impl FrameConsumer,
    ) -> Result<()> {
        let slot_idx = self.readback.acquire_slot();
        self.readback
            .collect_slot(&self.ctx.device, slot_idx, consumer)?;
        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("shutter-resolve-encoder"),
            });
        if let Some(ref accum) = self.shutter_accum {
            accum.encode_resolve(&mut encoder, &self.color_view);
        }
        let nv12_pair = self.nv12.as_ref().zip(self.nv12_bg_color.as_ref());
        encode_output_copy(
            &mut encoder,
            nv12_pair,
            &self.color_tex,
            &self.readback,
            slot_idx,
            self.width,
            self.height,
        );
        let sub_idx = self.ctx.queue.submit([encoder.finish()]);
        self.readback.schedule_map(slot_idx, tag, sub_idx);
        Ok(())
    }

    /// Submit one render pass, optionally chaining the in-VRAM `InlinePostprod` graph on visual passes.
    pub fn submit_pass_with_post(
        &mut self,
        tag: FrameTag,
        uniforms: &CameraUniforms,
        post_uniforms: Option<&PostUniforms>,
        consumer: &mut impl FrameConsumer,
    ) -> Result<()> {
        let slot_idx = self.readback.acquire_slot();
        self.readback
            .collect_slot(&self.ctx.device, slot_idx, consumer)?;
        let (encoder, _) = self.encode_pass(slot_idx, uniforms, post_uniforms, true)?;
        let sub_idx = self.ctx.queue.submit([encoder.finish()]);
        self.readback.schedule_map(slot_idx, tag, sub_idx);
        Ok(())
    }

    /// Render a single pass directly in VRAM with **zero CPU readback** and return the output
    /// texture view (for zero-copy presentation onto a shared `wgpu::Surface`).
    pub fn render_to_texture(
        &mut self,
        uniforms: &CameraUniforms,
        post_uniforms: Option<&PostUniforms>,
    ) -> Result<&wgpu::TextureView> {
        let slot_idx = self.readback.acquire_slot();
        let (encoder, out_kind) = self.encode_pass(slot_idx, uniforms, post_uniforms, false)?;
        self.ctx.queue.submit([encoder.finish()]);
        Ok(match out_kind {
            PassOutputView::Color => &self.color_view,
            PassOutputView::Inline => self
                .inline_post
                .as_ref()
                .map(|p| p.output_view())
                .unwrap_or(&self.color_view),
            PassOutputView::Gbuf(idx) => self
                .edge_targets
                .as_ref()
                .map(|e| &e.views[idx])
                .unwrap_or(&self.color_view),
        })
    }

    fn encode_mrt_edge_pass(
        &mut self,
        slot_idx: usize,
        gs: usize,
        pass_id: u32,
        uniforms: &CameraUniforms,
        copy_to_readback: bool,
    ) -> (wgpu::CommandEncoder, PassOutputView) {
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

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("mrt-gbuf-encoder"),
            });

        if need_gbuf {
            encode_gbuf_pass(
                &mut encoder,
                &self.ctx.queue,
                "mrt-gbuf-pass",
                uniforms,
                &edge.uniforms[gs],
                &edge.views,
                &self.depth_view,
                &edge.gbuf_pipelines,
                &edge.scene_bgs[gs],
                &self.bg_instanced[gs],
                &self.dummy_shadow_bgs[slot_idx],
                self.current_tri_count,
                self.batcher.batches(),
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
            if copy_to_readback {
                let nv12_pair = self.nv12.as_ref().zip(self.nv12_bg_color.as_ref());
                encode_output_copy(
                    &mut encoder,
                    nv12_pair,
                    &self.color_tex,
                    &self.readback,
                    slot_idx,
                    self.width,
                    self.height,
                );
            }
            (encoder, PassOutputView::Color)
        } else {
            let gbuf_idx = match pass_id {
                2 => 0,
                4 => 1,
                _ => 2,
            };
            if copy_to_readback {
                let nv12_pair = self
                    .nv12
                    .as_ref()
                    .zip(edge.nv12_bgs.as_ref().map(|bgs| &bgs[gbuf_idx]));
                encode_output_copy(
                    &mut encoder,
                    nv12_pair,
                    &edge.texs[gbuf_idx],
                    &self.readback,
                    slot_idx,
                    self.width,
                    self.height,
                );
            }
            (encoder, PassOutputView::Gbuf(gbuf_idx))
        }
    }

    fn encode_pass(
        &mut self,
        slot_idx: usize,
        uniforms: &CameraUniforms,
        post_uniforms: Option<&PostUniforms>,
        copy_to_readback: bool,
    ) -> Result<(wgpu::CommandEncoder, PassOutputView)> {
        let gs = self.geo_slot;

        let pass_id = uniforms.settings[0];
        let use_mrt_path = (pass_id == 5 || (self.use_mrt_gbuf && (2..=4).contains(&pass_id)))
            && (uniforms.settings[3] & 3) == 0;
        if use_mrt_path {
            return Ok(self.encode_mrt_edge_pass(
                slot_idx,
                gs,
                pass_id,
                uniforms,
                copy_to_readback,
            ));
        }

        self.ctx.queue.write_buffer(
            &self.uniform_main[slot_idx],
            0,
            bytemuck::bytes_of(uniforms),
        );

        let batches = self.batcher.batches();
        let has_geo = self.current_tri_count > 0 || !batches.is_empty();
        let is_guide_pass = uniforms.settings[0] == 0 && (uniforms.settings[3] & 2) == 0;
        let shadows_active = is_guide_pass && uniforms.light[3] > 0.0 && has_geo;
        let use_shadow_map =
            shadows_active && self.shadow_mode == ShadowMode::Map && uniforms.light[1] > 0.01;
        let draw_planar_shadows = shadows_active && self.shadow_mode == ShadowMode::Planar;

        if use_shadow_map {
            let mut created_sm = false;
            let _ = self.shadow_map.get_or_insert_with(|| {
                created_sm = true;
                ShadowMapTargets::new(
                    &self.ctx.device,
                    &self.shader,
                    &self.bind_group_layout,
                    &self.instanced_bgl,
                    &self.shadow_sample_bgl,
                    &self.shadow_write_bgl,
                    &self.shadow_uniforms,
                    &self.shadow_sampler,
                    self.ctx.pipeline_cache.as_ref(),
                )
            });
            if created_sm {
                self.ctx.save_pipeline_cache();
            }
            let su = compute_shadow_uniforms(uniforms, GPU_SHADOW_MAP_RES, true);
            self.ctx.queue.write_buffer(
                &self.shadow_uniforms[slot_idx],
                0,
                bytemuck::bytes_of(&su),
            );
            self.shadow_slot_dirty[slot_idx] = true;
        } else if self.shadow_slot_dirty[slot_idx] {
            let disabled = ShadowUniforms {
                light_vp: glam::Mat4::IDENTITY.to_cols_array_2d(),
                params: [1.0, 0.0, 0.0, 0.0],
            };
            self.ctx.queue.write_buffer(
                &self.shadow_uniforms[slot_idx],
                0,
                bytemuck::bytes_of(&disabled),
            );
            self.shadow_slot_dirty[slot_idx] = false;
        }

        if draw_planar_shadows {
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

        if use_shadow_map && let Some(ref sm) = self.shadow_map {
            let mut spass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow-map-pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &sm.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            draw_geometry(
                &mut spass,
                &sm.surf_pipeline,
                &sm.inst_pipeline,
                &self.bg_main[gs][slot_idx],
                &self.bg_instanced[gs],
                &sm.write_bgs[slot_idx],
                self.current_tri_count,
                batches,
            );
        }

        let active_shadow_bg = if use_shadow_map && let Some(ref sm) = self.shadow_map {
            &sm.sample_bgs[slot_idx]
        } else {
            &self.dummy_shadow_bgs[slot_idx]
        };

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
            pass.set_bind_group(2, active_shadow_bg, &[]);
            pass.draw(0..3, 0..1);

            if draw_planar_shadows {
                draw_geometry(
                    &mut pass,
                    &pls.surface,
                    &pls.instanced,
                    &self.bg_shadow[gs][slot_idx],
                    &self.bg_instanced[gs],
                    &self.dummy_shadow_bgs[slot_idx],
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
                active_shadow_bg,
                self.current_tri_count,
                batches,
            );
        }

        let run_inline_post =
            post_uniforms.is_some() && self.inline_post.is_some() && is_guide_pass;
        if run_inline_post
            && self.inline_post_uses_gbuf
            && let Some(ref gf16) = self.gbuf_f16
        {
            encode_gbuf_pass(
                &mut encoder,
                &self.ctx.queue,
                "post-gbuf-f16-pass",
                uniforms,
                &gf16.uniforms[gs],
                &gf16.views,
                &self.depth_view,
                &gf16.pipelines,
                &gf16.scene_bgs[gs],
                &self.bg_instanced[gs],
                &self.dummy_shadow_bgs[slot_idx],
                self.current_tri_count,
                batches,
            );
        }

        let apply_gpu_overlay = self.has_pending_overlay && uniforms.settings[0] == 0;
        let out_kind = if let (true, Some(inline), Some(pu)) =
            (run_inline_post, self.inline_post.as_ref(), post_uniforms)
        {
            inline.encode(&mut encoder, &self.ctx.queue, slot_idx, pu)?;
            if apply_gpu_overlay && let Some(ref comp) = self.overlay_comp {
                comp.encode(&mut encoder, inline.output_view());
            }
            if copy_to_readback {
                let nv12_pair = self.nv12.as_ref().zip(self.inline_nv12_bg.as_ref());
                encode_output_copy(
                    &mut encoder,
                    nv12_pair,
                    inline.output_tex(),
                    &self.readback,
                    slot_idx,
                    self.width,
                    self.height,
                );
            }
            PassOutputView::Inline
        } else {
            if apply_gpu_overlay && let Some(ref comp) = self.overlay_comp {
                comp.encode(&mut encoder, &self.color_view);
            }
            if copy_to_readback {
                let nv12_pair = self.nv12.as_ref().zip(self.nv12_bg_color.as_ref());
                encode_output_copy(
                    &mut encoder,
                    nv12_pair,
                    &self.color_tex,
                    &self.readback,
                    slot_idx,
                    self.width,
                    self.height,
                );
            }
            PassOutputView::Color
        };

        Ok((encoder, out_kind))
    }

    /// Drain all pending readback slots in strict FIFO submission order.
    pub fn flush(&mut self, consumer: &mut impl FrameConsumer) -> Result<()> {
        self.readback.flush(&self.ctx.device, consumer)
    }
}
