mod assets;
mod cli;
mod cpu_raster;
mod gpu;
mod inspect;
mod lua_rt;
mod scene;
mod sha256;
mod telemetry;
mod video;

use anyhow::{Context, Result, bail};
use clap::Parser;
use crossbeam_channel::bounded;
use glam::Vec3;
use serde::Serialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::assets::{AssetRegistry, GlbMeta, ModelAnchor, ModelOpts};
use crate::cli::{Cli, Command, DiffArgs, InspectGlbArgs, RenderArgs};
use crate::cpu_raster::CpuRasterizer;
use crate::gpu::{
    AdapterReport, FrameTag, GpuProbe, HeadlessRenderer, probe_gpu, validate_builtin_wgsl,
};
use crate::inspect::{
    ContactSheetCollector, CutStripCollector, diff_pngs, write_png_rgba, write_quad_view_png,
};
use crate::lua_rt::{PreparedFrame, SceneRuntime};
use crate::scene::{CameraUniforms, RenderPass, SceneData, SceneInstance, Triangle, group};
use crate::sha256::{sha256_bytes, sha256_file};
use crate::telemetry::{ShotFraming, analyze_frame_framing};
use crate::video::{
    FfmpegStatus, VideoProbeMeta, VideoWriter, probe_ffmpeg, resolve_video_encoder,
};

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
struct PassOutputReport {
    pass: String,
    video_path: Option<String>,
    video_sha256: Option<String>,
    still_path: Option<String>,
    video: Option<VideoProbeMeta>,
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
    msaa: u32,
    guides: bool,
    depth_range: Option<[f32; 2]>,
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
    pass_outputs: Vec<PassOutputReport>,
    framing: Vec<ShotFraming>,
    retained_meshes: usize,
    models_loaded: Vec<String>,
    elapsed_seconds: f64,
}

#[derive(Serialize)]
struct InspectGlbReport {
    ok: bool,
    sha256: String,
    #[serde(flatten)]
    meta: GlbMeta,
    preview_path: Option<String>,
    quad_view: bool,
    adapter: Option<AdapterReport>,
    elapsed_seconds: f64,
}

enum FrameRenderer {
    Gpu(Box<HeadlessRenderer>),
    Cpu(CpuRasterizer),
}

impl FrameRenderer {
    fn open(
        width: u32,
        height: u32,
        force_software: bool,
        force_cpu_raster: bool,
        requested_msaa: u32,
    ) -> Self {
        if force_cpu_raster {
            return Self::Cpu(CpuRasterizer::new(width, height));
        }
        match HeadlessRenderer::new(width, height, force_software, requested_msaa) {
            Ok(gpu) => Self::Gpu(Box::new(gpu)),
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

    fn msaa_samples(&self) -> u32 {
        match self {
            Self::Gpu(r) => r.msaa_samples(),
            Self::Cpu(_) => 1,
        }
    }

    fn render_passes_one(
        &mut self,
        base_uniforms: &CameraUniforms,
        triangles: &[Triangle],
        instances: &[SceneInstance],
        registry: &AssetRegistry,
        passes: &[RenderPass],
        guides: bool,
    ) -> Result<Vec<Vec<u8>>> {
        let base_shadow = base_uniforms.light[3];
        match self {
            Self::Gpu(gpu) => {
                let uploaded = gpu.upload_frame(registry, triangles, instances)?;
                let mut results: Vec<Option<Vec<u8>>> = vec![None; passes.len()];
                let cap = triangles_frame_bytes(base_uniforms);
                for (pass_idx, &pass) in passes.iter().enumerate() {
                    let u = uniforms_for_pass(base_uniforms, pass, base_shadow, guides);
                    let tag = FrameTag {
                        frame_idx: 0,
                        pass_idx,
                        shot_num: 1,
                        lens_mm: 35.0,
                    };
                    gpu.submit_pass(
                        tag,
                        &u,
                        &uploaded,
                        |_| Vec::with_capacity(cap),
                        |done_tag, buf| {
                            results[done_tag.pass_idx] = Some(buf);
                            Ok(())
                        },
                    )?;
                }
                gpu.flush(
                    |_| Vec::with_capacity(cap),
                    |done_tag, buf| {
                        results[done_tag.pass_idx] = Some(buf);
                        Ok(())
                    },
                )?;
                results
                    .into_iter()
                    .map(|r| r.ok_or_else(|| anyhow::anyhow!("missing pass output from GPU")))
                    .collect()
            }
            Self::Cpu(cpu) => {
                let mut out = Vec::with_capacity(passes.len());
                for &pass in passes {
                    let u = uniforms_for_pass(base_uniforms, pass, base_shadow, guides);
                    out.push(cpu.render_one(&u, triangles, instances, registry)?);
                }
                Ok(out)
            }
        }
    }
}

fn triangles_frame_bytes(u: &CameraUniforms) -> usize {
    (u.horizon[3] as usize) * (u.zenith[3] as usize) * 4
}

fn uniforms_for_pass(
    base: &CameraUniforms,
    pass: RenderPass,
    base_shadow: f32,
    guides: bool,
) -> CameraUniforms {
    let mut u = *base;
    u.settings[0] = pass.shader_id();
    u.settings[1] = 0;
    let guides_bit = if guides && pass.is_visual() { 1 } else { 0 };
    let clean_bit = if pass.is_clean() { 2 } else { 0 };
    u.settings[3] = guides_bit | clean_bit;
    u.light[3] = if pass == RenderPass::Guide {
        base_shadow
    } else {
        0.0
    };
    u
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
                scene:ground(80, 0x8d959b, 0, 1.0)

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
                scene:ground(80, 0x8d959b, 0, 1.0)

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
        Command::Validate(args) => cmd_validate(
            &args.scene,
            args.assets_dir.as_deref(),
            args.all_frames,
            args.json,
        ),
        Command::Info(args) => cmd_info(&args.scene, args.json),
        Command::InspectGlb(args) => cmd_inspect_glb(args),
        Command::Diff(args) => cmd_diff(args),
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
                println!(
                    "            hw encoders: {}",
                    report.ffmpeg.hw_encoders.join(", ")
                );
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
        } else if meta.is_file() && path.extension().and_then(|e| e.to_str()) == Some("luau") {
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
            println!(
                "no scenes found in {} (directory does not exist)",
                report.dir
            );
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

fn cmd_validate(
    scene_path: &Path,
    assets_dir: Option<&Path>,
    all_frames: bool,
    json: bool,
) -> Result<()> {
    let start = Instant::now();
    validate_builtin_wgsl()?;
    let mut rt = SceneRuntime::load_file_with_assets(scene_path, assets_dir)?;
    let report = rt.validate(true, all_frames, start)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "OK  {}  ({} fps, {} frames, {:.2}s, validated in {:.1} ms)",
            report.scene,
            report.fps,
            report.total_frames,
            report.duration_seconds,
            report.elapsed_ms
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
        for f in &report.framing {
            for note in &f.notes {
                println!("  framing shot {:02} ({}): {note}", f.shot, f.name);
            }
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

fn cmd_inspect_glb(args: InspectGlbArgs) -> Result<()> {
    let started = Instant::now();
    if args.msaa != 1 && args.msaa != 4 {
        bail!("--msaa must be 1 or 4 (got {})", args.msaa);
    }
    if args.width == 0 || args.height == 0 || args.width > 4096 || args.height > 4096 {
        bail!(
            "invalid resolution {}x{} (expected 1..=4096)",
            args.width,
            args.height
        );
    }
    if !args.width.is_multiple_of(2) || !args.height.is_multiple_of(2) {
        bail!("resolution {}x{} must be even", args.width, args.height);
    }
    if args.quad_view && args.preview.is_none() {
        bail!("--quad-view requires --preview <path.png>");
    }
    if let Some(ref preview) = args.preview {
        check_no_overwrite(&[preview.as_path()], args.force)?;
    }

    let registry = Arc::new(AssetRegistry::for_inspect());
    let mesh = registry.load_glb_direct(&args.model)?;
    let sha256 = sha256_file(&args.model)?;
    let meta = mesh
        .meta
        .clone()
        .ok_or_else(|| anyhow::anyhow!("missing GLB metadata"))?;

    let mut adapter_used = None;
    let preview_path_str = if let Some(ref preview) = args.preview {
        let dims = Vec3::from_array(meta.dimensions);
        let max_dim = dims.x.max(dims.y).max(dims.z).max(1e-4);
        let scale = 2.0 / max_dim;
        let preview_h = (dims.y * scale).max(0.2);

        let mut sd = SceneData::default();
        sd.set_sky(
            0xe8e1ce,
            0x758596,
            Some(Vec3::new(0.65, 0.83, 0.42)),
            Some(60.0),
        );
        sd.ground(24.0, 0x8d959b, 0.0, Some(0.5))?;
        let model_group = if args.quad_view {
            group::LEAD
        } else {
            group::PROP
        };
        let opts = ModelOpts {
            scale: Vec3::splat(scale),
            anchor: ModelAnchor::BottomCenter,
            group: Some(model_group),
            shadows: Some(true),
            ..Default::default()
        };
        sd.push_instance(
            mesh.id,
            mesh.tri_offset,
            mesh.tri_count,
            {
                let pivot = Vec3::new(
                    (mesh.aabb_min.x + mesh.aabb_max.x) * 0.5,
                    mesh.aabb_min.y,
                    (mesh.aabb_min.z + mesh.aabb_max.z) * 0.5,
                );
                glam::Mat4::from_scale(opts.scale) * glam::Mat4::from_translation(-pivot)
            },
            0x00ff_ffff,
            model_group,
            false,
            true,
        )?;
        sd.set_camera(
            Vec3::new(3.4, 2.1, 3.8),
            Vec3::new(0.0, preview_h * 0.48, 0.0),
            40.0,
            0.0,
        );
        let base_u =
            sd.build_uniforms_ext(args.width, args.height, RenderPass::Guide, false, None)?;
        let mut renderer = FrameRenderer::open(
            args.width,
            args.height,
            args.software,
            args.cpu_raster,
            args.msaa,
        );
        adapter_used = Some(renderer.adapter_info().clone());
        if args.quad_view {
            let quad_passes = [
                RenderPass::Guide,
                RenderPass::Depth,
                RenderPass::Matte,
                RenderPass::Wire,
            ];
            let bufs = renderer.render_passes_one(
                &base_u,
                &sd.triangles,
                &sd.instances,
                &registry,
                &quad_passes,
                false,
            )?;
            write_quad_view_png(
                preview,
                args.width,
                args.height,
                &[
                    ("GUIDE", &bufs[0]),
                    ("DEPTH", &bufs[1]),
                    ("MATTE", &bufs[2]),
                    ("WIRE", &bufs[3]),
                ],
            )?;
        } else {
            let bufs = renderer.render_passes_one(
                &base_u,
                &sd.triangles,
                &sd.instances,
                &registry,
                &[RenderPass::Guide],
                false,
            )?;
            write_png_rgba(preview, args.width, args.height, &bufs[0])?;
        }
        Some(preview.display().to_string())
    } else {
        None
    };

    let report = InspectGlbReport {
        ok: true,
        sha256,
        meta,
        preview_path: preview_path_str,
        quad_view: args.quad_view,
        adapter: adapter_used,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "{}  ({} B) | {} mesh(es), {} node(s), {} prim(s), {} mat(s)",
            report.meta.path,
            report.meta.file_size_bytes,
            report.meta.mesh_count,
            report.meta.node_count,
            report.meta.primitive_count,
            report.meta.material_count
        );
        println!(
            "  geometry: {} vertices, {} triangles | normals: {}{}",
            report.meta.vertex_count,
            report.meta.triangle_count,
            if report.meta.has_normals {
                "embedded"
            } else {
                "none"
            },
            if report.meta.generated_flat_normals {
                " (flat-generated where missing)"
            } else {
                ""
            }
        );
        println!(
            "  aabb:     min=[{:.3}, {:.3}, {:.3}] max=[{:.3}, {:.3}, {:.3}] dims=[{:.3}, {:.3}, {:.3}]",
            report.meta.aabb_min[0],
            report.meta.aabb_min[1],
            report.meta.aabb_min[2],
            report.meta.aabb_max[0],
            report.meta.aabb_max[1],
            report.meta.aabb_max[2],
            report.meta.dimensions[0],
            report.meta.dimensions[1],
            report.meta.dimensions[2],
        );
        if let Some(ref p) = report.preview_path {
            println!("  preview:  {p}");
        }
    }
    Ok(())
}

fn cmd_diff(args: DiffArgs) -> Result<()> {
    if let Some(ref out) = args.out {
        check_no_overwrite(&[out.as_path()], args.force)?;
    }
    let report = diff_pngs(
        &args.image_a,
        &args.image_b,
        args.threshold,
        args.out.as_deref(),
    )?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let psnr = report
            .psnr_db
            .map(|v| format!("{v:.2} dB"))
            .unwrap_or_else(|| "inf".to_string());
        println!(
            "diff {}x{} | changed={} ({:.2}%) | mean={:.2} | max={} | psnr={psnr}",
            report.width,
            report.height,
            report.changed_pixels,
            report.changed_percent,
            report.mean_abs_diff,
            report.max_diff
        );
        if let Some(ref p) = report.out_path {
            println!("  heatmap: {p}");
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

fn derive_pass_path(base: &Path, pass: RenderPass, is_multi: bool) -> PathBuf {
    if !is_multi {
        return base.to_path_buf();
    }
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("render");
    let ext = base.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!("{stem}-{}.{ext}", pass.as_str()))
}

fn resolve_passes(single: Option<RenderPass>, multi: Option<Vec<RenderPass>>) -> Vec<RenderPass> {
    if let Some(list) = multi {
        let mut out = Vec::new();
        for p in list {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    vec![single.unwrap_or(RenderPass::Guide)]
}

fn parse_depth_range(spec: Option<&str>) -> Result<Option<(f32, f32)>> {
    let Some(s) = spec else {
        return Ok(None);
    };
    let mut parts = s.split(',').map(str::trim);
    let near_s = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("--depth-range expects `near,far` (e.g. `1,40`)"))?;
    let far_s = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("--depth-range expects `near,far` (e.g. `1,40`)"))?;
    if parts.next().is_some() {
        bail!("--depth-range expects exactly two comma-separated values `near,far`");
    }
    let near: f32 = near_s
        .parse()
        .with_context(|| format!("invalid near value in --depth-range: {near_s:?}"))?;
    let far: f32 = far_s
        .parse()
        .with_context(|| format!("invalid far value in --depth-range: {far_s:?}"))?;
    if !near.is_finite() || !far.is_finite() || near <= 0.0 || far <= near {
        bail!("--depth-range must satisfy 0 < near < far (got {near}, {far})");
    }
    Ok(Some((near, far)))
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

struct PreparedCpuFrame {
    frame_idx: usize,
    shot_num: usize,
    lens_mm: f32,
    framing: Option<ShotFraming>,
    pass_buffers: Vec<Vec<u8>>,
}

fn cmd_render(args: RenderArgs) -> Result<()> {
    let started = Instant::now();
    if args.msaa != 1 && args.msaa != 4 {
        bail!("--msaa must be 1 or 4 (got {})", args.msaa);
    }
    let depth_range = parse_depth_range(args.depth_range.as_deref())?;
    let depth_range_json = depth_range.map(|(n, f)| [n, f]);
    if args.quad_view && args.still.is_none() {
        bail!("--quad-view requires --still <frame>");
    }

    let passes = resolve_passes(args.pass, args.passes.clone());
    let is_multi_pass = passes.len() > 1;
    let solo_clean = !is_multi_pass && passes[0].is_clean();

    let scene_name = args.scene.display().to_string();
    let scene_source = std::fs::read_to_string(&args.scene)
        .with_context(|| format!("failed to read scene file {scene_name}"))?;
    if is_multi_pass
        && passes.contains(&RenderPass::Clean)
        && (scene_source.contains(".clean")
            || scene_source.contains("[\"clean\"]")
            || scene_source.contains("['clean']"))
    {
        eprintln!(
            "warning: --passes ...,clean evaluates Luau once (beat.clean=false) and filters groups 2..=10 on GPU/CPU; use standalone --pass clean if the scene branches on beat.clean"
        );
    }
    let scene_sha256 = sha256_bytes(scene_source.as_bytes());
    let scene_root = match args.scene.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let registry = Arc::new(AssetRegistry::new(scene_root, args.assets_dir.clone()));
    let mut rt =
        SceneRuntime::load_source_with_registry(&scene_name, &scene_source, Arc::clone(&registry))?;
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

    // Still mode: render single frame (or 2x2 quad-view / multi-pass stills) without FFmpeg.
    if let Some(still_frame) = args.still {
        if args.quad_view {
            let out_path = args.out.clone().unwrap_or_else(|| {
                PathBuf::from("renders").join(format!("{scene_stem}-quad-f{still_frame:04}.png"))
            });
            check_no_overwrite(&[out_path.as_path()], args.force)?;

            let (shot_info, _) = rt.evaluate_frame(still_frame, RenderPass::Guide)?;
            let base_u = rt.scene_data().build_uniforms_ext(
                width,
                height,
                RenderPass::Guide,
                args.guides,
                depth_range,
            )?;
            let framing = vec![analyze_frame_framing(
                shot_info.shot,
                &shot_info.name,
                still_frame,
                &base_u,
                &rt.scene_data().triangles,
                &rt.scene_data().instances,
                &registry,
            )];

            let mut renderer =
                FrameRenderer::open(width, height, args.software, args.cpu_raster, args.msaa);
            let adapter = renderer.adapter_info().clone();
            let zero_copy = renderer.is_zero_copy_readback();
            let msaa = renderer.msaa_samples();

            let quad_passes = [
                RenderPass::Guide,
                RenderPass::Depth,
                RenderPass::Matte,
                RenderPass::Wire,
            ];
            let bufs = renderer.render_passes_one(
                &base_u,
                &rt.scene_data().triangles,
                &rt.scene_data().instances,
                &registry,
                &quad_passes,
                args.guides,
            )?;
            let guide_label = format!("GUIDE S{:02} F{still_frame:04}", shot_info.shot);
            write_quad_view_png(
                &out_path,
                width,
                height,
                &[
                    (&guide_label, &bufs[0]),
                    ("DEPTH", &bufs[1]),
                    ("MATTE", &bufs[2]),
                    ("WIRE", &bufs[3]),
                ],
            )?;

            let (retained_meshes, models_loaded) = registry.retained_summary();
            let pass_outputs = vec![PassOutputReport {
                pass: "quad".to_string(),
                video_path: None,
                video_sha256: None,
                still_path: Some(out_path.display().to_string()),
                video: None,
            }];
            let report = RenderReport {
                ok: true,
                scene: rt.path,
                scene_sha256,
                pass: "quad".to_string(),
                width,
                height,
                fps,
                start_frame: still_frame,
                frame_count: 1,
                jobs: 1,
                msaa,
                guides: args.guides,
                depth_range: depth_range_json,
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
                pass_outputs,
                framing,
                retained_meshes,
                models_loaded,
                elapsed_seconds: started.elapsed().as_secs_f64(),
            };
            emit_render_report(&report, args.json);
            return Ok(());
        }

        let base_out = args.out.clone().unwrap_or_else(|| {
            PathBuf::from("renders").join(format!(
                "{scene_stem}-{}-f{still_frame:04}.png",
                passes[0].as_str()
            ))
        });
        let still_paths: Vec<PathBuf> = passes
            .iter()
            .map(|&p| derive_pass_path(&base_out, p, is_multi_pass))
            .collect();
        let refs: Vec<&Path> = still_paths.iter().map(PathBuf::as_path).collect();
        check_no_overwrite(&refs, args.force)?;

        let eval_pass = if solo_clean {
            RenderPass::Clean
        } else {
            RenderPass::Guide
        };
        let (shot_info, _) = rt.evaluate_frame(still_frame, eval_pass)?;
        let base_u = rt.scene_data().build_uniforms_ext(
            width,
            height,
            eval_pass,
            args.guides,
            depth_range,
        )?;
        let framing = vec![analyze_frame_framing(
            shot_info.shot,
            &shot_info.name,
            still_frame,
            &base_u,
            &rt.scene_data().triangles,
            &rt.scene_data().instances,
            &registry,
        )];

        let mut renderer =
            FrameRenderer::open(width, height, args.software, args.cpu_raster, args.msaa);
        let adapter = renderer.adapter_info().clone();
        let zero_copy = renderer.is_zero_copy_readback();
        let msaa = renderer.msaa_samples();

        let bufs = renderer.render_passes_one(
            &base_u,
            &rt.scene_data().triangles,
            &rt.scene_data().instances,
            &registry,
            &passes,
            args.guides,
        )?;
        let (retained_meshes, models_loaded) = registry.retained_summary();
        let mut pass_outputs = Vec::with_capacity(passes.len());
        for (i, &p) in passes.iter().enumerate() {
            write_png_rgba(&still_paths[i], width, height, &bufs[i])?;
            pass_outputs.push(PassOutputReport {
                pass: p.as_str().to_string(),
                video_path: None,
                video_sha256: None,
                still_path: Some(still_paths[i].display().to_string()),
                video: None,
            });
        }

        let report = RenderReport {
            ok: true,
            scene: rt.path,
            scene_sha256,
            pass: passes[0].as_str().to_string(),
            width,
            height,
            fps,
            start_frame: still_frame,
            frame_count: 1,
            jobs: 1,
            msaa,
            guides: args.guides,
            depth_range: depth_range_json,
            zero_copy_readback: zero_copy,
            encoder: None,
            adapter,
            video_path: None,
            video_sha256: None,
            still_path: Some(still_paths[0].display().to_string()),
            contact_sheet_path: None,
            cuts_path: None,
            manifest_path: None,
            video: None,
            pass_outputs,
            framing,
            retained_meshes,
            models_loaded,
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
    let end_frame = start_frame + count;

    let base_out = args.out.clone().unwrap_or_else(|| {
        let draft_tag = if args.draft { "-draft" } else { "" };
        let pass_tag = if is_multi_pass {
            "multi"
        } else {
            passes[0].as_str()
        };
        PathBuf::from("renders").join(format!(
            "{scene_stem}-{pass_tag}{range_suffix}{draft_tag}.mp4"
        ))
    });
    let pass_video_paths: Vec<PathBuf> = passes
        .iter()
        .map(|&p| derive_pass_path(&base_out, p, is_multi_pass))
        .collect();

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

    let shots_in_range: Vec<(usize, usize)> = rt
        .info
        .shots
        .iter()
        .filter(|s| s.end_exclusive > start_frame && s.first < end_frame)
        .map(|s| (s.first, s.end_exclusive))
        .collect();

    let mut midpoint_shots: HashMap<usize, (usize, String)> = HashMap::new();
    for s in &rt.info.shots {
        let lo = s.first.max(start_frame);
        let hi = s.end_exclusive.min(end_frame);
        if lo < hi {
            let ideal_mid = s.first + s.frames / 2;
            let pick = ideal_mid.clamp(lo, hi - 1);
            midpoint_shots.insert(pick, (s.shot, s.name.clone()));
        }
    }

    let sheet_out_path = sidecar_path(&base_out, "sheet.png");
    let cuts_out_path = sidecar_path(&base_out, "cuts.png");
    let manifest_path = sidecar_path(&base_out, "json");

    let mut cut_strip =
        want_cuts.then(|| CutStripCollector::new(start_frame, count, &cuts_all, width, height));
    let will_write_cuts = cut_strip.as_ref().is_some_and(CutStripCollector::has_cuts);

    // Check overwrite protection BEFORE launching renderer or ffmpeg.
    let mut guarded_paths: Vec<&Path> = vec![manifest_path.as_path()];
    if want_video {
        for p in &pass_video_paths {
            guarded_paths.push(p.as_path());
        }
    }
    if want_sheet {
        guarded_paths.push(sheet_out_path.as_path());
    }
    if will_write_cuts {
        guarded_paths.push(cuts_out_path.as_path());
    }
    check_no_overwrite(&guarded_paths, args.force)?;

    let mut renderer =
        FrameRenderer::open(width, height, args.software, args.cpu_raster, args.msaa);
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();
    let msaa = renderer.msaa_samples();

    let mut sheet = want_sheet.then(|| {
        ContactSheetCollector::new(
            start_frame,
            count,
            &shots_in_range,
            args.sheet_mode,
            width,
            height,
        )
    });

    let writers: Vec<Option<VideoWriter>> = if want_video {
        let resolved_enc = resolve_video_encoder(args.hw, args.draft)?;
        let concurrent_writers = passes.len();
        let mut ws = Vec::with_capacity(concurrent_writers);
        for p_path in &pass_video_paths {
            ws.push(Some(VideoWriter::spawn(
                p_path,
                width,
                height,
                fps,
                count,
                args.draft,
                &resolved_enc,
                concurrent_writers,
            )?));
        }
        ws
    } else {
        (0..passes.len()).map(|_| None).collect()
    };
    let encoder_used = writers
        .first()
        .and_then(|w| w.as_ref())
        .map(|w| w.encoder().to_string());

    let eval_pass = if solo_clean {
        RenderPass::Clean
    } else {
        RenderPass::Guide
    };
    let frame_bytes = (width as usize) * (height as usize) * 4;
    let mut framing_records: Vec<ShotFraming> = Vec::with_capacity(midpoint_shots.len());

    let writers_cell = RefCell::new(writers);
    let local_buf_cell = RefCell::new(Some(Vec::with_capacity(frame_bytes)));

    let mut get_buf = |tag: FrameTag| {
        if let Some(Some(w)) = writers_cell.borrow().get(tag.pass_idx) {
            return w.take_buffer();
        }
        local_buf_cell
            .borrow_mut()
            .take()
            .unwrap_or_else(|| Vec::with_capacity(frame_bytes))
    };

    let mut on_frame = |tag: FrameTag, buf: Vec<u8>| -> Result<()> {
        if tag.pass_idx == 0 {
            if let Some(ref mut s) = sheet {
                s.capture(tag.frame_idx, &buf, tag.shot_num, fps, tag.lens_mm)?;
            }
            if let Some(ref mut c) = cut_strip {
                c.capture(tag.frame_idx, &buf)?;
            }
        }
        let mut ws = writers_cell.borrow_mut();
        if let Some(Some(w)) = ws.get_mut(tag.pass_idx) {
            w.send_frame(buf)?;
        } else {
            *local_buf_cell.borrow_mut() = Some(buf);
        }
        Ok(())
    };

    match &mut renderer {
        FrameRenderer::Cpu(_) if effective_jobs > 1 => {
            let cancel = AtomicBool::new(false);
            let guides = args.guides;
            let passes_ref = &passes;
            let mid_ref = &midpoint_shots;
            let (rgba_recycle_tx, rgba_recycle_rx) =
                bounded::<Vec<u8>>(effective_jobs * passes.len() * 2);

            let render_res: Result<()> = std::thread::scope(|scope| {
                let mut rxs = Vec::with_capacity(effective_jobs);
                for w in 0..effective_jobs {
                    let (tx, rx) = bounded::<Result<PreparedCpuFrame>>(2);
                    rxs.push(rx);
                    let src = scene_source.as_str();
                    let name = scene_name.as_str();
                    let cancel_ref = &cancel;
                    let rgba_rx = rgba_recycle_rx.clone();
                    let reg = Arc::clone(&registry);

                    scope.spawn(move || {
                        let mut worker_rt = match SceneRuntime::load_source_with_registry(
                            name,
                            src,
                            Arc::clone(&reg),
                        ) {
                            Ok(r) => r,
                            Err(e) => {
                                let _ = tx.send(Err(e));
                                return;
                            }
                        };
                        let mut worker_cpu = CpuRasterizer::new(width, height);
                        let mut reused_tris: Vec<Triangle> = Vec::new();
                        let mut reused_insts: Vec<SceneInstance> = Vec::new();
                        let mut i = w;
                        while i < count {
                            if cancel_ref.load(Ordering::Relaxed) {
                                break;
                            }
                            let frame_idx = start_frame + i;
                            let prepared = worker_rt.evaluate_frame_into(
                                frame_idx,
                                eval_pass,
                                width,
                                height,
                                guides,
                                depth_range,
                                std::mem::take(&mut reused_tris),
                                std::mem::take(&mut reused_insts),
                            );
                            let pf = match prepared {
                                Ok(pf) => pf,
                                Err(e) => {
                                    let _ = tx.send(Err(e));
                                    return;
                                }
                            };
                            let framing = mid_ref.get(&frame_idx).map(|(sn, sname)| {
                                analyze_frame_framing(
                                    *sn,
                                    sname,
                                    frame_idx,
                                    &pf.uniforms,
                                    &pf.triangles,
                                    &pf.instances,
                                    &reg,
                                )
                            });
                            let base_shadow = pf.uniforms.light[3];
                            let mut pass_buffers = Vec::with_capacity(passes_ref.len());
                            for &p in passes_ref {
                                let u = uniforms_for_pass(&pf.uniforms, p, base_shadow, guides);
                                let mut buf = rgba_rx
                                    .try_recv()
                                    .unwrap_or_else(|_| vec![0u8; frame_bytes]);
                                buf.resize(frame_bytes, 0);
                                worker_cpu.render_into(
                                    &u,
                                    &pf.triangles,
                                    &pf.instances,
                                    &reg,
                                    &mut buf,
                                );
                                pass_buffers.push(buf);
                            }
                            reused_tris = pf.triangles;
                            reused_tris.clear();
                            reused_insts = pf.instances;
                            reused_insts.clear();

                            let out = PreparedCpuFrame {
                                frame_idx,
                                shot_num: pf.shot_num,
                                lens_mm: pf.lens_mm,
                                framing,
                                pass_buffers,
                            };
                            if tx.send(Ok(out)).is_err() {
                                break;
                            }
                            i += effective_jobs;
                        }
                    });
                }

                let mut loop_res: Result<()> = Ok(());
                for i in 0..count {
                    let rx = &rxs[i % effective_jobs];
                    let frame = match rx.recv() {
                        Ok(Ok(f)) => f,
                        Ok(Err(e)) => {
                            loop_res = Err(e);
                            break;
                        }
                        Err(_) => {
                            loop_res = Err(anyhow::anyhow!(
                                "CPU render worker {} exited unexpectedly",
                                i % effective_jobs
                            ));
                            break;
                        }
                    };
                    if let Some(f) = frame.framing {
                        framing_records.push(f);
                    }
                    for (pass_idx, buf) in frame.pass_buffers.into_iter().enumerate() {
                        let tag = FrameTag {
                            frame_idx: frame.frame_idx,
                            pass_idx,
                            shot_num: frame.shot_num,
                            lens_mm: frame.lens_mm,
                        };
                        if let Err(e) = on_frame(tag, buf) {
                            loop_res = Err(e);
                            break;
                        }
                        let recycled = {
                            let ws = writers_cell.borrow();
                            if let Some(Some(w)) = ws.get(pass_idx) {
                                w.try_take_buffer()
                            } else {
                                local_buf_cell.borrow_mut().take()
                            }
                        };
                        if let Some(buf) = recycled {
                            let _ = rgba_recycle_tx.try_send(buf);
                        }
                    }
                    if loop_res.is_err() {
                        break;
                    }
                }
                if loop_res.is_err() {
                    cancel.store(true, Ordering::Relaxed);
                }
                drop(rxs);
                loop_res
            });
            render_res?;
        }
        FrameRenderer::Cpu(cpu) => {
            for i in 0..count {
                let frame_idx = start_frame + i;
                let (shot_info, lens_mm) = rt.evaluate_frame(frame_idx, eval_pass)?;
                let base_u = rt.scene_data().build_uniforms_ext(
                    width,
                    height,
                    eval_pass,
                    args.guides,
                    depth_range,
                )?;
                let sd = rt.scene_data();
                if let Some((sn, sname)) = midpoint_shots.get(&frame_idx) {
                    framing_records.push(analyze_frame_framing(
                        *sn,
                        sname,
                        frame_idx,
                        &base_u,
                        &sd.triangles,
                        &sd.instances,
                        &registry,
                    ));
                }
                let base_shadow = base_u.light[3];
                for (pass_idx, &p) in passes.iter().enumerate() {
                    let u = uniforms_for_pass(&base_u, p, base_shadow, args.guides);
                    let tag = FrameTag {
                        frame_idx,
                        pass_idx,
                        shot_num: shot_info.shot,
                        lens_mm,
                    };
                    let mut buf = get_buf(tag);
                    buf.resize(frame_bytes, 0);
                    cpu.render_into(&u, &sd.triangles, &sd.instances, &registry, &mut buf);
                    on_frame(tag, buf)?;
                }
            }
        }
        FrameRenderer::Gpu(gpu) if effective_jobs == 1 => {
            for i in 0..count {
                let frame_idx = start_frame + i;
                let (shot_info, lens_mm) = rt.evaluate_frame(frame_idx, eval_pass)?;
                let base_u = rt.scene_data().build_uniforms_ext(
                    width,
                    height,
                    eval_pass,
                    args.guides,
                    depth_range,
                )?;
                let sd = rt.scene_data();
                if let Some((sn, sname)) = midpoint_shots.get(&frame_idx) {
                    framing_records.push(analyze_frame_framing(
                        *sn,
                        sname,
                        frame_idx,
                        &base_u,
                        &sd.triangles,
                        &sd.instances,
                        &registry,
                    ));
                }
                let uploaded = gpu.upload_frame(&registry, &sd.triangles, &sd.instances)?;
                let base_shadow = base_u.light[3];
                for (pass_idx, &p) in passes.iter().enumerate() {
                    let u = uniforms_for_pass(&base_u, p, base_shadow, args.guides);
                    let tag = FrameTag {
                        frame_idx,
                        pass_idx,
                        shot_num: shot_info.shot,
                        lens_mm,
                    };
                    gpu.submit_pass(tag, &u, &uploaded, &mut get_buf, &mut on_frame)?;
                }
            }
            gpu.flush(&mut get_buf, &mut on_frame)?;
        }
        FrameRenderer::Gpu(gpu) => {
            let cancel = AtomicBool::new(false);
            let (tri_recycle_tx, tri_recycle_rx) = bounded::<Vec<Triangle>>(effective_jobs * 2);
            let (inst_recycle_tx, inst_recycle_rx) =
                bounded::<Vec<SceneInstance>>(effective_jobs * 2);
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
                    let irecycle_rx = inst_recycle_rx.clone();
                    let reg = Arc::clone(&registry);

                    scope.spawn(move || {
                        let mut worker_rt = match SceneRuntime::load_source_with_registry(
                            name,
                            src,
                            Arc::clone(&reg),
                        ) {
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
                            let reused_insts = irecycle_rx.try_recv().unwrap_or_default();
                            let res = worker_rt.evaluate_frame_into(
                                frame_idx,
                                eval_pass,
                                width,
                                height,
                                guides,
                                depth_range,
                                reused,
                                reused_insts,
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
                    if let Some((sn, sname)) = midpoint_shots.get(&prepared.frame_idx) {
                        framing_records.push(analyze_frame_framing(
                            *sn,
                            sname,
                            prepared.frame_idx,
                            &prepared.uniforms,
                            &prepared.triangles,
                            &prepared.instances,
                            &registry,
                        ));
                    }
                    let uploaded =
                        match gpu.upload_frame(&registry, &prepared.triangles, &prepared.instances)
                        {
                            Ok(u) => u,
                            Err(e) => {
                                loop_res = Err(e);
                                break;
                            }
                        };
                    let base_shadow = prepared.uniforms.light[3];
                    for (pass_idx, &p) in passes.iter().enumerate() {
                        let u = uniforms_for_pass(&prepared.uniforms, p, base_shadow, guides);
                        let tag = FrameTag {
                            frame_idx: prepared.frame_idx,
                            pass_idx,
                            shot_num: prepared.shot_num,
                            lens_mm: prepared.lens_mm,
                        };
                        if let Err(e) =
                            gpu.submit_pass(tag, &u, &uploaded, &mut get_buf, &mut on_frame)
                        {
                            loop_res = Err(e);
                            break;
                        }
                    }
                    if loop_res.is_err() {
                        break;
                    }
                    let mut tris = prepared.triangles;
                    tris.clear();
                    let _ = tri_recycle_tx.try_send(tris);
                    let mut insts = prepared.instances;
                    insts.clear();
                    let _ = inst_recycle_tx.try_send(insts);
                }

                if loop_res.is_err() {
                    cancel.store(true, Ordering::Relaxed);
                    drop(rxs);
                    return loop_res;
                }
                drop(rxs);
                gpu.flush(&mut get_buf, &mut on_frame)
            });
            render_res?;
        }
    }

    let _ = get_buf;
    drop(on_frame);
    let writers = writers_cell.into_inner();
    let mut pass_outputs = Vec::with_capacity(passes.len());
    for (idx, w_opt) in writers.into_iter().enumerate() {
        let (v_path, v_sha, v_meta) = if let Some(w) = w_opt {
            let meta = w.finish()?;
            let hash = sha256_file(&pass_video_paths[idx])?;
            (
                Some(pass_video_paths[idx].display().to_string()),
                Some(hash),
                Some(meta),
            )
        } else {
            (None, None, None)
        };
        pass_outputs.push(PassOutputReport {
            pass: passes[idx].as_str().to_string(),
            video_path: v_path,
            video_sha256: v_sha,
            still_path: None,
            video: v_meta,
        });
    }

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

    framing_records.sort_by_key(|f| f.shot);
    let (retained_meshes, models_loaded) = registry.retained_summary();

    let report = RenderReport {
        ok: true,
        scene: rt.path,
        scene_sha256,
        pass: pass_outputs[0].pass.clone(),
        width,
        height,
        fps,
        start_frame,
        frame_count: count,
        jobs: effective_jobs,
        msaa,
        guides: args.guides,
        depth_range: depth_range_json,
        zero_copy_readback: zero_copy,
        encoder: encoder_used,
        adapter,
        video_path: pass_outputs[0].video_path.clone(),
        video_sha256: pass_outputs[0].video_sha256.clone(),
        still_path: None,
        contact_sheet_path: sheet_path.as_ref().map(|p| p.display().to_string()),
        cuts_path: cuts_path.as_ref().map(|p| p.display().to_string()),
        manifest_path: Some(manifest_path.display().to_string()),
        video: pass_outputs[0].video.clone(),
        pass_outputs,
        framing: framing_records,
        retained_meshes,
        models_loaded,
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
        "{} | {}x{} {} | {} frame(s) | jobs={} | msaa={} | {:.2}s | zero_copy={}",
        report.adapter.name,
        report.width,
        report.height,
        report.pass,
        report.frame_count,
        report.jobs,
        report.msaa,
        report.elapsed_seconds,
        report.zero_copy_readback
    );
    if let Some(ref enc) = report.encoder {
        println!("  enc:   {enc}");
    }
    if report.pass_outputs.len() > 1 {
        for po in &report.pass_outputs {
            if let Some(ref p) = po.video_path {
                println!("  video [{}]: {p}", po.pass);
            }
            if let Some(ref p) = po.still_path {
                println!("  still [{}]: {p}", po.pass);
            }
        }
    } else {
        if let Some(ref p) = report.video_path {
            println!("  video: {p}");
        }
        if let Some(ref p) = report.still_path {
            println!("  still: {p}");
        }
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
        assert_eq!(std::mem::size_of::<CameraUniforms>(), 144);
        assert_eq!(std::mem::size_of::<crate::scene::MeshTriangle>(), 64);
        assert_eq!(std::mem::size_of::<crate::scene::InstanceData>(), 80);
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
            "examples/glb_showcase.luau",
        ] {
            let mut rt = SceneRuntime::load_file(Path::new(path))
                .unwrap_or_else(|e| panic!("failed loading {path}: {e}"));
            let rep = rt
                .validate(true, false, Instant::now())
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
