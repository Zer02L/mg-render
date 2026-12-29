//! Lazy GPU linear-light shutter motion-blur accumulator (`Rgba16Float`, ~16.6 MB at 1080p).
//!
//! Allocated strictly on demand when `--shutter > 1` so default `shutter = 1` pays **0 B** VRAM.
//! Sub-frames accumulate additively in VRAM and resolve directly into `color_view`, keeping
//! `cs_nv12_pack` zero-copy readback active with no per-sub-frame GPU->CPU readback.

use bytemuck::{Pod, Zeroable};

use super::pipeline::create_target_texture;
use super::shader_abi::POSTPROD_VS_WGSL;

const SHUTTER_WGSL: &str = r#"struct ShutterUniforms {
    weight: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<uniform> u: ShutterUniforms;

fn srgb_to_linear_ch(c: f32) -> f32 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    let x = clamp(c, 0.0, 1.0);
    if x <= 0.0031308 {
        return x * 12.92;
    }
    return 1.055 * pow(x, 1.0 / 2.4) - 0.055;
}

@fragment
fn fs_accum(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dim = vec2<i32>(textureDimensions(src_tex));
    let px = clamp(vec2<i32>(pos.xy), vec2<i32>(0), dim - vec2<i32>(1));
    let c = textureLoad(src_tex, px, 0);
    let lin = vec3<f32>(
        srgb_to_linear_ch(c.r),
        srgb_to_linear_ch(c.g),
        srgb_to_linear_ch(c.b),
    );
    return vec4<f32>(lin, c.a) * u.weight;
}

@fragment
fn fs_resolve(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dim = vec2<i32>(textureDimensions(src_tex));
    let px = clamp(vec2<i32>(pos.xy), vec2<i32>(0), dim - vec2<i32>(1));
    let c = textureLoad(src_tex, px, 0);
    let srgb = vec3<f32>(
        linear_to_srgb_ch(c.r),
        linear_to_srgb_ch(c.g),
        linear_to_srgb_ch(c.b),
    );
    return vec4<f32>(srgb, clamp(c.a, 0.0, 1.0));
}
"#;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct ShutterUniforms {
    weight: f32,
    _pad: [f32; 3],
}

pub(crate) struct GpuShutterAccum {
    _accum_tex: wgpu::Texture,
    accum_view: wgpu::TextureView,
    uniform_buf: wgpu::Buffer,
    bgl: wgpu::BindGroupLayout,
    bg_color: wgpu::BindGroup,
    bg_accum: wgpu::BindGroup,
    bg_inline: Option<wgpu::BindGroup>,
    accum_pipe: wgpu::RenderPipeline,
    resolve_pipe: wgpu::RenderPipeline,
}

impl GpuShutterAccum {
    pub(crate) fn new(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        color_view: &wgpu::TextureView,
        out_format: wgpu::TextureFormat,
        cache: Option<&wgpu::PipelineCache>,
    ) -> Self {
        let accum_tex = create_target_texture(
            device,
            "shutter-accum-f16",
            width,
            height,
            1,
            wgpu::TextureFormat::Rgba16Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let accum_view = accum_tex.create_view(&Default::default());
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shutter-uniforms"),
            size: std::mem::size_of::<ShutterUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shutter-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let make_bg = |view: &wgpu::TextureView, label: &str| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: uniform_buf.as_entire_binding(),
                    },
                ],
            })
        };
        let bg_color = make_bg(color_view, "shutter-bg-color");
        let bg_accum = make_bg(&accum_view, "shutter-bg-accum");

        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shutter-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let vs_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shutter-vs"),
            source: wgpu::ShaderSource::Wgsl(POSTPROD_VS_WGSL.into()),
        });
        let fs_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shutter-fs"),
            source: wgpu::ShaderSource::Wgsl(SHUTTER_WGSL.into()),
        });
        let additive = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let accum_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shutter-accum-pipe"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &vs_mod,
                entry_point: Some("vs_post"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &fs_mod,
                entry_point: Some("fs_accum"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: Some(additive),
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
            cache,
        });
        let resolve_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shutter-resolve-pipe"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &vs_mod,
                entry_point: Some("vs_post"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &fs_mod,
                entry_point: Some("fs_resolve"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: out_format,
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
            cache,
        });

        Self {
            _accum_tex: accum_tex,
            accum_view,
            uniform_buf,
            bgl,
            bg_color,
            bg_accum,
            bg_inline: None,
            accum_pipe,
            resolve_pipe,
        }
    }

    pub(crate) fn set_inline_source(&mut self, device: &wgpu::Device, view: &wgpu::TextureView) {
        self.bg_inline = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shutter-bg-inline"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.uniform_buf.as_entire_binding(),
                },
            ],
        }));
    }

    pub(crate) fn set_samples(&self, queue: &wgpu::Queue, samples: u32) {
        let u = ShutterUniforms {
            weight: 1.0 / samples.max(1) as f32,
            _pad: [0.0; 3],
        };
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&u));
    }

    pub(crate) fn encode_accum(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        from_inline: bool,
        clear_first: bool,
    ) {
        let bg = if from_inline {
            self.bg_inline.as_ref().unwrap_or(&self.bg_color)
        } else {
            &self.bg_color
        };
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shutter-accum-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.accum_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if clear_first {
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rp.set_pipeline(&self.accum_pipe);
        rp.set_bind_group(0, bg, &[]);
        rp.draw(0..3, 0..1);
    }

    pub(crate) fn encode_resolve(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        dst_view: &wgpu::TextureView,
    ) {
        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shutter-resolve-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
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
        rp.set_pipeline(&self.resolve_pipe);
        rp.set_bind_group(0, &self.bg_accum, &[]);
        rp.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutter_wgsl_validates_with_naga() {
        let full = format!("{POSTPROD_VS_WGSL}\n{SHUTTER_WGSL}");
        let module = naga::front::wgsl::parse_str(&full).unwrap_or_else(|e| {
            panic!("shutter WGSL parse failed: {}", e.emit_to_string(&full));
        });
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        );
        validator
            .validate(&module)
            .unwrap_or_else(|e| panic!("shutter WGSL validation failed: {e}"));
    }
}
