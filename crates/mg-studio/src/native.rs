//! Native `winit + wgpu` live-preview player over `StudioSession`.
//!
//! Uses a **single shared `wgpu::Device`** (`GpuContext::new_with_surface` +
//! `HeadlessRenderer::new_with_ctx`) for zero-copy presentation onto the window swapchain.

use anyhow::{Context, Result};
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use mg_render::cpu_raster::CpuRasterizer;
use mg_render::gpu::{FrameConsumer, FrameTag, GpuContext, HeadlessRenderer};
use mg_render::inspect::draw_hud_label;
use mg_render::scene::RenderPass;

use crate::session::{
    Args, PASSES, PreviewBackend, StudioCommand, StudioSession, render_error_banner_rgba,
    timeline_bar_height,
};

const FULLSCREEN_BLIT_WGSL: &str = r#"
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    let x = f32((idx << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(idx & 2u) * -2.0 + 1.0;
    var out: VsOut;
    out.pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(f32((idx << 1u) & 2u), f32(idx & 2u));
    return out;
}

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_smp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(src_tex, src_smp, clamp(in.uv, vec2<f32>(0.0), vec2<f32>(1.0)));
}
"#;

struct OneShotCollector {
    buf: Option<Vec<u8>>,
    cap: usize,
}

impl FrameConsumer for OneShotCollector {
    fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
        Vec::with_capacity(self.cap)
    }

    fn on_frame(&mut self, _tag: FrameTag, buf: Vec<u8>) -> Result<()> {
        self.buf = Some(buf);
        Ok(())
    }
}

struct Presenter {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    blit_bgl: wgpu::BindGroupLayout,
    blit_pipe: wgpu::RenderPipeline,
    hud_pipe: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    // Holds the last successfully rendered frame on GPU for instant error-overlay retention.
    fallback_tex: wgpu::Texture,
    fallback_view: wgpu::TextureView,
    // Straight-alpha HUD + optional error banner composited in the same render pass.
    hud_tex: wgpu::Texture,
    hud_bg: wgpu::BindGroup,
}

struct SharedGpu {
    presenter: Presenter,
    renderer: HeadlessRenderer,
}

impl SharedGpu {
    fn new(window: Arc<Window>, width: u32, height: u32, software: bool) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window)?;
        let ctx = GpuContext::new_with_surface(instance, &surface, software)?;
        let caps = surface.get_capabilities(&ctx.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm
                )
            })
            .unwrap_or(caps.formats[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: Default::default(),
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&ctx.device, &config);

        let renderer = HeadlessRenderer::new_with_ctx(ctx, width, height, 4, false)?;
        let device = &renderer.context().device;

        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("studio_blit_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("studio_blit_pl"),
            bind_group_layouts: &[Some(&blit_bgl)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("studio_blit_wgsl"),
            source: wgpu::ShaderSource::Wgsl(FULLSCREEN_BLIT_WGSL.into()),
        });
        let make_pipe = |label: &str, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let blit_pipe = make_pipe("studio_blit_pipe", None);
        let hud_pipe = make_pipe("studio_hud_pipe", Some(wgpu::BlendState::ALPHA_BLENDING));

        let make_rgba_tex = |label: &str| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: width.max(1),
                    height: height.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let fallback_tex = make_rgba_tex("studio_fallback_tex");
        let fallback_view = fallback_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let hud_tex = make_rgba_tex("studio_hud_tex");
        let hud_view = hud_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let hud_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("studio_hud_bg"),
            layout: &blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&hud_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let device = renderer.context().device.clone();
        let queue = renderer.context().queue.clone();
        Ok(Self {
            presenter: Presenter {
                surface,
                config,
                device,
                queue,
                blit_bgl,
                blit_pipe,
                hud_pipe,
                sampler,
                fallback_tex,
                fallback_view,
                hud_tex,
                hud_bg,
            },
            renderer,
        })
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.presenter.config.width = width;
        self.presenter.config.height = height;
        self.presenter
            .surface
            .configure(&self.presenter.device, &self.presenter.config);
    }

    fn upload_tex(queue: &wgpu::Queue, tex: &wgpu::Texture, width: u32, height: u32, rgba: &[u8]) {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
}

impl Presenter {
    fn present(
        &self,
        scene_view: &wgpu::TextureView,
        hud_rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<()> {
        SharedGpu::upload_tex(&self.queue, &self.hud_tex, width, height, hud_rgba);
        let scene_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("studio_scene_bg"),
            layout: &self.blit_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(scene_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let output = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            _ => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
        };
        let target = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("studio_present"),
            });
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("studio_rp"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target,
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
            rp.set_pipeline(&self.blit_pipe);
            rp.set_bind_group(0, &scene_bg, &[]);
            rp.draw(0..3, 0..1);
            rp.set_pipeline(&self.hud_pipe);
            rp.set_bind_group(0, &self.hud_bg, &[]);
            rp.draw(0..3, 0..1);
        }
        self.queue.submit(Some(enc.finish()));
        self.queue.present(output);
        Ok(())
    }
}

fn draw_timeline_hud_overlay(
    width: u32,
    height: u32,
    progress: f32,
    waveform: &[f32],
    shot_marks: &[f32],
    text: &str,
) -> Vec<u8> {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let has_wf = !waveform.is_empty();
    let wf_h = if has_wf { 18u32 } else { 0u32 };
    let bar_h = timeline_bar_height(has_wf, height);
    let y0 = height - bar_h;
    for y in y0..height {
        for x in 0..width {
            let idx = (y as usize * width as usize + x as usize) * 4;
            rgba[idx] = 10;
            rgba[idx + 1] = 10;
            rgba[idx + 2] = 14;
            rgba[idx + 3] = 205;
        }
    }
    if wf_h > 0 {
        let mid_y = y0 + 3 + wf_h / 2;
        let half = (wf_h / 2).saturating_sub(1) as f32;
        for (x, &pk) in waveform.iter().enumerate().take(width as usize) {
            let span = (pk * half).round() as u32;
            let ya = mid_y.saturating_sub(span).max(y0 + 3);
            let yb = (mid_y + span).min(y0 + 3 + wf_h - 1);
            for y in ya..=yb {
                let idx = (y as usize * width as usize + x) * 4;
                rgba[idx] = 74;
                rgba[idx + 1] = 222;
                rgba[idx + 2] = 128;
                rgba[idx + 3] = 255;
            }
        }
    }
    let fill_w = (width as f32 * progress.clamp(0.0, 1.0)).round() as u32;
    for y in y0..(y0 + 3).min(height) {
        for x in 0..fill_w.min(width) {
            let idx = (y as usize * width as usize + x as usize) * 4;
            rgba[idx] = 255;
            rgba[idx + 1] = 81;
            rgba[idx + 2] = 27;
            rgba[idx + 3] = 255;
        }
    }
    for &m in shot_marks {
        let mx = (width as f32 * m.clamp(0.0, 1.0)).round() as u32;
        if mx < width {
            for y in y0..(y0 + 7 + wf_h).min(height) {
                let idx = (y as usize * width as usize + mx as usize) * 4;
                rgba[idx] = 250;
                rgba[idx + 1] = 204;
                rgba[idx + 2] = 21;
                rgba[idx + 3] = 255;
            }
        }
    }
    draw_hud_label(&mut rgba, width, height, 6, y0 + wf_h + 4, text);
    rgba
}

struct NativeApp {
    session: StudioSession,
    window: Option<Arc<Window>>,
    gpu: Option<SharedGpu>,
    cpu_fallback: Option<CpuRasterizer>,
    dragging: bool,
    cursor_x: f64,
    cursor_y: f64,
    last_tick: Instant,
    dirty: bool,
    win_width: u32,
    win_height: u32,
}

impl NativeApp {
    fn new(args: Args) -> Result<Self> {
        let w = args.width;
        let h = args.height;
        let cpu_fallback = args.cpu_raster.then(|| CpuRasterizer::new(w, h));
        let session = StudioSession::new(args, false)?;
        Ok(Self {
            session,
            window: None,
            gpu: None,
            cpu_fallback,
            dragging: false,
            cursor_x: 0.0,
            cursor_y: 0.0,
            last_tick: Instant::now(),
            dirty: true,
            win_width: w,
            win_height: h,
        })
    }

    fn build_hud(&mut self) -> Vec<u8> {
        let w = self.session.args.width;
        let h = self.session.args.height;
        let total = self.session.total_frames();
        let shot_marks: Vec<f32> = self
            .session
            .rt
            .info
            .shots
            .iter()
            .skip(1)
            .map(|s| s.first as f32 / total.max(1) as f32)
            .collect();
        let mut hud = draw_timeline_hud_overlay(
            w,
            h,
            self.session.frame as f32 / total.max(1) as f32,
            &self.session.waveform_peaks,
            &shot_marks,
            &self.session.status_text(),
        );
        if let Some(ref err) = self.session.reload_error
            && let Some(banner) = render_error_banner_rgba(
                w,
                h,
                err,
                &mut self.session.overlay_assets,
                &self.session.registry,
            )
        {
            for (dst, src) in hud
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(banner.as_chunks::<4>().0.iter())
            {
                if src[3] > 0 {
                    let a = src[3] as f32 / 255.0;
                    let inv = if a > 1e-4 { 1.0 / a } else { 0.0 };
                    dst[0] = (src[0] as f32 * inv).clamp(0.0, 255.0) as u8;
                    dst[1] = (src[1] as f32 * inv).clamp(0.0, 255.0) as u8;
                    dst[2] = (src[2] as f32 * inv).clamp(0.0, 255.0) as u8;
                    dst[3] = src[3];
                }
            }
        }
        hud
    }

    fn render_frame(&mut self) {
        let w = self.session.args.width;
        let h = self.session.args.height;
        let pass = self.session.current_pass();
        let guides = self.session.guides;
        let hud = self.build_hud();

        let Some(ref mut gpu) = self.gpu else {
            return;
        };

        let use_cpu = self.cpu_fallback.is_some();
        let is_transition = self
            .session
            .transition_for_frame(self.session.frame, pass)
            .is_some();

        // Zero-copy GPU path: single `wgpu::Device`, zero CPU readback.
        if self.session.reload_error.is_none() && !use_cpu && !is_transition {
            let prep = (|| -> Result<_> {
                self.session.rt.evaluate_frame(self.session.frame, pass)?;
                let u = self
                    .session
                    .rt
                    .scene_data()
                    .build_uniforms_ext(w, h, pass, guides, None)?;
                let ov = if matches!(pass, RenderPass::Guide | RenderPass::Clean)
                    && self.session.rt.has_overlay()
                {
                    self.session
                        .rt
                        .render_overlay_for_frame(self.session.frame, w, h, Some(u))?
                } else {
                    None
                };
                {
                    let sd = self.session.rt.scene_data();
                    gpu.renderer.configure_passes(&[pass]);
                    gpu.renderer.upload_frame(
                        &self.session.registry,
                        &sd.triangles,
                        &sd.instances,
                    )?;
                }
                if let Some(ref pm) = ov {
                    gpu.renderer.upload_overlay(pm.data());
                } else {
                    gpu.renderer.clear_overlay();
                }
                Ok(u)
            })();
            match prep {
                Ok(u) => match gpu.renderer.render_to_texture(&u, None) {
                    Ok(view) => {
                        let _ = gpu.presenter.present(view, &hud, w, h);
                        self.dirty = false;
                        return;
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        self.session.error_line = crate::session::parse_error_line(&msg);
                        self.session.reload_error = Some(msg);
                    }
                },
                Err(err) => {
                    let msg = format!("{err:#}");
                    self.session.error_line = crate::session::parse_error_line(&msg);
                    self.session.reload_error = Some(msg);
                }
            }
        }

        // Fallback path: error overlay retention, shot transitions, or explicit `--cpu-raster`.
        if self.session.reload_error.is_none() {
            if let Some(cpu) = self.cpu_fallback.take() {
                let mut backend = PreviewBackend::from_cpu(cpu);
                if let Ok(buf) =
                    self.session
                        .render_frame_rgba(&mut backend, self.session.frame, pass, guides)
                {
                    self.session.last_rgba = buf;
                }
                self.cpu_fallback = backend.into_cpu();
            } else if is_transition {
                let mut backend = PreviewBackend::open(w, h, self.session.args.software, false);
                if let Ok(buf) =
                    self.session
                        .render_frame_rgba(&mut backend, self.session.frame, pass, guides)
                {
                    self.session.last_rgba = buf;
                }
            }
            SharedGpu::upload_tex(
                &gpu.presenter.queue,
                &gpu.presenter.fallback_tex,
                w,
                h,
                &self.session.last_rgba,
            );
        }
        let _ = gpu
            .presenter
            .present(&gpu.presenter.fallback_view, &hud, w, h);
        self.dirty = false;
    }

    fn export_current_png(&mut self) {
        let w = self.session.args.width;
        let h = self.session.args.height;
        let pass = self.session.current_pass();
        let guides = self.session.guides;
        if let Some(cpu) = self.cpu_fallback.take() {
            let mut backend = PreviewBackend::from_cpu(cpu);
            if let Ok(rgba) = self.session.render_current_rgba(&mut backend) {
                let _ = self.session.export_png(&rgba);
            }
            self.cpu_fallback = backend.into_cpu();
            return;
        }
        let Some(ref mut gpu) = self.gpu else {
            return;
        };
        let res = (|| -> Result<Vec<u8>> {
            self.session.rt.evaluate_frame(self.session.frame, pass)?;
            let u = self
                .session
                .rt
                .scene_data()
                .build_uniforms_ext(w, h, pass, guides, None)?;
            {
                let sd = self.session.rt.scene_data();
                gpu.renderer.configure_passes(&[pass]);
                gpu.renderer
                    .upload_frame(&self.session.registry, &sd.triangles, &sd.instances)?;
            }
            let mut sink = OneShotCollector {
                buf: None,
                cap: (w * h * 4) as usize,
            };
            gpu.renderer.submit_pass_with_post(
                FrameTag {
                    frame_idx: self.session.frame,
                    pass_idx: 0,
                    shot_num: 1,
                    lens_mm: 35.0,
                },
                &u,
                None,
                &mut sink,
            )?;
            gpu.renderer.flush(&mut sink)?;
            Ok(sink.buf.unwrap_or_else(|| vec![0u8; (w * h * 4) as usize]))
        })();
        if let Ok(rgba) = res {
            self.session.last_rgba = rgba.clone();
            let _ = self.session.export_png(&rgba);
        }
    }

    fn scrub_to_cursor(&mut self) {
        let total = self.session.total_frames();
        let frac = (self.cursor_x / self.win_width.max(1) as f64).clamp(0.0, 1.0);
        self.session.frame = ((frac * (total - 1) as f64).round() as usize).min(total - 1);
        self.dirty = true;
    }
}

impl ApplicationHandler for NativeApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(format!("mg-studio — {}", self.session.args.scene.display()))
            .with_inner_size(LogicalSize::new(
                self.session.args.width,
                self.session.args.height,
            ))
            .with_resizable(true);
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        let gpu = SharedGpu::new(
            Arc::clone(&window),
            self.session.args.width,
            self.session.args.height,
            self.session.args.software,
        )
        .expect("init shared wgpu device/surface");
        self.session.backend_label = gpu.renderer.adapter_info().name.clone();
        self.window = Some(window);
        self.gpu = Some(gpu);
        self.dirty = true;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                self.win_width = size.width.max(1);
                self.win_height = size.height.max(1);
                if let Some(ref mut gpu) = self.gpu {
                    gpu.resize(size.width, size.height);
                }
                self.dirty = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor_x = position.x;
                self.cursor_y = position.y;
                if self.dragging {
                    self.scrub_to_cursor();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let bar_h =
                    timeline_bar_height(!self.session.waveform_peaks.is_empty(), self.win_height);
                if self.cursor_y >= (self.win_height.saturating_sub(bar_h)) as f64 {
                    self.dragging = true;
                    self.session.playing = false;
                    self.scrub_to_cursor();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                self.dragging = false;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Space) => {
                        let _ = self.session.apply_command(StudioCommand::SetPlaying {
                            playing: !self.session.playing,
                        });
                        self.last_tick = Instant::now();
                        self.dirty = true;
                    }
                    Key::Named(NamedKey::Escape) => event_loop.exit(),
                    Key::Named(NamedKey::ArrowRight) => {
                        let _ = self.session.apply_command(StudioCommand::Step { delta: 1 });
                        self.dirty = true;
                    }
                    Key::Named(NamedKey::ArrowLeft) => {
                        let _ = self
                            .session
                            .apply_command(StudioCommand::Step { delta: -1 });
                        self.dirty = true;
                    }
                    Key::Character("[") => {
                        let _ = self
                            .session
                            .apply_command(StudioCommand::JumpShot { delta: -1 });
                        self.dirty = true;
                    }
                    Key::Character("]") => {
                        let _ = self
                            .session
                            .apply_command(StudioCommand::JumpShot { delta: 1 });
                        self.dirty = true;
                    }
                    Key::Character("g") | Key::Character("G") => {
                        let _ = self.session.apply_command(StudioCommand::SetGuides {
                            guides: !self.session.guides,
                        });
                        self.dirty = true;
                    }
                    Key::Character("e") | Key::Character("E") => {
                        self.export_current_png();
                    }
                    Key::Character("r") | Key::Character("R") => {
                        let _ = self.session.apply_command(StudioCommand::ExportMp4);
                    }
                    Key::Character(c) if c.len() == 1 => {
                        let b = c.as_bytes()[0];
                        if (b'1'..=b'7').contains(&b) {
                            let pass = PASSES[(b - b'1') as usize].as_str().to_string();
                            let _ = self.session.apply_command(StudioCommand::SetPass { pass });
                            self.dirty = true;
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_frame();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if self.session.poll_hot_reload() {
            self.dirty = true;
        }
        let _ = self.session.poll_export_status();
        if self.session.playing {
            let step = Duration::from_secs_f64(1.0 / self.session.fps() as f64);
            if self.last_tick.elapsed() >= step {
                self.last_tick = Instant::now();
                let total = self.session.total_frames();
                self.session.frame = (self.session.frame + 1) % total;
                self.dirty = true;
            }
        }
        if self.dirty
            && let Some(ref w) = self.window
        {
            w.request_redraw();
        }
    }
}

pub fn run_native(args: Args) -> Result<()> {
    let event_loop = EventLoop::new().context("failed to create winit event loop")?;
    let mut app = NativeApp::new(args)?;
    event_loop
        .run_app(&mut app)
        .context("mg-studio event loop failed")?;
    Ok(())
}
