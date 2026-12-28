use super::pipeline::create_target_texture;
use super::probe::{NV12_PACK_WGSL, NV12_WGSL};
use super::readback::ReadbackRing;

pub(crate) fn supports_nv12_packed(adapter: &wgpu::Adapter, width: u32, height: u32) -> bool {
    cfg!(target_endian = "little")
        && width > 0
        && height > 0
        && width.is_multiple_of(4)
        && height.is_multiple_of(2)
        && adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
}

pub(crate) fn supports_nv12(adapter: &wgpu::Adapter, width: u32, height: u32) -> bool {
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) || width == 0 || height == 0 {
        return false;
    }
    if supports_nv12_packed(adapter, width, height) {
        return true;
    }
    let usages = adapter
        .get_texture_format_features(wgpu::TextureFormat::R8Unorm)
        .allowed_usages;
    usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC)
}

enum Nv12Backend {
    PackedCompute {
        pipeline: wgpu::ComputePipeline,
        packed_buf: wgpu::Buffer,
        packed_bytes: u64,
        dispatch_x: u32,
        dispatch_y: u32,
    },
    RenderR8 {
        pipeline: wgpu::RenderPipeline,
        nv12_tex: wgpu::Texture,
        nv12_view: wgpu::TextureView,
    },
}

pub(crate) struct Nv12Converter {
    bgl: wgpu::BindGroupLayout,
    backend: Nv12Backend,
    width: u32,
    nv12_height: u32,
}

impl Nv12Converter {
    pub(crate) fn new_for_adapter(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        if supports_nv12_packed(adapter, width, height) {
            Self::new_packed(device, width, height, cache)
        } else {
            Self::new_render_r8(device, width, height, cache)
        }
    }

    pub(crate) fn make_readback_ring(
        &self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> ReadbackRing {
        match self.backend {
            Nv12Backend::PackedCompute { .. } => {
                ReadbackRing::new_nv12_packed(device, width, height)
            }
            Nv12Backend::RenderR8 { .. } => ReadbackRing::new_nv12(device, width, height),
        }
    }

    fn new_packed(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let nv12_height = height + height / 2;
        let packed_bytes = (width as u64) * (nv12_height as u64);
        let packed_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("nv12-packed-buf"),
            size: packed_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nv12_pack.wgsl"),
            source: wgpu::ShaderSource::Wgsl(NV12_PACK_WGSL.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nv12-pack-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nv12-pack-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("nv12-pack-pipeline"),
            layout: Some(&pl),
            module: &shader,
            entry_point: Some("cs_nv12_pack"),
            compilation_options: Default::default(),
            cache,
        });
        let w_div4 = width / 4;
        Self {
            bgl,
            backend: Nv12Backend::PackedCompute {
                pipeline,
                packed_buf,
                packed_bytes,
                dispatch_x: w_div4.div_ceil(16),
                dispatch_y: nv12_height.div_ceil(16),
            },
            width,
            nv12_height,
        }
    }

    fn new_render_r8(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let nv12_height = height + height / 2;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nv12.wgsl"),
            source: wgpu::ShaderSource::Wgsl(NV12_WGSL.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nv12-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("nv12-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("nv12-pipeline"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_nv12"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_nv12"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R8Unorm,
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
        let nv12_tex = create_target_texture(
            device,
            "nv12-target",
            width,
            nv12_height,
            1,
            wgpu::TextureFormat::R8Unorm,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let nv12_view = nv12_tex.create_view(&Default::default());
        Self {
            bgl,
            backend: Nv12Backend::RenderR8 {
                pipeline,
                nv12_tex,
                nv12_view,
            },
            width,
            nv12_height,
        }
    }

    pub(crate) fn make_bind_group(
        &self,
        device: &wgpu::Device,
        src_view: &wgpu::TextureView,
        label: &str,
    ) -> wgpu::BindGroup {
        match &self.backend {
            Nv12Backend::PackedCompute { packed_buf, .. } => {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &self.bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(src_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: packed_buf.as_entire_binding(),
                        },
                    ],
                })
            }
            Nv12Backend::RenderR8 { .. } => device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src_view),
                }],
            }),
        }
    }

    pub(crate) fn encode_and_copy(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src_bg: &wgpu::BindGroup,
        staging_buf: &wgpu::Buffer,
        padded_bpr: u32,
    ) {
        match &self.backend {
            Nv12Backend::PackedCompute {
                pipeline,
                packed_buf,
                packed_bytes,
                dispatch_x,
                dispatch_y,
            } => {
                {
                    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("nv12-pack-compute"),
                        timestamp_writes: None,
                    });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, src_bg, &[]);
                    pass.dispatch_workgroups(*dispatch_x, *dispatch_y, 1);
                }
                encoder.copy_buffer_to_buffer(packed_buf, 0, staging_buf, 0, *packed_bytes);
            }
            Nv12Backend::RenderR8 {
                pipeline,
                nv12_tex,
                nv12_view,
            } => {
                {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("nv12-pack-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: nv12_view,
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
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, src_bg, &[]);
                    pass.draw(0..3, 0..1);
                }
                encoder.copy_texture_to_buffer(
                    wgpu::TexelCopyTextureInfo {
                        texture: nv12_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyBufferInfo {
                        buffer: staging_buf,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded_bpr),
                            rows_per_image: Some(self.nv12_height),
                        },
                    },
                    wgpu::Extent3d {
                        width: self.width,
                        height: self.nv12_height,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }
}

/// Pure-Rust BT.709 limited-range NV12 -> RGBA8 decoder used only for sparse inspection tiles.
pub fn nv12_to_rgba(width: u32, height: u32, nv12: &[u8], out: &mut Vec<u8>) {
    const INV_219: f32 = 1.0 / 219.0;
    const INV_224: f32 = 1.0 / 224.0;
    const R_CR: f32 = 1.5748 * INV_224;
    const G_CB: f32 = 0.187324 * INV_224;
    const G_CR: f32 = 0.468124 * INV_224;
    const B_CB: f32 = 1.8556 * INV_224;

    let w = width as usize;
    let h = height as usize;
    let y_plane_len = w * h;
    let expected = y_plane_len + y_plane_len / 2;
    if nv12.len() < expected || w == 0 || h == 0 {
        return;
    }
    let out_len = y_plane_len * 4;
    out.clear();
    if out.capacity() < out_len {
        out.reserve_exact(out_len - out.capacity());
    }

    let y_plane = &nv12[..y_plane_len];
    let uv_plane = &nv12[y_plane_len..expected];
    for py in 0..h {
        let y_row = &y_plane[py * w..(py + 1) * w];
        let uv_row = &uv_plane[(py / 2) * w..(py / 2 + 1) * w];
        for (px, &y_tv) in y_row.iter().enumerate() {
            let uv_idx = px & !1;
            let cb = uv_row[uv_idx] as f32 - 128.0;
            let cr = uv_row[uv_idx + 1] as f32 - 128.0;
            let y = (y_tv as f32 - 16.0) * INV_219;

            let r = (y + R_CR * cr).clamp(0.0, 1.0) * 255.0;
            let g = (y - G_CB * cb - G_CR * cr).clamp(0.0, 1.0) * 255.0;
            let b = (y + B_CB * cb).clamp(0.0, 1.0) * 255.0;
            out.extend_from_slice(&[r.round() as u8, g.round() as u8, b.round() as u8, 255]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba_to_nv12_ref(w: usize, h: usize, rgba: &[u8]) -> Vec<u8> {
        let mut nv12 = vec![0u8; w * h + (w * h) / 2];
        let y_len = w * h;
        for py in 0..h {
            for px in 0..w {
                let off = (py * w + px) * 4;
                let r = rgba[off] as f32 / 255.0;
                let g = rgba[off + 1] as f32 / 255.0;
                let b = rgba[off + 2] as f32 / 255.0;
                let y = 16.0 + 219.0 * (0.2126 * r + 0.7152 * g + 0.0722 * b);
                nv12[py * w + px] = y.round().clamp(0.0, 255.0) as u8;
            }
        }
        for cy in (0..h).step_by(2) {
            for cx in (0..w).step_by(2) {
                let mut sum = [0.0_f32; 3];
                for dy in 0..2 {
                    for dx in 0..2 {
                        let off = ((cy + dy) * w + (cx + dx)) * 4;
                        sum[0] += rgba[off] as f32 / 255.0;
                        sum[1] += rgba[off + 1] as f32 / 255.0;
                        sum[2] += rgba[off + 2] as f32 / 255.0;
                    }
                }
                let r = sum[0] * 0.25;
                let g = sum[1] * 0.25;
                let b = sum[2] * 0.25;
                let cb = 128.0 + 224.0 * (-0.1145721 * r - 0.3854279 * g + 0.5 * b);
                let cr = 128.0 + 224.0 * (0.5 * r - 0.4541529 * g - 0.0458471 * b);
                let dst = y_len + (cy / 2) * w + cx;
                nv12[dst] = cb.round().clamp(0.0, 255.0) as u8;
                nv12[dst + 1] = cr.round().clamp(0.0, 255.0) as u8;
            }
        }
        nv12
    }

    #[test]
    fn bt709_nv12_roundtrip_is_accurate() {
        // Test uniform 2x2 blocks of grays, primaries, and midtones (no chroma subsampling loss).
        let colors: [[u8; 3]; 8] = [
            [0, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [255, 192, 64],
            [40, 180, 210],
        ];
        let w = 16usize;
        let h = 2usize;
        let mut rgba = Vec::with_capacity(w * h * 4);
        for _y in 0..h {
            for c in &colors {
                for _dx in 0..2 {
                    rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                }
            }
        }
        let nv12 = rgba_to_nv12_ref(w, h, &rgba);
        let mut decoded = Vec::new();
        nv12_to_rgba(w as u32, h as u32, &nv12, &mut decoded);
        assert_eq!(decoded.len(), rgba.len());
        let mut max_err = 0u8;
        for (a, b) in rgba.iter().zip(decoded.iter()) {
            max_err = max_err.max(a.abs_diff(*b));
        }
        assert!(
            max_err <= 2,
            "expected BT.709 NV12 roundtrip max error <= 2, got {max_err}"
        );
    }

    struct CaptureConsumer {
        frame: Option<Vec<u8>>,
    }

    impl crate::gpu::readback::FrameConsumer for CaptureConsumer {
        fn take_buffer(&mut self, _tag: crate::gpu::readback::FrameTag) -> Vec<u8> {
            Vec::new()
        }

        fn on_frame(
            &mut self,
            _tag: crate::gpu::readback::FrameTag,
            buf: Vec<u8>,
        ) -> anyhow::Result<()> {
            self.frame = Some(buf);
            Ok(())
        }
    }

    fn run_converter(
        ctx: &super::super::context::GpuContext,
        conv: &Nv12Converter,
        src_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> (Vec<u8>, bool) {
        let mut ring = conv.make_readback_ring(&ctx.device, width, height);
        let zero_copy = ring.is_zero_copy();
        let slot = ring.acquire_slot();
        let bg = conv.make_bind_group(&ctx.device, src_view, "nv12-parity-bg");
        let mut enc = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("nv12-parity-enc"),
            });
        conv.encode_and_copy(&mut enc, &bg, ring.staging_buffer(slot), ring.padded_bpr());
        let sub = ctx.queue.submit([enc.finish()]);
        let tag = crate::gpu::readback::FrameTag {
            frame_idx: 0,
            pass_idx: 0,
            shot_num: 1,
            lens_mm: 35.0,
        };
        ring.schedule_map(slot, tag, sub);
        let mut consumer = CaptureConsumer { frame: None };
        ring.flush(&ctx.device, &mut consumer).unwrap();
        (consumer.frame.expect("nv12 frame"), zero_copy)
    }

    fn make_pattern_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / w.max(1)) as u8;
                let g = ((y * 255) / h.max(1)) as u8;
                let b = (((x.wrapping_mul(37) ^ y.wrapping_mul(73)) & 0xff) as u8)
                    .wrapping_add(((x + y) & 1) as u8 * 40);
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        rgba
    }

    fn max_abs_diff(a: &[u8], b: &[u8]) -> u8 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b.iter())
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn gpu_nv12_packed_and_render_r8_match_reference() {
        let ctx = match super::super::context::GpuContext::new(false)
            .or_else(|_| super::super::context::GpuContext::new(true))
        {
            Ok(c) => c,
            Err(e) => {
                eprintln!("skipping GPU NV12 parity test: no adapter ({e})");
                return;
            }
        };

        for (w, h, expect_packed) in [
            (16u32, 16u32, true),
            (100u32, 64u32, true),
            (14u32, 10u32, false),
        ] {
            let rgba = make_pattern_rgba(w, h);
            let reference = rgba_to_nv12_ref(w as usize, h as usize, &rgba);

            let tex = create_target_texture(
                &ctx.device,
                "nv12-parity-src",
                w,
                h,
                1,
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            ctx.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            let view = tex.create_view(&Default::default());

            let has_compute = ctx
                .adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS);
            assert!(supports_nv12(&ctx.adapter, w, h));
            assert_eq!(
                supports_nv12_packed(&ctx.adapter, w, h),
                expect_packed && has_compute
            );

            let render_conv = Nv12Converter::new_render_r8(&ctx.device, w, h, None);
            let (render_bytes, _) = run_converter(&ctx, &render_conv, &view, w, h);
            let err_r8 = max_abs_diff(&render_bytes, &reference);
            assert!(
                err_r8 <= 1,
                "{w}x{h}: fs_nv12 vs reference max_err={err_r8} (expected <= 1)"
            );

            if supports_nv12_packed(&ctx.adapter, w, h) {
                let packed_conv = Nv12Converter::new_packed(&ctx.device, w, h, None);
                let (packed_bytes, zero_copy) = run_converter(&ctx, &packed_conv, &view, w, h);
                assert!(zero_copy, "{w}x{h}: packed compute path must be zero-copy");
                let err_packed = max_abs_diff(&packed_bytes, &reference);
                let err_cross = max_abs_diff(&packed_bytes, &render_bytes);
                assert!(
                    err_packed <= 1,
                    "{w}x{h}: cs_nv12_pack vs reference max_err={err_packed} (expected <= 1)"
                );
                assert!(
                    err_cross <= 1,
                    "{w}x{h}: cs_nv12_pack vs fs_nv12 max_err={err_cross} (expected <= 1)"
                );
            }
        }
    }
}
