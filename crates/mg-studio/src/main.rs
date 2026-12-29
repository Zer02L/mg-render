//! `mg-studio` — interactive native live-preview window for `mg-render` Luau scenes.
//!
//! Features:
//! - Real-time playback (`Space`), single-frame stepping (`Left`/`Right`), shot jump (`[`/`]`),
//!   timeline scrubbing by clicking/dragging the bottom bar.
//! - Pass switcher (`1`..`7`: guide, wire, depth, matte, normal, edge, clean) + guides toggle (`G`).
//! - Hot-reload on scene file / sibling `.luau`/`.glb`/`.srt`/`.vtt` changes (polls every 150 ms).
//!   Syntax or runtime errors display an inline overlay while preserving the last valid frame.
//! - Export current frame PNG (`E`).

use anyhow::{Context, Result};
use clap::Parser;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use mg_render::assets::AssetRegistry;
use mg_render::cpu_raster::CpuRasterizer;
use mg_render::gpu::{FrameConsumer, FrameTag, HeadlessRenderer};
use mg_render::inspect::{draw_hud_label, write_png_rgba};
use mg_render::lua_rt::{SceneRuntime, SceneVars, parse_scene_vars};
use mg_render::overlay::{OverlayAssets, composite_pixmap_over_rgba, layout::render_overlay_doc};
use mg_render::scene::{RenderPass, blend_transition_rgba};

#[derive(Parser, Debug)]
#[command(
    name = "mg-studio",
    version,
    about = "Interactive live-preview with hot-reload for mg-render Luau scenes"
)]
struct Args {
    /// Path to a `.luau` scene file.
    scene: PathBuf,
    #[arg(long, default_value_t = 960)]
    width: u32,
    #[arg(long, default_value_t = 540)]
    height: u32,
    #[arg(long)]
    assets_dir: Option<PathBuf>,
    #[arg(long)]
    software: bool,
    #[arg(long)]
    cpu_raster: bool,
    /// Repeatable typed scene variable overrides (`--set key=value`).
    #[arg(long = "set")]
    vars: Vec<String>,
}

const BLIT_WGSL: &str = r#"
@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> @builtin(position) vec4<f32> {
    let x = f32((idx << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(idx & 2u) * -2.0 + 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}

@group(0) @binding(0) var frame_tex: texture_2d<f32>;
@group(0) @binding(1) var frame_smp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dim = vec2<f32>(textureDimensions(frame_tex));
    let uv = clamp(pos.xy / dim, vec2<f32>(0.0), vec2<f32>(1.0));
    return textureSample(frame_tex, frame_smp, uv);
}
"#;

const PASSES: [RenderPass; 7] = [
    RenderPass::Guide,
    RenderPass::Wire,
    RenderPass::Depth,
    RenderPass::Matte,
    RenderPass::Normal,
    RenderPass::Edge,
    RenderPass::Clean,
];

struct SingleCollector {
    buf: Option<Vec<u8>>,
    cap: usize,
}

impl FrameConsumer for SingleCollector {
    fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
        Vec::with_capacity(self.cap)
    }

    fn on_frame(&mut self, _tag: FrameTag, buf: Vec<u8>) -> Result<()> {
        self.buf = Some(buf);
        Ok(())
    }
}

enum PreviewBackend {
    Gpu(Box<HeadlessRenderer>),
    Cpu(Box<CpuRasterizer>),
}

impl PreviewBackend {
    fn open(width: u32, height: u32, software: bool, cpu_raster: bool) -> Self {
        if cpu_raster {
            return Self::Cpu(Box::new(CpuRasterizer::new(width, height)));
        }
        match HeadlessRenderer::new_ext(width, height, software, 4, false) {
            Ok(g) => Self::Gpu(Box::new(g)),
            Err(e) => {
                eprintln!("warning: GPU init failed ({e:#}); using CPU rasterizer");
                Self::Cpu(Box::new(CpuRasterizer::new(width, height)))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_one(
        &mut self,
        pass: RenderPass,
        u: &mg_render::scene::CameraUniforms,
        tris: &[mg_render::scene::Triangle],
        insts: &[mg_render::scene::SceneInstance],
        reg: &Arc<AssetRegistry>,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>> {
        match self {
            Self::Gpu(g) => {
                g.configure_passes(&[pass]);
                g.upload_frame(reg, tris, insts)?;
                let mut sink = SingleCollector {
                    buf: None,
                    cap: (width * height * 4) as usize,
                };
                g.submit_pass_with_post(
                    FrameTag {
                        frame_idx: 0,
                        pass_idx: 0,
                        shot_num: 1,
                        lens_mm: 35.0,
                    },
                    u,
                    None,
                    &mut sink,
                )?;
                g.flush(&mut sink)?;
                Ok(sink
                    .buf
                    .unwrap_or_else(|| vec![0u8; (width * height * 4) as usize]))
            }
            Self::Cpu(c) => {
                let mut buf = vec![0u8; (width * height * 4) as usize];
                c.render_into(u, tris, insts, reg, &mut buf);
                Ok(buf)
            }
        }
    }
}

struct FileWatcher {
    root: PathBuf,
    scene: PathBuf,
    extra_deps: Vec<PathBuf>,
    mtimes: HashMap<PathBuf, SystemTime>,
    last_poll: Instant,
}

impl FileWatcher {
    fn new(scene: PathBuf, extra_deps: Vec<PathBuf>) -> Self {
        let root = scene
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut w = Self {
            root,
            scene,
            extra_deps,
            mtimes: HashMap::new(),
            last_poll: Instant::now(),
        };
        let _ = w.snapshot();
        w
    }

    fn set_extra_deps(&mut self, deps: Vec<PathBuf>) {
        self.extra_deps = deps;
        let _ = self.snapshot();
    }

    fn walk_dir(dir: &Path, depth: usize, map: &mut HashMap<PathBuf, SystemTime>) {
        if depth > 8 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name();
            let name_s = name.to_string_lossy();
            if p.is_dir() {
                if matches!(
                    name_s.as_ref(),
                    ".git" | "target" | "renders" | "node_modules"
                ) {
                    continue;
                }
                Self::walk_dir(&p, depth + 1, map);
                continue;
            }
            let ext = p
                .extension()
                .and_then(|x| x.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if matches!(
                ext.as_str(),
                "luau" | "wgsl" | "glb" | "srt" | "vtt" | "json" | "svg" | "png" | "wav" | "mp3"
            ) && let Ok(m) = e.metadata().and_then(|m| m.modified())
            {
                map.insert(p, m);
            }
        }
    }

    fn snapshot(&mut self) -> HashMap<PathBuf, SystemTime> {
        let mut map = HashMap::new();
        if let Ok(m) = std::fs::metadata(&self.scene).and_then(|m| m.modified()) {
            map.insert(self.scene.clone(), m);
        }
        Self::walk_dir(&self.root, 0, &mut map);
        for dep in &self.extra_deps {
            if let Ok(m) = std::fs::metadata(dep).and_then(|m| m.modified()) {
                map.insert(dep.clone(), m);
            }
        }
        self.mtimes = map.clone();
        map
    }

    fn poll_changed(&mut self) -> bool {
        if self.last_poll.elapsed() < Duration::from_millis(150) {
            return false;
        }
        self.last_poll = Instant::now();
        let prev = self.mtimes.clone();
        let next = self.snapshot();
        prev != next
    }
}

struct PresentGpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    tex: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

impl PresentGpu {
    fn new(window: Arc<Window>, width: u32, height: u32) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window)?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("no compatible GPU adapter for mg-studio window")?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;

        let caps = surface.get_capabilities(&adapter);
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
        surface.configure(&device, &config);

        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("studio_frame_tex"),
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
        });
        let tex_view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("studio_blit_wgsl"),
            source: wgpu::ShaderSource::Wgsl(BLIT_WGSL.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("studio_blit_bg"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&tex_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("studio_blit_pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("studio_blit_pipe"),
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
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            tex,
            bind_group,
        })
    }

    fn upload_and_present(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.tex,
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

        let output = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            _ => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
        };
        let view = output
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
                    view: &view,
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
        self.queue.submit(Some(enc.finish()));
        self.queue.present(output);
        Ok(())
    }
}

struct StudioApp {
    args: Args,
    window: Option<Arc<Window>>,
    present: Option<PresentGpu>,
    backend: PreviewBackend,
    rt: SceneRuntime,
    registry: Arc<AssetRegistry>,
    watcher: FileWatcher,
    frame: usize,
    pass_idx: usize,
    playing: bool,
    guides: bool,
    dragging: bool,
    cursor_x: f64,
    cursor_y: f64,
    last_tick: Instant,
    last_rgba: Vec<u8>,
    reload_error: Option<String>,
    dirty: bool,
    overlay_assets: OverlayAssets,
    vars: SceneVars,
    waveform_peaks: Vec<f32>,
    audio_lufs: Option<f64>,
}

fn compute_studio_audio_preview(
    rt: &SceneRuntime,
    registry: &AssetRegistry,
    width: u32,
) -> (Vec<f32>, Option<f64>) {
    if rt.audio_clips.is_empty() || width == 0 {
        return (Vec::new(), None);
    }
    let fps = rt.info.fps.max(1) as f64;
    let dur_sec = rt.info.total_frames as f64 / fps;
    if dur_sec > 120.0 {
        return (Vec::new(), None);
    }
    let total_samples = (dur_sec * mg_render::audio_mix::MIX_SAMPLE_RATE as f64).round() as usize;
    if total_samples == 0 {
        return (Vec::new(), None);
    }
    let ff = mg_render::video::find_ffmpeg_ffprobe().map(|(f, _)| f).ok();
    let Ok((samples, audit)) = mg_render::audio_mix::mix_audio_clips_with_master(
        &rt.audio_clips,
        registry,
        total_samples,
        ff.as_deref(),
        rt.audio_master.as_ref(),
    ) else {
        return (Vec::new(), None);
    };
    let cols = width as usize;
    let mut peaks = Vec::with_capacity(cols);
    for x in 0..cols {
        let s0 = x * samples.len() / cols;
        let s1 = ((x + 1) * samples.len() / cols)
            .max(s0 + 1)
            .min(samples.len());
        let mut pk = 0.0f32;
        for &[l, r] in &samples[s0..s1] {
            let a = l.abs().max(r.abs());
            if a > pk {
                pk = a;
            }
        }
        peaks.push(pk.clamp(0.0, 1.0));
    }
    let lufs = audit.map(|a| a.integrated_lufs).filter(|v| *v > -119.0);
    (peaks, lufs)
}

impl StudioApp {
    fn new(args: Args) -> Result<Self> {
        let vars = parse_scene_vars(&args.vars)?;
        let rt = SceneRuntime::load_file_with_assets_and_vars(
            &args.scene,
            args.assets_dir.as_deref(),
            &vars,
        )?;
        let registry = rt.asset_registry();
        let (waveform_peaks, audio_lufs) = compute_studio_audio_preview(&rt, &registry, args.width);
        let backend = PreviewBackend::open(args.width, args.height, args.software, args.cpu_raster);
        let watcher = FileWatcher::new(args.scene.clone(), registry.dependency_paths());
        Ok(Self {
            last_rgba: vec![0u8; (args.width * args.height * 4) as usize],
            args,
            window: None,
            present: None,
            backend,
            rt,
            registry,
            watcher,
            frame: 0,
            pass_idx: 0,
            playing: true,
            guides: false,
            dragging: false,
            cursor_x: 0.0,
            cursor_y: 0.0,
            last_tick: Instant::now(),
            reload_error: None,
            dirty: true,
            overlay_assets: OverlayAssets::default(),
            vars,
            waveform_peaks,
            audio_lufs,
        })
    }

    fn try_reload(&mut self) {
        match SceneRuntime::load_file_with_assets_and_vars(
            &self.args.scene,
            self.args.assets_dir.as_deref(),
            &self.vars,
        ) {
            Ok(new_rt) => {
                self.registry = new_rt.asset_registry();
                self.watcher
                    .set_extra_deps(self.registry.dependency_paths());
                let (wf, lufs) =
                    compute_studio_audio_preview(&new_rt, &self.registry, self.args.width);
                self.waveform_peaks = wf;
                self.audio_lufs = lufs;
                self.rt = new_rt;
                self.frame = self.frame.min(self.rt.info.total_frames.saturating_sub(1));
                self.reload_error = None;
                self.dirty = true;
                eprintln!("[mg-studio] reloaded {}", self.args.scene.display());
            }
            Err(err) => {
                let msg = format!("{err:#}");
                eprintln!("[mg-studio] reload error: {msg}");
                self.reload_error = Some(msg);
                self.dirty = true;
            }
        }
    }

    fn render_frame(&mut self) {
        let w = self.args.width;
        let h = self.args.height;
        let pass = PASSES[self.pass_idx];

        if self.reload_error.is_none() {
            let res = (|| -> Result<Vec<u8>> {
                let (shot_num, _) = self.rt.evaluate_frame(self.frame, pass)?;
                let base_u =
                    self.rt
                        .scene_data()
                        .build_uniforms_ext(w, h, pass, self.guides, None)?;
                let mut rgba = {
                    let sd = self.rt.scene_data();
                    self.backend.render_one(
                        pass,
                        &base_u,
                        &sd.triangles,
                        &sd.instances,
                        &self.registry,
                        w,
                        h,
                    )?
                };
                if pass == RenderPass::Guide {
                    let tr_opt = {
                        let (shot, local) = self.rt.shot_for_frame(self.frame)?;
                        if shot.shot >= 2
                            && let Some(ref tr) = shot.transition
                            && local < tr.frames
                        {
                            Some((shot.shot, local, tr.kind, tr.frames))
                        } else {
                            None
                        }
                    };
                    if let Some((sn, local, kind, tr_frames)) = tr_opt {
                        let prev_f = self.rt.shot_info(sn - 1).end_exclusive - 1;
                        self.rt.evaluate_frame(prev_f, RenderPass::Guide)?;
                        let pu = self.rt.scene_data().build_uniforms_ext(
                            w,
                            h,
                            RenderPass::Guide,
                            self.guides,
                            None,
                        )?;
                        let prev_buf = {
                            let sd = self.rt.scene_data();
                            self.backend.render_one(
                                RenderPass::Guide,
                                &pu,
                                &sd.triangles,
                                &sd.instances,
                                &self.registry,
                                w,
                                h,
                            )?
                        };
                        let t = (local + 1) as f32 / (tr_frames + 1) as f32;
                        rgba = blend_transition_rgba(kind, &prev_buf, &rgba, w, h, t);
                    }
                }
                if matches!(pass, RenderPass::Guide | RenderPass::Clean)
                    && self.rt.has_overlay()
                    && let Some(ov) =
                        self.rt
                            .render_overlay_for_frame(self.frame, w, h, Some(base_u))?
                {
                    composite_pixmap_over_rgba(&mut rgba, w, h, &ov);
                }
                let _ = shot_num;
                Ok(rgba)
            })();
            match res {
                Ok(buf) => self.last_rgba = buf,
                Err(err) => {
                    let msg = format!("{err:#}");
                    self.reload_error = Some(msg);
                }
            }
        }

        let mut display = self.last_rgba.clone();
        let total = self.rt.info.total_frames.max(1);
        let shot_num = self
            .rt
            .shot_for_frame(self.frame.min(total - 1))
            .map(|(s, _)| s.shot)
            .unwrap_or(1);
        let tc = self.frame as f64 / self.rt.info.fps.max(1) as f64;
        let beat_tag = self
            .rt
            .info
            .beat_grid
            .map(|bg| {
                let b = bg.beat_at_frame(self.frame, self.rt.info.fps);
                let bi = b.floor() as i64;
                let bpb = bg.beats_per_bar.max(1) as i64;
                let bar = bi.div_euclid(bpb) + 1;
                let in_bar = bi.rem_euclid(bpb) + 1;
                format!(" | B{bar}:{in_bar}")
            })
            .unwrap_or_default();
        let lufs_tag = self
            .audio_lufs
            .map(|l| format!(" | {l:.1}LUFS"))
            .unwrap_or_default();
        let status = format!(
            "{} | S{shot_num:02} F{:04}/{total:04} ({tc:.2}s){beat_tag}{lufs_tag} | {} | {} | [Space]play [1-7]pass [G]guides [E]png [R]mp4",
            if self.playing { "PLAY" } else { "PAUSE" },
            self.frame,
            pass.as_str(),
            if self.reload_error.is_some() {
                "ERR"
            } else {
                "OK"
            },
        );
        let shot_marks: Vec<f32> = self
            .rt
            .info
            .shots
            .iter()
            .skip(1)
            .map(|s| s.first as f32 / total.max(1) as f32)
            .collect();
        draw_timeline_hud(
            &mut display,
            w,
            h,
            self.frame as f32 / total.max(1) as f32,
            &self.waveform_peaks,
            &shot_marks,
            &status,
        );
        if let Some(ref err) = self.reload_error {
            draw_error_banner(
                &mut display,
                w,
                h,
                err,
                &mut self.overlay_assets,
                &self.registry,
            );
        }
        if let Some(ref mut p) = self.present {
            let _ = p.upload_and_present(w, h, &display);
        }
        self.dirty = false;
    }

    fn scrub_to_cursor(&mut self) {
        let total = self.rt.info.total_frames.max(1);
        let frac = (self.cursor_x / self.args.width.max(1) as f64).clamp(0.0, 1.0);
        self.frame = ((frac * (total - 1) as f64).round() as usize).min(total - 1);
        self.dirty = true;
    }
}

fn draw_timeline_hud(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    progress: f32,
    waveform: &[f32],
    shot_marks: &[f32],
    text: &str,
) {
    let wf_h = if waveform.is_empty() { 0u32 } else { 18u32 };
    let bar_h = (30u32 + wf_h).min(height);
    let y0 = height - bar_h;
    for y in y0..height {
        for x in 0..width {
            let idx = (y as usize * width as usize + x as usize) * 4;
            rgba[idx] /= 4;
            rgba[idx + 1] /= 4;
            rgba[idx + 2] /= 4;
            rgba[idx + 3] = 255;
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
    draw_hud_label(rgba, width, height, 6, y0 + wf_h + 4, text);
}

fn draw_error_banner(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    err: &str,
    assets: &mut OverlayAssets,
    registry: &AssetRegistry,
) {
    use mg_render::overlay::layout::{Align, OverlayDoc, OverlayNode, PanelStyle};
    use mg_render::overlay::text::TextStyle;
    let doc = OverlayDoc {
        nodes: vec![OverlayNode::Panel {
            style: PanelStyle {
                x: Some(16.0),
                y: Some(16.0),
                w: Some((width as f32 - 32.0).max(100.0)),
                pad: 14.0,
                radius: 8.0,
                bg: Some([127, 29, 29, 225]),
                border: Some([248, 113, 113, 255]),
                border_width: 2.0,
                align: Align::Start,
                ..PanelStyle::default()
            },
            children: vec![OverlayNode::Text {
                content: err.lines().take(6).collect::<Vec<_>>().join("\n"),
                font: None,
                style: TextStyle {
                    size: 16.0,
                    color: [255, 240, 240, 255],
                    max_width: Some((width as f32 - 64.0).max(100.0)),
                    ..TextStyle::default()
                },
                x: None,
                y: None,
                w: Some((width as f32 - 64.0).max(100.0)),
            }],
        }],
    };
    if let Ok(pm) = render_overlay_doc(&doc, width, height, 0.0, assets, registry) {
        composite_pixmap_over_rgba(rgba, width, height, &pm);
    }
}

impl ApplicationHandler for StudioApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title(format!("mg-studio — {}", self.args.scene.display()))
            .with_inner_size(LogicalSize::new(self.args.width, self.args.height))
            .with_resizable(false);
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        let present = PresentGpu::new(Arc::clone(&window), self.args.width, self.args.height)
            .expect("init wgpu surface");
        self.window = Some(window);
        self.present = Some(present);
        self.dirty = true;
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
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
                if self.cursor_y >= (self.args.height.saturating_sub(36)) as f64 {
                    self.dragging = true;
                    self.playing = false;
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
                let total = self.rt.info.total_frames.max(1);
                match event.logical_key.as_ref() {
                    Key::Named(NamedKey::Space) => {
                        self.playing = !self.playing;
                        self.last_tick = Instant::now();
                        self.dirty = true;
                    }
                    Key::Named(NamedKey::Escape) => event_loop.exit(),
                    Key::Named(NamedKey::ArrowRight) => {
                        self.playing = false;
                        self.frame = (self.frame + 1) % total;
                        self.dirty = true;
                    }
                    Key::Named(NamedKey::ArrowLeft) => {
                        self.playing = false;
                        self.frame = self.frame.checked_sub(1).unwrap_or(total - 1);
                        self.dirty = true;
                    }
                    Key::Character("[") => {
                        if let Ok((s, _)) = self.rt.shot_for_frame(self.frame) {
                            let prev = s.shot.saturating_sub(1).max(1);
                            self.frame = self.rt.shot_info(prev).first;
                            self.dirty = true;
                        }
                    }
                    Key::Character("]") => {
                        if let Ok((s, _)) = self.rt.shot_for_frame(self.frame) {
                            let next = (s.shot + 1).min(self.rt.info.shots.len());
                            self.frame = self.rt.shot_info(next).first;
                            self.dirty = true;
                        }
                    }
                    Key::Character("g") | Key::Character("G") => {
                        self.guides = !self.guides;
                        self.dirty = true;
                    }
                    Key::Character("e") | Key::Character("E") => {
                        let stem = self
                            .args
                            .scene
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("frame");
                        let out =
                            PathBuf::from("renders").join(format!("{stem}-f{:04}.png", self.frame));
                        if write_png_rgba(&out, self.args.width, self.args.height, &self.last_rgba)
                            .is_ok()
                        {
                            eprintln!("[mg-studio] saved {}", out.display());
                        }
                    }
                    Key::Character("r") | Key::Character("R") => {
                        let stem = self
                            .args
                            .scene
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("scene");
                        let out = PathBuf::from("renders").join(format!("{stem}-studio.mp4"));
                        let scene = self.args.scene.clone();
                        let width = self.args.width;
                        let height = self.args.height;
                        let vars = self.args.vars.clone();
                        eprintln!("[mg-studio] exporting {} ...", out.display());
                        std::thread::spawn(move || {
                            let mut cmd = std::process::Command::new("mg-render");
                            cmd.arg("render")
                                .arg(&scene)
                                .args([
                                    "--width",
                                    &width.to_string(),
                                    "--height",
                                    &height.to_string(),
                                    "--force",
                                    "--out",
                                ])
                                .arg(&out);
                            for kv in &vars {
                                cmd.args(["--set", kv]);
                            }
                            match cmd.status() {
                                Ok(st) if st.success() => {
                                    eprintln!("[mg-studio] exported {}", out.display());
                                }
                                Ok(st) => {
                                    eprintln!("[mg-studio] export failed (exit {st})");
                                }
                                Err(e) => {
                                    eprintln!("[mg-studio] failed to run mg-render: {e}");
                                }
                            }
                        });
                    }
                    Key::Character(c) if c.len() == 1 => {
                        let b = c.as_bytes()[0];
                        if (b'1'..=b'7').contains(&b) {
                            self.pass_idx = (b - b'1') as usize;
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
        if self.watcher.poll_changed() {
            self.try_reload();
        }
        if self.playing {
            let step = Duration::from_secs_f64(1.0 / self.rt.info.fps.max(1) as f64);
            if self.last_tick.elapsed() >= step {
                self.last_tick = Instant::now();
                let total = self.rt.info.total_frames.max(1);
                self.frame = (self.frame + 1) % total;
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

fn main() -> Result<()> {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISABLE_MANGOHUD").is_none() {
        // SAFETY: single-threaded startup before windowing/Vulkan init.
        unsafe {
            std::env::set_var("DISABLE_MANGOHUD", "1");
        }
    }
    let args = Args::parse();
    let event_loop = EventLoop::new().context("failed to create winit event loop")?;
    let mut app = StudioApp::new(args)?;
    event_loop
        .run_app(&mut app)
        .context("mg-studio event loop failed")?;
    Ok(())
}
