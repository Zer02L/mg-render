use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::Path;
use std::time::Instant;

use crate::cli::DiffArgs;
use crate::gpu::{GpuProbe, probe_gpu, validate_builtin_wgsl};
use crate::inspect::diff_pngs;
use crate::lua_rt::SceneRuntime;
use crate::video::{FfmpegStatus, probe_ffmpeg};

use super::check_no_overwrite;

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

pub(crate) fn cmd_doctor(json: bool) -> Result<()> {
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

pub(crate) fn cmd_list(dir: &Path, json: bool) -> Result<()> {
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

pub(crate) fn cmd_new(name: &str, dir: &Path) -> Result<()> {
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

pub(crate) fn cmd_validate(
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

pub(crate) fn cmd_info(scene_path: &Path, json: bool) -> Result<()> {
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

pub(crate) fn cmd_diff(args: DiffArgs) -> Result<()> {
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
