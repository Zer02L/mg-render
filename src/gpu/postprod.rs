use anyhow::{Result, bail};
use std::num::NonZeroU64;

use super::context::GpuContext;
use super::pipeline::create_target_texture;
use super::probe::AdapterReport;
use super::readback::{FrameConsumer, FrameTag, RING_SIZE, ReadbackRing};
use super::shader_abi::{POST_UNIFORMS_SIZE, POSTPROD_VS_WGSL, PostUniforms};

pub const MAX_POSTPROD_PASSES: usize = 8;

struct PostPass {
    pipeline: wgpu::RenderPipeline,
    uses_orig_tex: bool,
}

struct BindGroupPair {
    bg3: wgpu::BindGroup,
    bg4: wgpu::BindGroup,
}

impl BindGroupPair {
    fn get(&self, uses_orig_tex: bool) -> &wgpu::BindGroup {
        if uses_orig_tex { &self.bg4 } else { &self.bg3 }
    }
}

/// Multi-pass GPU fullscreen post-production renderer using ping-pong `Rgba8Unorm` targets
/// and triple-buffered input upload + readback rings.
pub struct PostprodRenderer {
    ctx: GpuContext,
    width: u32,
    height: u32,

    passes: Vec<PostPass>,
    uniforms: [wgpu::Buffer; RING_SIZE],
    orig_texs: [wgpu::Texture; RING_SIZE],
    ping_tex: wgpu::Texture,
    pong_tex: wgpu::Texture,
    ping_view: wgpu::TextureView,
    pong_view: wgpu::TextureView,

    bg_from_orig: [BindGroupPair; RING_SIZE],
    bg_from_ping: [BindGroupPair; RING_SIZE],
    bg_from_pong: [BindGroupPair; RING_SIZE],

    readback: ReadbackRing,
}

fn make_post_bgl(device: &wgpu::Device, include_orig: bool) -> wgpu::BindGroupLayout {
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

#[allow(clippy::too_many_arguments)]
fn make_post_bg_pair(
    device: &wgpu::Device,
    bgl3: &wgpu::BindGroupLayout,
    bgl4: &wgpu::BindGroupLayout,
    uniform: &wgpu::Buffer,
    src_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    orig_view: &wgpu::TextureView,
    label: &str,
) -> BindGroupPair {
    let e3 = [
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
    let e4 = [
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
            resource: wgpu::BindingResource::TextureView(orig_view),
        },
    ];
    BindGroupPair {
        bg3: device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&format!("{label}-3")),
            layout: bgl3,
            entries: &e3,
        }),
        bg4: device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&format!("{label}-4")),
            layout: bgl4,
            entries: &e4,
        }),
    }
}

impl PostprodRenderer {
    pub fn new(
        width: u32,
        height: u32,
        force_software: bool,
        shaders: &[(String, bool)],
    ) -> Result<Self> {
        if shaders.is_empty() || shaders.len() > MAX_POSTPROD_PASSES {
            bail!(
                "postprod shader graph requires 1..={MAX_POSTPROD_PASSES} passes (got {})",
                shaders.len()
            );
        }
        let ctx = GpuContext::new(force_software)?;
        let format = wgpu::TextureFormat::Rgba8Unorm;

        let vs_module = ctx
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("postprod-vs"),
                source: wgpu::ShaderSource::Wgsl(POSTPROD_VS_WGSL.into()),
            });
        let bgl3 = make_post_bgl(&ctx.device, false);
        let bgl4 = make_post_bgl(&ctx.device, true);
        let pl3 = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("postprod-pl-3"),
                bind_group_layouts: &[Some(&bgl3)],
                immediate_size: 0,
            });
        let pl4 = ctx
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("postprod-pl-4"),
                bind_group_layouts: &[Some(&bgl4)],
                immediate_size: 0,
            });

        let mut passes = Vec::with_capacity(shaders.len());
        for (idx, (wgsl_src, uses_orig_tex)) in shaders.iter().enumerate() {
            let fs_module = ctx
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(&format!("postprod-fs-{idx}")),
                    source: wgpu::ShaderSource::Wgsl(wgsl_src.as_str().into()),
                });
            let pipeline = ctx
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(&format!("postprod-pipeline-{idx}")),
                    layout: Some(if *uses_orig_tex { &pl4 } else { &pl3 }),
                    vertex: wgpu::VertexState {
                        module: &vs_module,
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
                    cache: None,
                });
            passes.push(PostPass {
                pipeline,
                uses_orig_tex: *uses_orig_tex,
            });
        }

        let sampler = ctx.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("postprod-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let uniforms: [wgpu::Buffer; RING_SIZE] = std::array::from_fn(|i| {
            ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("postprod-uniform-{i}")),
                size: POST_UNIFORMS_SIZE as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let orig_texs: [wgpu::Texture; RING_SIZE] = std::array::from_fn(|i| {
            create_target_texture(
                &ctx.device,
                &format!("postprod-orig-{i}"),
                width,
                height,
                1,
                format,
                wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            )
        });
        let orig_views: [wgpu::TextureView; RING_SIZE] =
            std::array::from_fn(|i| orig_texs[i].create_view(&Default::default()));

        let ping_tex = create_target_texture(
            &ctx.device,
            "postprod-ping",
            width,
            height,
            1,
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let pong_tex = create_target_texture(
            &ctx.device,
            "postprod-pong",
            width,
            height,
            1,
            format,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let ping_view = ping_tex.create_view(&Default::default());
        let pong_view = pong_tex.create_view(&Default::default());

        let bg_from_orig = std::array::from_fn(|i| {
            make_post_bg_pair(
                &ctx.device,
                &bgl3,
                &bgl4,
                &uniforms[i],
                &orig_views[i],
                &sampler,
                &orig_views[i],
                &format!("pp-orig-{i}"),
            )
        });
        let bg_from_ping = std::array::from_fn(|i| {
            make_post_bg_pair(
                &ctx.device,
                &bgl3,
                &bgl4,
                &uniforms[i],
                &ping_view,
                &sampler,
                &orig_views[i],
                &format!("pp-ping-{i}"),
            )
        });
        let bg_from_pong = std::array::from_fn(|i| {
            make_post_bg_pair(
                &ctx.device,
                &bgl3,
                &bgl4,
                &uniforms[i],
                &pong_view,
                &sampler,
                &orig_views[i],
                &format!("pp-pong-{i}"),
            )
        });

        let readback = ReadbackRing::new(&ctx.device, width, height);

        Ok(Self {
            ctx,
            width,
            height,
            passes,
            uniforms,
            orig_texs,
            ping_tex,
            pong_tex,
            ping_view,
            pong_view,
            bg_from_orig,
            bg_from_ping,
            bg_from_pong,
            readback,
        })
    }

    pub fn adapter_info(&self) -> &AdapterReport {
        &self.ctx.adapter_info
    }

    pub fn is_zero_copy_readback(&self) -> bool {
        self.readback.is_zero_copy()
    }

    pub fn submit_frame(
        &mut self,
        tag: FrameTag,
        rgba_in: &[u8],
        post_uniforms: &PostUniforms,
        consumer: &mut impl FrameConsumer,
    ) -> Result<()> {
        let expected = (self.width as usize) * (self.height as usize) * 4;
        if rgba_in.len() != expected {
            bail!(
                "postprod frame byte size mismatch (got {}, expected {expected})",
                rgba_in.len()
            );
        }

        let slot_idx = self.readback.acquire_slot();
        self.readback
            .collect_slot(&self.ctx.device, slot_idx, consumer)?;

        self.ctx.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.orig_texs[slot_idx],
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_in,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.width * 4),
                rows_per_image: Some(self.height),
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        self.ctx.queue.write_buffer(
            &self.uniforms[slot_idx],
            0,
            bytemuck::bytes_of(post_uniforms),
        );

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("postprod-encoder"),
            });

        for (p_idx, pass_state) in self.passes.iter().enumerate() {
            let (bg_pair, dst_view) = if p_idx == 0 {
                (&self.bg_from_orig[slot_idx], &self.ping_view)
            } else if p_idx % 2 == 1 {
                (&self.bg_from_ping[slot_idx], &self.pong_view)
            } else {
                (&self.bg_from_pong[slot_idx], &self.ping_view)
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("postprod-pass"),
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
            pass.set_bind_group(0, bg_pair.get(pass_state.uses_orig_tex), &[]);
            pass.draw(0..3, 0..1);
        }

        let final_tex = if (self.passes.len() - 1).is_multiple_of(2) {
            &self.ping_tex
        } else {
            &self.pong_tex
        };
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: final_tex,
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

    pub fn flush(&mut self, consumer: &mut impl FrameConsumer) -> Result<()> {
        self.readback.flush(&self.ctx.device, consumer)
    }
}
