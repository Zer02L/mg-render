mod cli;
mod cpu_raster;
mod gpu;
mod inspect;
mod lua_rt;
mod scene;
mod sha256;
mod video;

use anyhow::{Context, Result, bail};
use clap::Parser;
use crossbeam_channel::bounded;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::cli::{Cli, Command, RenderArgs};
use crate::cpu_raster::CpuRasterizer;
use crate::gpu::{AdapterReport, GpuProbe, HeadlessRenderer, probe_gpu, validate_builtin_wgsl};
use crate::inspect::{ContactSheetCollector, CutStripCollector, write_png_rgba};
use crate::lua_rt::{PreparedFrame, SceneRuntime};
use crate::scene::{CameraUniforms, Triangle};
use crate::sha256::{sha256_bytes, sha256_file};
use crate::video::{FfmpegStatus, VideoProbeMeta, VideoWriter, probe_ffmpeg};

#[derive(Serialize)]
struct DoctorReport {
    gpu: GpuProbe,
    cpu_raster_available: bool,
    ffmpeg: FfmpegStatus,
    wgsl_valid: bool,
    wgsl_error: Option<String>,
    ready_for_png: bool,
    ready_for_video: bool,
}

#[derive(Serialize)]
struct SceneListEntry {
    name: String,
    path: String,
    size_bytes: u64,
}

#[derive(Serialize)]
struct ListReport {
    dir: String,
    exists: bool,
    scenes: Vec<SceneListEntry>,
}

#[derive(Serialize)]
struct RenderReport {
    ok: bool,
    scene: String,
    scene_sha256: String,
    pass: String,
    width: u32,
    height: u32,
    fps: u32,
    start_frame: usize,
    frame_count: usize,
    jobs: usize,
    guides: bool,
    zero_copy_readback: bool,
    encoder: Option<String>,
    adapter: AdapterReport,
    video_path: Option<String>,
    video_sha256: Option<String>,
    still_path: Option<String>,
    contact_sheet_path: Option<String>,
    cuts_path: Option<String>,
    manifest_path: Option<String>,
    video: Option<VideoProbeMeta>,
    elapsed_seconds: f64,
}

enum FrameRenderer {
    Gpu(HeadlessRenderer),
    Cpu(CpuRasterizer),
}

impl FrameRenderer {
    fn open(width: u32, height: u32, force_software: bool, force_cpu_raster: bool) -> Self {
        if force_cpu_raster {
            return Self::Cpu(CpuRasterizer::new(width, height));
        }
        match HeadlessRenderer::new(width, height, force_software) {
            Ok(gpu) => Self::Gpu(gpu),
            Err(err) => {
                eprintln!(
                    "warning: no Vulkan adapter available ({err:#}); falling back to built-in CPU rasterizer"
                );
                Self::Cpu(CpuRasterizer::new(width, height))
            }
        }
    }

    fn adapter_info(&self) -> &AdapterReport {
        match self {
            Self::Gpu(r) => r.adapter_info(),
            Self::Cpu(r) => r.adapter_info(),
        }
    }

    fn is_zero_copy_readback(&self) -> bool {
        match self {
            Self::Gpu(r) => r.is_zero_copy_readback(),
            Self::Cpu(r) => r.is_zero_copy_readback(),
        }
    }

    fn render_one(&mut self, uniforms: &CameraUniforms, triangles: &[Triangle]) -> Result<Vec<u8>> {
        match self {
            Self::Gpu(r) => r.render_one(uniforms, triangles),
            Self::Cpu(r) => r.render_one(uniforms, triangles),
        }
    }

    fn submit_frame<G, F>(
        &mut self,
        frame_idx: usize,
        uniforms: &CameraUniforms,
        triangles: &[Triangle],
        get_buf: G,
        on_frame: F,
    ) -> Result<()>
    where
        G: FnMut() -> Vec<u8>,
        F: FnMut(usize, Vec<u8>) -> Result<()>,
    {
        match self {
            Self::Gpu(r) => r.submit_frame(frame_idx, uniforms, triangles, get_buf, on_frame),
            Self::Cpu(r) => r.submit_frame(frame_idx, uniforms, triangles, get_buf, on_frame),
        }
    }

    fn flush<G, F>(&mut self, get_buf: G, on_frame: F) -> Result<()>
    where
        G: FnMut() -> Vec<u8>,
        F: FnMut(usize, Vec<u8>) -> Result<()>,
    {
        match self {
            Self::Gpu(r) => r.flush(get_buf, on_frame),
            Self::Cpu(r) => r.flush(get_buf, on_frame),
        }
    }
}

const STARTER_TEMPLATE: &str = r#"-- Minimal mg-render scene template.
-- Units: metres, Y up, right-handed. All durations are whole frames.
return {
    fps = 24,
    shots = {
        {
            name = "establish",
            frames = 48,
            stage = function(scene, beat)
                local t = ease_in_out(beat.u)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0)

                scene:group(SET)
                scene:box(vec(0, 1.0, -5), vec(6, 2, 1.2), 0x4b5c6b)

                scene:group(LEAD)
                local x = mix(-4.5, 4.5, t)
                local y = 0.7 + math.abs(math.sin(beat.shot_time * 4.5)) * 0.9
                scene:ball(vec(x, y, 0), 0.7, 0xff511b, 16)

                scene:camera(vec(0, 2.8, 10.5), vec(x * 0.35, 1.0, -0.5), 35)
            end,
        },
        {
            name = "close-track",
            frames = 48,
            stage = function(scene, beat)
                local t = ease_in_out(beat.u)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0)

                scene:group(SET)
                scene:box(vec(0, 1.0, -5), vec(6, 2, 1.2), 0x4b5c6b)

                scene:group(LEAD)
                local x = mix(4.5, 1.0, t)
                scene:ball(vec(x, 0.7, 0), 0.7, 0xff511b, 16)

                scene:camera(vec(x - 2.6, 1.1, 3.6), vec(x, 0.8, 0), 50)
            end,
        },
    },
}
"#;

fn main() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISABLE_MANGOHUD").is_none() {
        // SAFETY: Single-threaded process startup before CLI parsing, threads, or Vulkan init.
        unsafe {
            std::env::set_var("DISABLE_MANGOHUD", "1");
        }
    }

    if let Err(err) = run() {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Doctor(args) => cmd_doctor(args.json),
        Command::List(args) => cmd_list(&args.dir, args.json),
        Command::New(args) => cmd_new(&args.name, &args.dir),
        Command::Validate(args) => cmd_validate(&args.scene, args.json),
        Command::Info(args) => cmd_info(&args.scene, args.json),
        Command::Render(args) => cmd_render(args),
    }
}

fn cmd_doctor(json: bool) -> Result<()> {
    let wgsl_res = validate_builtin_wgsl();
    let gpu = probe_gpu();
    let ffmpeg = probe_ffmpeg();
    let cpu_raster_available = true;

    let report = DoctorReport {
        ready_for_png: wgsl_res.is_ok() && (gpu.available || cpu_raster_available),
        ready_for_video: wgsl_res.is_ok() && (gpu.available || cpu_raster_available) && ffmpeg.ok,
        wgsl_valid: wgsl_res.is_ok(),
        wgsl_error: wgsl_res.err().map(|e| format!("{e:#}")),
        gpu,
        cpu_raster_available,
        ffmpeg,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "wgsl:       {}",
            if report.wgsl_valid { "OK" } else { "ERROR" }
        );
        if let Some(ref e) = report.wgsl_error {
            println!("            {e}");
        }
        if let Some(ref a) = report.gpu.selected {
            println!(
                "gpu:        OK — {} ({}, {}{})",
                a.name,
                a.backend,
                a.device_type,
                if a.is_fallback { ", fallback" } else { "" }
            );
        } else {
            println!("gpu:        MISSING");
            if let Some(ref h) = report.gpu.hint {
                println!("            hint: {h}");
            }
        }
        println!("cpu_raster: OK (built-in fallback)");
        if report.ffmpeg.ok {
            println!(
                "ffmpeg:     OK — {}",
                report.ffmpeg.version.as_deref().unwrap_or("found")
            );
            if !report.ffmpeg.hw_encoders.is_empty() {
                println!("            hw encoders: {}", report.ffmpeg.hw_encoders.join(", "));
            }
        } else {
            println!(
                "ffmpeg:     INCOMPLETE (ffmpeg={}, ffprobe={}, libx264={})",
                report.ffmpeg.ffmpeg_path.is_some(),
                report.ffmpeg.ffprobe_path.is_some(),
                report.ffmpeg.has_libx264
            );
            if let Some(ref h) = report.ffmpeg.hint {
                println!("            hint: {h}");
            }
        }
        println!(
            "status:     png={}, video={}",
            report.ready_for_png, report.ready_for_video
        );
    }
    Ok(())
}

fn collect_luau_scenes(dir: &Path, out: &mut Vec<SceneListEntry>) -> Result<()> {
    for entry in std::fs::read_dir(dir)
        .with_context(|| format!("failed to read directory {}", dir.display()))?
    {
        let entry = entry?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            collect_luau_scenes(&path, out)?;
        } else if meta.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("luau")
        {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            out.push(SceneListEntry {
                name: stem,
                path: path.display().to_string(),
                size_bytes: meta.len(),
            });
        }
    }
    Ok(())
}

fn cmd_list(dir: &Path, json: bool) -> Result<()> {
    if !dir.exists() {
        let report = ListReport {
            dir: dir.display().to_string(),
            exists: false,
            scenes: Vec::new(),
        };
        if json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("no scenes found in {} (directory does not exist)", report.dir);
        }
        return Ok(());
    }

    let mut scenes = Vec::new();
    collect_luau_scenes(dir, &mut scenes)?;
    scenes.sort_by(|a, b| a.path.cmp(&b.path));

    let report = ListReport {
        dir: dir.display().to_string(),
        exists: true,
        scenes,
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.scenes.is_empty() {
        println!("no .luau scenes found in {}", report.dir);
    } else {
        for s in &report.scenes {
            println!("{:<24} {:>8} B  {}", s.name, s.size_bytes, s.path);
        }
    }
    Ok(())
}

fn cmd_new(name: &str, dir: &Path) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        bail!("scene name must use lowercase ASCII letters, digits, '-' or '_'");
    }
    std::fs::create_dir_all(dir)
        .with_context(|| format!("failed to create directory {}", dir.display()))?;
    let path = dir.join(format!("{name}.luau"));
    if path.exists() {
        bail!("file already exists: {}", path.display());
    }
    std::fs::write(&path, STARTER_TEMPLATE)
        .with_context(|| format!("failed to write {}", path.display()))?;
    println!("created {}", path.display());
    Ok(())
}

fn cmd_validate(scene_path: &Path, json: bool) -> Result<()> {
    let start = Instant::now();
    validate_builtin_wgsl()?;
    let mut rt = SceneRuntime::load_file(scene_path)?;
    let report = rt.validate(true, start)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "OK  {}  ({} fps, {} frames, {:.2}s, validated in {:.1} ms)",
            report.scene, report.fps, report.total_frames, report.duration_seconds, report.elapsed_ms
        );
        for s in &report.shots {
            println!(
                "  shot {:02} {:<16} {:4} frames  tris {}..{}  lens {:.0}..{:.0}mm",
                s.shot,
                s.name,
                s.frames,
                s.first_triangles,
                s.last_triangles,
                s.first_lens_mm,
                s.last_lens_mm
            );
        }
        for w in &report.warnings {
            println!("  warning: {w}");
        }
    }
    Ok(())
}

fn cmd_info(scene_path: &Path, json: bool) -> Result<()> {
    let rt = SceneRuntime::load_file(scene_path)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&rt.info)?);
    } else {
        println!(
            "{}  {} fps  {} frames  {:.3}s",
            rt.path, rt.info.fps, rt.info.total_frames, rt.info.duration_seconds
        );
        for s in &rt.info.shots {
            let cut_tag = if s.cut_in { "CUT" } else { "   " };
            println!(
                "  {:02} {}  [{:5}..{:5})  {:4}f  {:6.2}s  {}",
                s.shot, cut_tag, s.first, s.end_exclusive, s.frames, s.start_seconds, s.name
            );
        }
    }
    Ok(())
}

fn sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("render");
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!("{stem}.{suffix}"))
}

fn check_no_overwrite(paths: &[&Path], force: bool) -> Result<()> {
    if force {
        return Ok(());
    }
    let existing: Vec<String> = paths
        .iter()
        .filter(|p| p.exists())
        .map(|p| p.display().to_string())
        .collect();
    if !existing.is_empty() {
        bail!(
            "refusing to overwrite existing output file(s): {} (pass --force to overwrite or choose a different --out)",
            existing.join(", ")
        );
    }
    Ok(())
}

fn resolve_jobs(requested: Option<usize>, frame_count: usize) -> Result<usize> {
    if let Some(j) = requested {
        if j == 0 {
            bail!("--jobs must be >= 1");
        }
        return Ok(j.clamp(1, 32).min(frame_count.max(1)));
    }
    if frame_count < 30 {
        return Ok(1);
    }
    let n = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(2);
    Ok(n.clamp(2, 4).min(frame_count))
}

fn cmd_render(args: RenderArgs) -> Result<()> {
    let started = Instant::now();
    let scene_name = args.scene.display().to_string();
    let scene_source = std::fs::read_to_string(&args.scene)
        .with_context(|| format!("failed to read scene file {scene_name}"))?;
    let scene_sha256 = sha256_bytes(scene_source.as_bytes());
    let mut rt = SceneRuntime::load_source(&scene_name, &scene_source)?;
    let fps = rt.info.fps;
    let scene_stem = args
        .scene
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("scene");

    let width = args.width.unwrap_or(if args.draft { 960 } else { 1920 });
    let height = args.height.unwrap_or(if args.draft { 540 } else { 1080 });
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        bail!("invalid resolution {width}x{height} (expected 1..=4096)");
    }
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        bail!("resolution {width}x{height} must be even for yuv420p video encoding");
    }

    // Still mode: render a single PNG frame without FFmpeg.
    if let Some(still_frame) = args.still {
        let out_path = args.out.clone().unwrap_or_else(|| {
            PathBuf::from("renders").join(format!(
                "{scene_stem}-{}-f{still_frame:04}.png",
                args.pass.as_str()
            ))
        });
        check_no_overwrite(&[out_path.as_path()], args.force)?;

        rt.evaluate_frame(still_frame, args.pass)?;
        let uniforms = rt
            .scene_data()
            .build_uniforms_with_flags(width, height, args.pass, args.guides)?;

        let mut renderer = FrameRenderer::open(width, height, args.software, args.cpu_raster);
        let adapter = renderer.adapter_info().clone();
        let zero_copy = renderer.is_zero_copy_readback();

        let rgba = {
            let sd = rt.scene_data();
            renderer.render_one(&uniforms, &sd.triangles)?
        };
        write_png_rgba(&out_path, width, height, &rgba)?;

        let report = RenderReport {
            ok: true,
            scene: rt.path,
            scene_sha256,
            pass: args.pass.as_str().to_string(),
            width,
            height,
            fps,
            start_frame: still_frame,
            frame_count: 1,
            jobs: 1,
            guides: args.guides,
            zero_copy_readback: zero_copy,
            encoder: None,
            adapter,
            video_path: None,
            video_sha256: None,
            still_path: Some(out_path.display().to_string()),
            contact_sheet_path: None,
            cuts_path: None,
            manifest_path: None,
            video: None,
            elapsed_seconds: started.elapsed().as_secs_f64(),
        };
        emit_render_report(&report, args.json);
        return Ok(());
    }

    // Resolve frame range.
    let (start_frame, count, range_suffix) = if let Some(shot_num) = args.shot {
        if args.start.is_some() || args.frames.is_some() {
            bail!("specify either --shot or --start/--frames, not both");
        }
        if shot_num == 0 || shot_num > rt.info.shots.len() {
            bail!("--shot {shot_num} out of range 1..={}", rt.info.shots.len());
        }
        let s = &rt.info.shots[shot_num - 1];
        (s.first, s.frames, format!("-shot{shot_num:02}"))
    } else {
        let start = args.start.unwrap_or(0);
        if start >= rt.info.total_frames {
            bail!(
                "--start {start} outside film range 0..{}",
                rt.info.total_frames
            );
        }
        let remaining = rt.info.total_frames - start;
        let count = args.frames.unwrap_or(remaining);
        if count == 0 || count > remaining {
            bail!("--frames {count} outside remaining range 1..={remaining}");
        }
        let sfx = if start == 0 && count == rt.info.total_frames {
            String::new()
        } else {
            format!("-f{start}-{}", start + count - 1)
        };
        (start, count, sfx)
    };

    let effective_jobs = resolve_jobs(args.jobs, count)?;

    let base_out = args.out.clone().unwrap_or_else(|| {
        let draft_tag = if args.draft { "-draft" } else { "" };
        PathBuf::from("renders").join(format!(
            "{scene_stem}-{}{range_suffix}{draft_tag}.mp4",
            args.pass.as_str()
        ))
    });

    let want_sheet = args.contact_sheet || args.draft;
    let want_cuts = args.cuts;
    let want_video = !args.no_video;

    let cuts_all: Vec<(usize, usize, usize, usize)> = rt
        .info
        .shots
        .iter()
        .filter(|s| s.cut_in)
        .map(|s| (s.first - 1, s.shot - 1, s.first, s.shot))
        .collect();

    let sheet_out_path = sidecar_path(&base_out, "sheet.png");
    let cuts_out_path = sidecar_path(&base_out, "cuts.png");
    let manifest_path = sidecar_path(&base_out, "json");

    let mut cut_strip =
        want_cuts.then(|| CutStripCollector::new(start_frame, count, &cuts_all, width, height));
    let will_write_cuts = cut_strip.as_ref().is_some_and(CutStripCollector::has_cuts);

    // Check overwrite protection BEFORE launching renderer or ffmpeg.
    let mut guarded_paths: Vec<&Path> = vec![manifest_path.as_path()];
    if want_video {
        guarded_paths.push(base_out.as_path());
    }
    if want_sheet {
        guarded_paths.push(sheet_out_path.as_path());
    }
    if will_write_cuts {
        guarded_paths.push(cuts_out_path.as_path());
    }
    check_no_overwrite(&guarded_paths, args.force)?;

    let mut renderer = FrameRenderer::open(width, height, args.software, args.cpu_raster);
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();

    let mut sheet = want_sheet.then(|| ContactSheetCollector::new(start_frame, count, width, height));

    let writer = if want_video {
        Some(VideoWriter::spawn(
            &base_out,
            width,
            height,
            fps,
            count,
            args.draft,
            args.hw,
        )?)
    } else {
        None
    };
    let encoder_used = writer.as_ref().map(|w| w.encoder().to_string());

    let frame_bytes = (width as usize) * (height as usize) * 4;
    let local_buf: Rc<RefCell<Option<Vec<u8>>>> = Rc::new(RefCell::new(None));
    let meta_queue: Rc<RefCell<VecDeque<(usize, f32)>>> = Rc::new(RefCell::new(VecDeque::new()));

    let mut get_buf = || {
        if let Some(ref w) = writer {
            w.take_buffer()
        } else {
            local_buf
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Vec::with_capacity(frame_bytes))
        }
    };

    let mut on_frame = |frame_idx: usize, buf: Vec<u8>| -> Result<()> {
        let (shot_num, lens_mm) = meta_queue
            .borrow_mut()
            .pop_front()
            .unwrap_or((1, 35.0));
        if let Some(ref mut s) = sheet {
            s.capture(frame_idx, &buf, shot_num, fps, lens_mm)?;
        }
        if let Some(ref mut c) = cut_strip {
            c.capture(frame_idx, &buf)?;
        }
        if let Some(ref w) = writer {
            w.send_frame(buf)?;
        } else {
            *local_buf.borrow_mut() = Some(buf);
        }
        Ok(())
    };

    if effective_jobs == 1 {
        for i in 0..count {
            let frame_idx = start_frame + i;
            let (shot_info, lens_mm) = rt.evaluate_frame(frame_idx, args.pass)?;
            let uniforms = rt.scene_data().build_uniforms_with_flags(
                width,
                height,
                args.pass,
                args.guides,
            )?;
            meta_queue.borrow_mut().push_back((shot_info.shot, lens_mm));
            let sd = rt.scene_data();
            renderer.submit_frame(frame_idx, &uniforms, &sd.triangles, &mut get_buf, &mut on_frame)?;
        }
        renderer.flush(&mut get_buf, &mut on_frame)?;
    } else {
        let cancel = AtomicBool::new(false);
        let (tri_recycle_tx, tri_recycle_rx) = bounded::<Vec<Triangle>>(effective_jobs * 2);
        let pass = args.pass;
        let guides = args.guides;

        let render_res: Result<()> = std::thread::scope(|scope| {
            let mut rxs = Vec::with_capacity(effective_jobs);
            for w in 0..effective_jobs {
                let (tx, rx) = bounded::<Result<PreparedFrame>>(2);
                rxs.push(rx);
                let src = scene_source.as_str();
                let name = scene_name.as_str();
                let cancel_ref = &cancel;
                let recycle_rx = tri_recycle_rx.clone();

                scope.spawn(move || {
                    let mut worker_rt = match SceneRuntime::load_source(name, src) {
                        Ok(r) => r,
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    };
                    let mut i = w;
                    while i < count {
                        if cancel_ref.load(Ordering::Relaxed) {
                            break;
                        }
                        let frame_idx = start_frame + i;
                        let reused = recycle_rx.try_recv().unwrap_or_default();
                        let res = worker_rt.evaluate_frame_into(
                            frame_idx, pass, width, height, guides, reused,
                        );
                        let failed = res.is_err();
                        if tx.send(res).is_err() || failed {
                            break;
                        }
                        i += effective_jobs;
                    }
                });
            }

            let mut loop_res: Result<()> = Ok(());
            for i in 0..count {
                let rx = &rxs[i % effective_jobs];
                let prepared = match rx.recv() {
                    Ok(Ok(p)) => p,
                    Ok(Err(e)) => {
                        loop_res = Err(e);
                        break;
                    }
                    Err(_) => {
                        loop_res = Err(anyhow::anyhow!(
                            "Luau producer worker {} exited unexpectedly",
                            i % effective_jobs
                        ));
                        break;
                    }
                };
                meta_queue
                    .borrow_mut()
                    .push_back((prepared.shot_num, prepared.lens_mm));
                if let Err(e) = renderer.submit_frame(
                    prepared.frame_idx,
                    &prepared.uniforms,
                    &prepared.triangles,
                    &mut get_buf,
                    &mut on_frame,
                ) {
                    loop_res = Err(e);
                    break;
                }
                let mut tris = prepared.triangles;
                tris.clear();
                let _ = tri_recycle_tx.try_send(tris);
            }

            if loop_res.is_err() {
                cancel.store(true, Ordering::Relaxed);
                // Drop receivers immediately so any worker blocked in tx.send wakes up and exits.
                drop(rxs);
                return loop_res;
            }
            drop(rxs);
            renderer.flush(&mut get_buf, &mut on_frame)
        });
        render_res?;
    }

    let (video_meta, video_sha256) = if let Some(w) = writer {
        let meta = w.finish()?;
        let hash = sha256_file(&base_out)?;
        (Some(meta), Some(hash))
    } else {
        (None, None)
    };

    let sheet_path = if let Some(s) = sheet {
        s.finish(&sheet_out_path)?;
        Some(sheet_out_path)
    } else {
        None
    };

    let cuts_path = if let Some(c) = cut_strip {
        if c.has_cuts() {
            if c.finish(&cuts_out_path)? {
                Some(cuts_out_path)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let report = RenderReport {
        ok: true,
        scene: rt.path,
        scene_sha256,
        pass: args.pass.as_str().to_string(),
        width,
        height,
        fps,
        start_frame,
        frame_count: count,
        jobs: effective_jobs,
        guides: args.guides,
        zero_copy_readback: zero_copy,
        encoder: encoder_used,
        adapter,
        video_path: want_video.then(|| base_out.display().to_string()),
        video_sha256,
        still_path: None,
        contact_sheet_path: sheet_path.as_ref().map(|p| p.display().to_string()),
        cuts_path: cuts_path.as_ref().map(|p| p.display().to_string()),
        manifest_path: Some(manifest_path.display().to_string()),
        video: video_meta,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };

    if let Some(parent) = manifest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&report)?)?;

    emit_render_report(&report, args.json);
    Ok(())
}

fn emit_render_report(report: &RenderReport, json: bool) {
    if json {
        if let Ok(s) = serde_json::to_string_pretty(report) {
            println!("{s}");
        }
        return;
    }
    println!(
        "{} | {}x{} {} | {} frame(s) | jobs={} | {:.2}s | zero_copy={}",
        report.adapter.name,
        report.width,
        report.height,
        report.pass,
        report.frame_count,
        report.jobs,
        report.elapsed_seconds,
        report.zero_copy_readback
    );
    if let Some(ref enc) = report.encoder {
        println!("  enc:   {enc}");
    }
    if let Some(ref p) = report.video_path {
        println!("  video: {p}");
    }
    if let Some(ref p) = report.still_path {
        println!("  still: {p}");
    }
    if let Some(ref p) = report.contact_sheet_path {
        println!("  sheet: {p}");
    }
    if let Some(ref p) = report.cuts_path {
        println!("  cuts:  {p}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::padded_bytes_per_row;
    use crate::scene::{CameraUniforms, Triangle};

    #[test]
    fn gpu_struct_sizes_match_wgsl() {
        assert_eq!(std::mem::size_of::<Triangle>(), 48);
        assert_eq!(std::mem::size_of::<CameraUniforms>(), 128);
    }

    #[test]
    fn row_alignment_zero_copy_for_draft_and_hd() {
        assert_eq!(padded_bytes_per_row(960), 960 * 4);
        assert_eq!(padded_bytes_per_row(1920), 1920 * 4);
        assert_eq!(padded_bytes_per_row(854), 3584);
    }

    #[test]
    fn builtin_wgsl_validates_with_naga() {
        validate_builtin_wgsl().expect("preview.wgsl should pass naga validation");
    }

    #[test]
    fn examples_validate_cleanly() {
        for path in [
            "examples/starter.luau",
            "examples/alpine.luau",
            "examples/courier_run.luau",
        ] {
            let mut rt = SceneRuntime::load_file(Path::new(path))
                .unwrap_or_else(|e| panic!("failed loading {path}: {e}"));
            let rep = rt
                .validate(true, Instant::now())
                .unwrap_or_else(|e| panic!("failed validating {path}: {e}"));
            assert!(rep.ok);
            assert!(
                rep.warnings.is_empty(),
                "{path} warnings: {:?}",
                rep.warnings
            );
        }
    }
}
