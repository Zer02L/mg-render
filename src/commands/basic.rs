use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::Path;
use std::time::Instant;

use crate::cli::{DiffArgs, SCHEMA_VERSION, ValidateArgs};
use crate::gpu::{
    GpuProbe, ShaderValidationReport, probe_gpu, validate_builtin_wgsl, validate_postprod_shader,
};
use crate::inspect::diff_pngs;
use crate::lua_rt::{FilmInfo, SceneRuntime, ValidateConfig};
use crate::postprod::{ParamsValidationReport, validate_params_file};
use crate::video::{FfmpegStatus, probe_ffmpeg};

use super::check_no_overwrite;

#[derive(Serialize)]
struct DoctorReport {
    schema_version: u32,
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
    schema_version: u32,
    dir: String,
    exists: bool,
    scenes: Vec<SceneListEntry>,
}

#[derive(Serialize)]
struct InfoReport<'a> {
    schema_version: u32,
    #[serde(flatten)]
    info: &'a FilmInfo,
}

#[derive(Serialize)]
struct CombinedValidateReport {
    schema_version: u32,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    scene_report: Option<crate::lua_rt::ValidationReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shader_report: Option<ShaderValidationReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params_report: Option<ParamsValidationReport>,
}

#[derive(Serialize)]
struct CapabilitiesReport {
    schema_version: u32,
    version: &'static str,
    features: Vec<&'static str>,
    subcommands: Vec<&'static str>,
    passes: Vec<&'static str>,
    shadow_modes: Vec<&'static str>,
    templates: Vec<&'static str>,
    presets: Vec<&'static str>,
    gbuffer_presets: Vec<&'static str>,
    temporal_presets: Vec<&'static str>,
    transition_types: Vec<&'static str>,
    gpu_available: bool,
    cpu_raster_available: bool,
    ffmpeg_ok: bool,
    codecs: Vec<String>,
    hw_encoders: Vec<String>,
}

pub(crate) fn cmd_capabilities(json: bool) -> Result<()> {
    let gpu = probe_gpu();
    let ffmpeg = probe_ffmpeg();
    let features = vec![
        #[cfg(feature = "overlay-2d")]
        "overlay-2d",
        #[cfg(feature = "rich-2d")]
        "rich-2d",
        #[cfg(feature = "audio-mix")]
        "audio-mix",
    ];
    let presets: Vec<&'static str> = crate::postprod::all_presets()
        .iter()
        .map(|p| p.name)
        .collect();
    let gbuffer_presets: Vec<&'static str> = crate::postprod::all_presets()
        .iter()
        .filter(|p| p.requires_gbuffer())
        .map(|p| p.name)
        .collect();
    let temporal_presets: Vec<&'static str> = crate::postprod::all_presets()
        .iter()
        .filter(|p| p.requires_history())
        .map(|p| p.name)
        .collect();
    let report = CapabilitiesReport {
        schema_version: SCHEMA_VERSION,
        version: env!("CARGO_PKG_VERSION"),
        features,
        subcommands: vec![
            "doctor",
            "capabilities",
            "list",
            "new",
            "validate",
            "info",
            "timeline",
            "history",
            "catch-up",
            "inspect-glb",
            "diff",
            "render",
            "concat",
            "skills",
            "postprod",
            "presets",
            "catalog",
            "add",
            "beats",
            "sample",
            "audio-keys",
            "track",
        ],
        passes: vec!["guide", "wire", "depth", "matte", "clean", "normal", "edge"],
        shadow_modes: vec!["planar", "map", "off"],
        templates: crate::commands::templates::TEMPLATE_NAMES.to_vec(),
        presets,
        gbuffer_presets,
        temporal_presets,
        transition_types: vec!["crossfade", "wipe", "dip_black", "wgsl"],
        gpu_available: gpu.available,
        cpu_raster_available: true,
        ffmpeg_ok: ffmpeg.ok,
        codecs: ffmpeg.codecs,
        hw_encoders: ffmpeg.hw_encoders,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "mg-render {} (schema v{})",
            report.version, report.schema_version
        );
        println!(
            "features:    {}",
            if report.features.is_empty() {
                "(none)".to_string()
            } else {
                report.features.join(", ")
            }
        );
        println!("passes:      {}", report.passes.join(", "));
        println!("shadows:     {}", report.shadow_modes.join(", "));
        println!("templates:   {}", report.templates.join(", "));
        println!("presets:     {}", report.presets.join(", "));
        println!("gbuf-only:   {}", report.gbuffer_presets.join(", "));
        println!("temporal:    {}", report.temporal_presets.join(", "));
        println!("transitions: {}", report.transition_types.join(", "));
        println!(
            "runtime:     gpu={}, cpu_raster={}, ffmpeg={}",
            report.gpu_available, report.cpu_raster_available, report.ffmpeg_ok
        );
        if !report.codecs.is_empty() {
            println!("codecs:      {}", report.codecs.join(", "));
        }
    }
    Ok(())
}

pub(crate) fn cmd_doctor(json: bool) -> Result<()> {
    let wgsl_res = validate_builtin_wgsl();
    let gpu = probe_gpu();
    let ffmpeg = probe_ffmpeg();
    let cpu_raster_available = true;

    let report = DoctorReport {
        schema_version: SCHEMA_VERSION,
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
            if !report.ffmpeg.codecs.is_empty() {
                println!("            codecs: {}", report.ffmpeg.codecs.join(", "));
            }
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
            schema_version: SCHEMA_VERSION,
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
        schema_version: SCHEMA_VERSION,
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

pub(crate) fn cmd_new(name: &str, dir: &Path, template: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        bail!("scene name must use lowercase ASCII letters, digits, '-' or '_'");
    }
    let body = crate::commands::templates::resolve_template(template)?;
    std::fs::create_dir_all(dir)
        .with_context(|| format!("failed to create directory {}", dir.display()))?;
    let path = dir.join(format!("{name}.luau"));
    if path.exists() {
        bail!("file already exists: {}", path.display());
    }
    std::fs::write(&path, body).with_context(|| format!("failed to write {}", path.display()))?;
    println!("created {} (template={template})", path.display());
    Ok(())
}

pub(crate) fn cmd_validate(args: ValidateArgs) -> Result<()> {
    if args.scene.is_none() && args.shader.is_none() && args.params.is_none() {
        bail!(
            "provide a `<scene.luau>` path, `--shader <fx.wgsl>`, `--params <params.json>`, or a combination"
        );
    }
    let start = Instant::now();
    let shader_report = match args.shader.as_deref() {
        Some(shader_path) => Some(validate_postprod_shader(shader_path)?),
        None => None,
    };
    let params_report = match args.params.as_deref() {
        Some(params_path) => Some(validate_params_file(params_path)?),
        None => None,
    };
    let scene_report = match args.scene.as_deref() {
        Some(scene_path) => {
            validate_builtin_wgsl()?;
            let vars = crate::lua_rt::parse_scene_vars(&args.vars)?;
            let mut rt = SceneRuntime::load_file_with_assets_and_vars(
                scene_path,
                args.assets_dir.as_deref(),
                &vars,
            )?;
            Some(rt.validate(ValidateConfig {
                wgsl_ok: true,
                all_frames: args.all_frames,
                width: args.width,
                height: args.height,
                jobs: args.jobs,
                elapsed_start: start,
            })?)
        }
        None => None,
    };

    if args.json {
        match (scene_report, shader_report, params_report) {
            (Some(rep), None, None) => println!("{}", serde_json::to_string_pretty(&rep)?),
            (None, Some(srep), None) => println!("{}", serde_json::to_string_pretty(&srep)?),
            (None, None, Some(prep)) => println!("{}", serde_json::to_string_pretty(&prep)?),
            (scene_report, shader_report, params_report) => {
                let combined = CombinedValidateReport {
                    schema_version: SCHEMA_VERSION,
                    ok: true,
                    scene_report,
                    shader_report,
                    params_report,
                };
                println!("{}", serde_json::to_string_pretty(&combined)?);
            }
        }
        return Ok(());
    }

    if let Some(ref srep) = shader_report {
        let gbuf_note = if srep.uses_gbuffer {
            ", gbuffer=true — use with `mg-render render <scene.luau> --post-shader`"
        } else if srep.uses_prev_tex {
            ", temporal=true (prev_tex) — use with `mg-render postprod`"
        } else {
            ""
        };
        println!(
            "OK  {}  (entry={}, uniform={} B, bindings={}, validated in {:.1} ms{gbuf_note})",
            srep.shader,
            srep.entry_point,
            srep.uniform_bytes,
            srep.bindings_checked,
            srep.elapsed_ms
        );
    }
    if let Some(ref prep) = params_report {
        println!(
            "OK  {}  (slots={}, keyframes={}, validated in {:.1} ms)",
            prep.params, prep.slots_configured, prep.total_keyframes, prep.elapsed_ms
        );
        for slot in &prep.slots {
            if slot.mode == "animated" {
                println!(
                    "  {}  animated ({} keyframes, easing={})",
                    slot.slot,
                    slot.keyframe_count,
                    slot.easing.unwrap_or("linear")
                );
            } else {
                println!("  {}  static", slot.slot);
            }
        }
    }
    if let Some(ref report) = scene_report {
        println!(
            "OK  {}  ({}x{} @ {} fps, {} frames, {:.2}s, validated in {:.1} ms)",
            report.scene,
            report.width,
            report.height,
            report.fps,
            report.total_frames,
            report.duration_seconds,
            report.elapsed_ms
        );
        if let Some([dn, df]) = report.suggested_depth_range {
            println!("  suggested --depth-range {dn:.1},{df:.1}");
        }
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
        for c in &report.compat_issues {
            println!(
                "  compat[{}|{}] {}  fix: {}",
                c.severity.to_ascii_uppercase(),
                c.code,
                c.message,
                c.fix
            );
        }
        for g in &report.geometry_lint {
            let fix = g.fix.map(|f| format!("  fix: {f}")).unwrap_or_default();
            println!(
                "  lint[{}|{}] shot {:02} F{:04}: {}{fix}",
                g.severity.to_ascii_uppercase(),
                g.code,
                g.shot,
                g.frame,
                g.message
            );
        }
        #[cfg(feature = "overlay-2d")]
        for q in &report.overlay_qa {
            let hint = q
                .fix
                .as_deref()
                .map(|f| format!("  fix: {f}"))
                .or_else(|| q.suggested_color.as_deref().map(|c| format!(" (try {c})")))
                .unwrap_or_default();
            println!(
                "  overlay[{}|{}] shot {:02} F{:04}: {}{hint}",
                q.severity.to_ascii_uppercase(),
                q.code,
                q.shot,
                q.frame,
                q.message
            );
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct TimelineShotEntry<'a> {
    shot: usize,
    name: &'a str,
    first: usize,
    frames: usize,
    end_exclusive: usize,
    start_seconds: f64,
    duration_seconds: f64,
    cut_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    beat_start: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transition: Option<&'a crate::scene::TransitionSpec>,
}

#[derive(Serialize)]
struct TimelineAudioEntry<'a> {
    src: &'a str,
    role: &'static str,
    at_sec: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_sec: Option<f64>,
    gain_db: f32,
    loop_clip: bool,
    ducked: bool,
}

#[derive(Serialize)]
struct TimelineReport<'a> {
    schema_version: u32,
    scene: &'a str,
    fps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    total_frames: usize,
    duration_seconds: f64,
    has_overlay: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    beat_grid: Option<crate::lua_rt::BeatGrid>,
    #[serde(skip_serializing_if = "crate::lua_rt::VarsSchema::is_empty")]
    vars_schema: &'a crate::lua_rt::VarsSchema,
    shots: Vec<TimelineShotEntry<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    audio: Vec<TimelineAudioEntry<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dependencies: Vec<String>,
}

pub(crate) fn cmd_timeline(scene_path: &Path, raw_vars: &[String], json: bool) -> Result<()> {
    let vars = crate::lua_rt::parse_scene_vars(raw_vars)?;
    let rt = SceneRuntime::load_file_with_assets_and_vars(scene_path, None, &vars)?;
    #[cfg(feature = "overlay-2d")]
    let has_overlay = rt.has_overlay();
    #[cfg(not(feature = "overlay-2d"))]
    let has_overlay = false;
    let shots: Vec<TimelineShotEntry<'_>> = rt
        .info
        .shots
        .iter()
        .map(|s| TimelineShotEntry {
            shot: s.shot,
            name: &s.name,
            first: s.first,
            frames: s.frames,
            end_exclusive: s.end_exclusive,
            start_seconds: s.start_seconds,
            duration_seconds: s.duration_seconds,
            cut_in: s.cut_in,
            beat_start: rt
                .info
                .beat_grid
                .map(|bg| bg.beat_at_frame(s.first, rt.info.fps)),
            transition: s.transition.as_ref(),
        })
        .collect();
    #[cfg(feature = "audio-mix")]
    let audio: Vec<TimelineAudioEntry<'_>> = rt
        .audio_clips
        .iter()
        .map(|c| TimelineAudioEntry {
            src: &c.src,
            role: match c.role {
                crate::audio_mix::AudioRole::Voice => "voice",
                crate::audio_mix::AudioRole::Music => "music",
                crate::audio_mix::AudioRole::Sfx => "sfx",
            },
            at_sec: c.at_sec,
            duration_sec: c.duration_sec,
            gain_db: c.gain_db,
            loop_clip: c.loop_clip,
            ducked: c.duck.is_some(),
        })
        .collect();
    #[cfg(not(feature = "audio-mix"))]
    let audio: Vec<TimelineAudioEntry<'_>> = Vec::new();
    let dependencies: Vec<String> = rt
        .asset_registry()
        .dependency_paths()
        .into_iter()
        .map(|p| p.display().to_string())
        .collect();

    if json {
        let rep = TimelineReport {
            schema_version: SCHEMA_VERSION,
            scene: &rt.path,
            fps: rt.info.fps,
            width: rt.info.width,
            height: rt.info.height,
            total_frames: rt.info.total_frames,
            duration_seconds: rt.info.duration_seconds,
            has_overlay,
            beat_grid: rt.info.beat_grid,
            vars_schema: &rt.info.vars_schema,
            shots,
            audio,
            dependencies,
        };
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        println!(
            "{}  {} fps  {}f  {:.3}s  overlay={}  vars={}  audio={}  deps={}",
            rt.path,
            rt.info.fps,
            rt.info.total_frames,
            rt.info.duration_seconds,
            has_overlay,
            rt.info.vars_schema.len(),
            audio.len(),
            dependencies.len()
        );
        for s in &shots {
            let cut = if s.cut_in { "CUT" } else { "   " };
            let beat = s
                .beat_start
                .map(|b| format!("  beat={b:.2}"))
                .unwrap_or_default();
            let tr = s
                .transition
                .map(|t| format!("  tr={:?}({}f)", t.kind, t.frames))
                .unwrap_or_default();
            println!(
                "  shot {:02} {cut} [{:5}..{:5}) {:4}f {:6.2}s  {}{beat}{tr}",
                s.shot, s.first, s.end_exclusive, s.frames, s.start_seconds, s.name
            );
        }
        for (k, v) in &rt.info.vars_schema {
            let range = match (v.min, v.max) {
                (Some(mn), Some(mx)) => format!(" [{mn}..{mx}]"),
                _ => String::new(),
            };
            println!("  var {k}: {}{range}", v.kind);
        }
        for a in &audio {
            println!(
                "  audio [{}] @ {:5.2}s {:+5.1}dB  {}",
                a.role, a.at_sec, a.gain_db, a.src
            );
        }
    }
    Ok(())
}

pub(crate) fn cmd_info(scene_path: &Path, raw_vars: &[String], json: bool) -> Result<()> {
    let vars = crate::lua_rt::parse_scene_vars(raw_vars)?;
    let rt = SceneRuntime::load_file_with_assets_and_vars(scene_path, None, &vars)?;
    if json {
        let rep = InfoReport {
            schema_version: SCHEMA_VERSION,
            info: &rt.info,
        };
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        let bpm_tag = rt
            .info
            .beat_grid
            .map(|b| format!("  {:.1} bpm", b.bpm))
            .unwrap_or_default();
        println!(
            "{}  {} fps  {} frames  {:.3}s{bpm_tag}",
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
