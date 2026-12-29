//! Reusable GPU WGSL transition runner (`TransitionKind::Wgsl`).
//! Uses the exact same shader ABI as `postprod`:
//! - `@group(0) @binding(0) var<uniform> u: PostUniforms;` (`u.params0.x = progress` in `[0, 1]`)
//! - `@group(0) @binding(1) var src_tex: texture_2d<f32>;` (incoming frame B)
//! - `@group(0) @binding(2) var src_samp: sampler;`
//! - `@group(0) @binding(3) var orig_tex: texture_2d<f32>;` (outgoing frame A; optional)

use anyhow::Result;

use std::collections::HashMap;
use std::path::PathBuf;

use crate::assets::AssetRegistry;
use crate::scene::{TransitionKind, TransitionSpec, blend_transition_rgba};

use super::context::GpuContext;
use super::pipeline::create_target_texture;
use super::readback::{FrameTag, ReadbackRing, SingleFrameConsumer};
use super::shader_abi::{
    POST_UNIFORMS_SIZE, POSTPROD_VS_WGSL, PostUniforms, load_and_validate_postprod_shader,
};

pub struct GpuTransitionRunner {
    ctx: GpuContext,
    width: u32,
    height: u32,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    uniform_buf: wgpu::Buffer,
    prev_tex: wgpu::Texture,
    curr_tex: wgpu::Texture,
    out_tex: wgpu::Texture,
    out_view: wgpu::TextureView,
    readback: ReadbackRing,
}

impl GpuTransitionRunner {
    pub(crate) fn new(
        width: u32,
        height: u32,
        prepared_wgsl: &str,
        uses_orig_tex: bool,
        force_software: bool,
    ) -> Result<Self> {
        let ctx = GpuContext::new(force_software)?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let in_usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
        let out_usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;

        let prev_tex =
            create_target_texture(&ctx.device, "tr-prev", width, height, 1, format, in_usage);
        let curr_tex =
            create_target_texture(&ctx.device, "tr-curr", width, height, 1, format, in_usage);
        let out_tex =
            create_target_texture(&ctx.device, "tr-out", width, height, 1, format, out_usage);
        let prev_view = prev_tex.create_view(&Default::default());
        let curr_view = curr_tex.create_view(&Default::default());
        let out_view = out_tex.create_view(&Default::default());

        let uniform_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tr-uniform"),
            size: POST_UNIFORMS_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = ctx.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("tr-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let mut bgl_entries = vec![
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(POST_UNIFORMS_SIZE as u64),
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
        if uses_orig_tex {
            bgl_entries.push(wgpu::BindGroupLayoutEntry {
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
        let bgl = ctx
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("tr-bgl"),
                entries: &bgl_entries,
            });

        let mut bg_entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&curr_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ];
        if uses_orig_tex {
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&prev_view),
            });
        }
        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("tr-bg"),
            layout: &bgl,
            entries: &bg_entries,
        });

        let pl = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("tr-pl"),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });
        let vs_mod = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("tr-vs"),
                source: wgpu::ShaderSource::Wgsl(POSTPROD_VS_WGSL.into()),
            });
        let fs_mod = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("tr-fs"),
                source: wgpu::ShaderSource::Wgsl(prepared_wgsl.into()),
            });
        let pipeline = ctx
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("tr-pipeline"),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &vs_mod,
                    entry_point: Some("vs_post"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &fs_mod,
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
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: ctx.pipeline_cache.as_ref(),
            });
        ctx.save_pipeline_cache();

        let readback = ReadbackRing::new(&ctx.device, width, height);
        Ok(Self {
            ctx,
            width,
            height,
            pipeline,
            bind_group,
            uniform_buf,
            prev_tex,
            curr_tex,
            out_tex,
            out_view,
            readback,
        })
    }

    pub(crate) fn blend(
        &mut self,
        prev_rgba: &[u8],
        curr_rgba: &[u8],
        uniforms: &PostUniforms,
    ) -> Result<Vec<u8>> {
        let copy_layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(self.width * 4),
            rows_per_image: Some(self.height),
        };
        let extent = wgpu::Extent3d {
            width: self.width,
            height: self.height,
            depth_or_array_layers: 1,
        };
        self.ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.prev_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            prev_rgba,
            copy_layout,
            extent,
        );
        self.ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.curr_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            curr_rgba,
            copy_layout,
            extent,
        );
        self.ctx
            .queue
            .write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(uniforms));

        let mut sink = SingleFrameConsumer::new((self.width as usize) * (self.height as usize) * 4);
        let slot = self.readback.acquire_slot();
        self.readback
            .collect_slot(&self.ctx.device, slot, &mut sink)?;

        let mut enc = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("tr-encoder"),
            });
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("tr-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.out_view,
                    depth_slice: None,
                    resolve_target: None,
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
            rp.set_pipeline(&self.pipeline);
            rp.set_bind_group(0, &self.bind_group, &[]);
            rp.draw(0..3, 0..1);
        }
        super::renderer::encode_output_copy(
            &mut enc,
            None,
            &self.out_tex,
            &self.readback,
            slot,
            self.width,
            self.height,
        );
        let sub_idx = self.ctx.queue.submit([enc.finish()]);
        self.readback.schedule_map(
            slot,
            FrameTag {
                frame_idx: 0,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            sub_idx,
        );
        self.readback.flush(&self.ctx.device, &mut sink)?;
        Ok(sink.take().unwrap_or_else(|| curr_rgba.to_vec()))
    }
}

/// Shared transition-blending context reused by both `mg-render render` and `mg-studio`.
pub struct TransitionBlendCtx<'a> {
    pub registry: &'a AssetRegistry,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub total_frames: usize,
    pub frame_idx: usize,
    pub is_gpu: bool,
    pub force_software: bool,
    pub runners: &'a mut HashMap<PathBuf, GpuTransitionRunner>,
    pub warned_cpu_wgsl: &'a mut bool,
}

/// Blend outgoing (`prev_rgba`) and incoming (`curr_rgba`) frames using a declarative
/// `TransitionSpec`, executing `TransitionKind::Wgsl` on GPU when available (with CPU
/// crossfade fallback) so CLI renders and live preview stay consistent.
pub fn blend_transition_frame(
    tr: &TransitionSpec,
    prev_rgba: &[u8],
    curr_rgba: &[u8],
    t: f32,
    ctx: &mut TransitionBlendCtx<'_>,
) -> Result<Vec<u8>> {
    if tr.kind == TransitionKind::Wgsl
        && let Some(ref rel_shader) = tr.shader
    {
        let canon = ctx.registry.resolve_sandboxed_wgsl_path(rel_shader)?;
        ctx.registry.record_dependency_file(&canon);
        if ctx.is_gpu {
            let runner = match ctx.runners.entry(canon.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let (prepared, rep) = load_and_validate_postprod_shader(&canon)?;
                    let r = GpuTransitionRunner::new(
                        ctx.width,
                        ctx.height,
                        &prepared,
                        rep.uses_orig_tex,
                        ctx.force_software,
                    )?;
                    e.insert(r)
                }
            };
            let fps_f = ctx.fps.max(1) as f64;
            let mut params = [[0.0f32; 4]; 8];
            params[0][0] = t;
            let tr_u = PostUniforms {
                resolution: [
                    ctx.width as f32,
                    ctx.height as f32,
                    1.0 / ctx.width.max(1) as f32,
                    1.0 / ctx.height.max(1) as f32,
                ],
                time: [
                    (ctx.frame_idx as f64 / fps_f) as f32,
                    ctx.frame_idx as f32,
                    fps_f as f32,
                    (ctx.total_frames as f64 / fps_f) as f32,
                ],
                params,
            };
            return runner.blend(prev_rgba, curr_rgba, &tr_u);
        }
        if !*ctx.warned_cpu_wgsl {
            eprintln!(
                "warning: WGSL transition {} is GPU-only; falling back to crossfade on --cpu-raster",
                rel_shader
            );
            *ctx.warned_cpu_wgsl = true;
        }
        return Ok(blend_transition_rgba(
            TransitionKind::Crossfade,
            prev_rgba,
            curr_rgba,
            ctx.width,
            ctx.height,
            t,
        ));
    }
    Ok(blend_transition_rgba(
        tr.kind, prev_rgba, curr_rgba, ctx.width, ctx.height, t,
    ))
}
