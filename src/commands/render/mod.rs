pub(crate) mod backend;
mod cache;
pub(crate) use cache::concat_mp4_segments;
mod pipeline;
mod sink;
mod still;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::assets::AssetRegistry;
use crate::cli::RenderArgs;
use crate::gpu::{
    AdapterReport, InlinePostConfig, LutPassConfig, MAX_POSTPROD_PASSES, PostPassSpec,
    load_and_validate_postprod_shader, prepare_postprod_shader_source,
};
use crate::inspect::{
    ContactSheetCollector, CutStripCollector, TemporalAuditReport, TemporalAuditor,
};
use crate::lua_rt::{SceneRuntime, SceneVars, parse_scene_vars, vars_sha256};
use crate::postprod::{CubeLut, LutSpace, PostParams, all_presets, find_preset};
use crate::scene::RenderPass;
use crate::sha256::sha256_bytes;
use crate::telemetry::ShotFraming;
use crate::video::{
    AudioPassthrough, VideoConfig, VideoPixelFormat, VideoProbeMeta, VideoWriter,
    find_ffmpeg_ffprobe, resolve_video_encoder,
};

use super::{
    check_no_overwrite, derive_pass_path, parse_depth_range, resolve_jobs, resolve_passes,
    sidecar_path, validate_msaa, validate_resolution,
};
use backend::FrameRenderer;
use pipeline::{SequenceConfig, run_sequence};
use sink::FrameSink;
use still::{StillRequest, run_still_mode};

#[derive(Serialize)]
pub(crate) struct PassOutputReport {
    pub(crate) pass: String,
    pub(crate) video_path: Option<String>,
    pub(crate) video_sha256: Option<String>,
    pub(crate) still_path: Option<String>,
    pub(crate) video: Option<VideoProbeMeta>,
}

#[derive(Serialize)]
pub(super) struct RenderReport {
    schema_version: u32,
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
    shadows: String,
    data_lossless: bool,
    post_passes: usize,
    post_uses_gbuffer: bool,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    audit: Option<TemporalAuditReport>,
    #[cfg(feature = "audio-mix")]
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_audit: Option<crate::audio_mix::AudioAuditReport>,
    #[cfg(not(feature = "audio-mix"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_audit: Option<()>,
    #[serde(skip_serializing_if = "Option::is_none")]
    vars: Option<SceneVars>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_hit_shots: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_miss_shots: Option<usize>,
    retained_meshes: usize,
    models_loaded: Vec<String>,
    elapsed_seconds: f64,
}

struct RenderPaths {
    pass_video_paths: Vec<PathBuf>,
    sheet_out_path: PathBuf,
    cuts_out_path: PathBuf,
    manifest_path: PathBuf,
}

struct ShotPlan {
    cuts_all: Vec<(usize, usize, usize, usize)>,
    shots_in_range: Vec<(usize, usize)>,
    midpoint_shots: HashMap<usize, (usize, String)>,
}

fn resolve_render_paths(
    args: &RenderArgs,
    scene_stem: &str,
    passes: &[RenderPass],
    is_multi_pass: bool,
    range_suffix: &str,
) -> RenderPaths {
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
    let pass_video_paths = passes
        .iter()
        .map(|&p| derive_pass_path(&base_out, p, is_multi_pass))
        .collect();
    RenderPaths {
        sheet_out_path: sidecar_path(&base_out, "sheet.png"),
        cuts_out_path: sidecar_path(&base_out, "cuts.png"),
        manifest_path: sidecar_path(&base_out, "json"),
        pass_video_paths,
    }
}

fn plan_shots(rt: &SceneRuntime, start_frame: usize, end_frame: usize) -> ShotPlan {
    let cuts_all = rt
        .info
        .shots
        .iter()
        .filter(|s| s.cut_in)
        .map(|s| (s.first - 1, s.shot - 1, s.first, s.shot))
        .collect();
    let shots_in_range = rt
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

    ShotPlan {
        cuts_all,
        shots_in_range,
        midpoint_shots,
    }
}

fn build_inline_post_config(args: &RenderArgs, fps: u32) -> Result<Option<InlinePostConfig>> {
    let wants_post =
        args.post_preset.is_some() || !args.post_shaders.is_empty() || args.post_lut.is_some();
    if !wants_post {
        if args.post_params.is_some() {
            bail!("--post-params requires --post-preset, --post-shader, or --post-lut");
        }
        return Ok(None);
    }
    if args.cpu_raster {
        bail!(
            "--post-preset / --post-shader / --post-lut require a GPU/Vulkan adapter (remove --cpu-raster or run standalone `mg-render postprod`)"
        );
    }
    let preset_opt = match args.post_preset.as_deref() {
        Some(name) => {
            let p = find_preset(name).ok_or_else(|| {
                let available: Vec<&str> = all_presets().iter().map(|it| it.name).collect();
                anyhow::anyhow!(
                    "unknown --post-preset {name:?} (available: {})",
                    available.join(", ")
                )
            })?;
            Some(p)
        }
        None => None,
    };
    let total = preset_opt.map_or(0, |p| p.passes.len()) + args.post_shaders.len();
    if total > MAX_POSTPROD_PASSES {
        bail!("inline postprod allows at most {MAX_POSTPROD_PASSES} shader passes (got {total})");
    }
    let mut specs = Vec::with_capacity(total);
    if let Some(preset) = preset_opt {
        for pass in preset.passes {
            let label = format!("preset:{}:{}", preset.name, pass.file_name);
            let (wgsl, rep) = prepare_postprod_shader_source(&label, pass.wgsl)?;
            if rep.uses_prev_tex {
                bail!(
                    "--post-preset {} uses temporal history binding (@binding(7): prev_tex), which is only available in `mg-render postprod`",
                    preset.name
                );
            }
            specs.push(PostPassSpec {
                wgsl,
                uses_orig_tex: rep.uses_orig_tex,
                uses_depth_tex: rep.uses_depth_tex,
                uses_normal_tex: rep.uses_normal_tex,
                uses_matte_tex: rep.uses_matte_tex,
                uses_prev_tex: false,
                scale_div: pass.scale_div,
            });
        }
    }
    for sp in &args.post_shaders {
        let (wgsl, rep) = load_and_validate_postprod_shader(sp)?;
        if rep.uses_prev_tex {
            bail!(
                "{}: shader uses temporal history binding (@binding(7): prev_tex), which is only available in `mg-render postprod`",
                sp.display()
            );
        }
        specs.push(PostPassSpec {
            wgsl,
            uses_orig_tex: rep.uses_orig_tex,
            uses_depth_tex: rep.uses_depth_tex,
            uses_normal_tex: rep.uses_normal_tex,
            uses_matte_tex: rep.uses_matte_tex,
            uses_prev_tex: false,
            scale_div: 1,
        });
    }
    let mut params = match (preset_opt, args.post_params.as_deref()) {
        (Some(preset), Some(p)) => {
            let mut base = PostParams::parse_json(
                preset.default_params_json,
                &format!("preset:{}:params.json", preset.name),
            )?;
            base.merge_file(p)?;
            base
        }
        (Some(preset), None) => PostParams::parse_json(
            preset.default_params_json,
            &format!("preset:{}:params.json", preset.name),
        )?,
        (None, Some(p)) => PostParams::load_file(p)?,
        (None, None) => PostParams::default(),
    };
    params.bake(fps.max(1) as f64);

    let lut = match args.post_lut.as_deref() {
        Some(path) => Some(LutPassConfig {
            lut: CubeLut::load_file(path)?,
            mix: 1.0,
            space: LutSpace::Srgb,
        }),
        None => None,
    };

    Ok(Some(InlinePostConfig { specs, params, lut }))
}

#[allow(clippy::too_many_arguments)]
fn spawn_video_writers(
    args: &RenderArgs,
    passes: &[RenderPass],
    pass_video_paths: &[PathBuf],
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
    pixel_format: VideoPixelFormat,
    audio_source: Option<&AudioPassthrough>,
) -> Result<Vec<Option<VideoWriter>>> {
    if args.no_video {
        return Ok((0..pass_video_paths.len()).map(|_| None).collect());
    }
    let resolved_enc = resolve_video_encoder(args.hw, args.draft)?;
    let concurrent_writers = pass_video_paths.len();
    let mut writers = Vec::with_capacity(concurrent_writers);
    for (idx, p_path) in pass_video_paths.iter().enumerate() {
        let lossless_data = args.data_lossless && !passes[idx].is_visual();
        let attach_audio = (passes[idx] == RenderPass::Guide)
            .then(|| audio_source.cloned())
            .flatten();
        let video_cfg = VideoConfig {
            width,
            height,
            fps,
            fps_rate: None,
            frame_count,
            draft: args.draft,
            concurrent_writers,
            pixel_format,
            lossless_data,
            codec: args.codec,
            crf: args.crf,
            audio_source: attach_audio,
        };
        writers.push(Some(VideoWriter::spawn(p_path, &video_cfg, &resolved_enc)?));
    }
    Ok(writers)
}

fn write_manifest(manifest_path: &Path, report: &RenderReport) -> Result<()> {
    let json = serde_json::to_string_pretty(report)?;
    super::write_file_atomic(manifest_path, |tmp_path| {
        std::fs::write(tmp_path, json.as_bytes())
            .with_context(|| format!("failed to write manifest {}", manifest_path.display()))
    })
}

pub(crate) fn cmd_render(args: RenderArgs) -> Result<()> {
    let started = Instant::now();
    validate_msaa(args.msaa)?;
    if let Some(c) = args.crf
        && c > 51
    {
        bail!("--crf must be in 0..=51 (got {c})");
    }
    let depth_range = parse_depth_range(args.depth_range.as_deref())?;
    let depth_range_json = depth_range.map(|(n, f)| [n, f]);
    if args.quad_view && args.still.is_none() {
        bail!("--quad-view requires --still <frame>");
    }
    if args.pathtrace {
        if args.still.is_none() {
            bail!("--pathtrace requires --still <frame> (hero/lookdev single-frame mode)");
        }
        if args.quad_view {
            bail!("--pathtrace cannot be combined with --quad-view");
        }
        if args.cpu_raster {
            bail!("--pathtrace requires a wgpu compute adapter (use --software for lavapipe)");
        }
        if args.spp == 0 || args.spp > 4096 {
            bail!("--spp must be in 1..=4096 (got {})", args.spp);
        }
        if args.bounces == 0 || args.bounces > 12 {
            bail!("--bounces must be in 1..=12 (got {})", args.bounces);
        }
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
    let scene_vars = parse_scene_vars(&args.vars)?;
    let scene_root = match args.scene.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let registry = Arc::new(AssetRegistry::new(scene_root, args.assets_dir.clone()));
    let mut rt = SceneRuntime::load_source_with_registry_and_vars(
        &scene_name,
        &scene_source,
        Arc::clone(&registry),
        &scene_vars,
    )?;
    let fps = rt.info.fps;
    let inline_post = build_inline_post_config(&args, fps)?;
    if inline_post.is_some() && !passes.contains(&RenderPass::Guide) {
        bail!(
            "--post-preset / --post-shader / --post-lut only apply to the `guide` pass (include `guide` in --pass/--passes)"
        );
    }
    let scene_stem = args
        .scene
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("scene");

    let width = args.width.unwrap_or(if args.draft {
        960
    } else {
        rt.info.width.unwrap_or(1920)
    });
    let height = args.height.unwrap_or(if args.draft {
        540
    } else {
        rt.info.height.unwrap_or(1080)
    });
    let for_video = args.still.is_none() && !args.no_video;
    validate_resolution(width, height, for_video)?;

    if let Some(still_frame) = args.still {
        return run_still_mode(
            &StillRequest {
                args: &args,
                scene_stem,
                scene_sha256,
                still_frame,
                width,
                height,
                passes: &passes,
                is_multi_pass,
                solo_clean,
                depth_range,
                inline_post: inline_post.as_ref(),
                started,
            },
            &mut rt,
            &registry,
        );
    }

    let (start_frame, count, range_suffix) = resolve_frame_range(&args, &rt)?;
    let mut effective_jobs = resolve_jobs(args.jobs, count)?;
    let paths = resolve_render_paths(&args, scene_stem, &passes, is_multi_pass, &range_suffix);
    let shot_plan = plan_shots(&rt, start_frame, start_frame + count);

    let want_sheet = args.contact_sheet || args.draft;
    let cut_strip = args
        .cuts
        .then(|| CutStripCollector::new(start_frame, count, &shot_plan.cuts_all, width, height));
    let will_write_cuts = cut_strip.as_ref().is_some_and(CutStripCollector::has_cuts);

    // Check overwrite protection BEFORE launching renderer or ffmpeg.
    let mut guarded_paths: Vec<&Path> = vec![paths.manifest_path.as_path()];
    if !args.no_video {
        for p in &paths.pass_video_paths {
            guarded_paths.push(p.as_path());
        }
    }
    if want_sheet {
        guarded_paths.push(paths.sheet_out_path.as_path());
    }
    if will_write_cuts {
        guarded_paths.push(paths.cuts_out_path.as_path());
    }
    check_no_overwrite(&guarded_paths, args.force)?;

    let eval_pass = if solo_clean {
        RenderPass::Clean
    } else {
        RenderPass::Guide
    };
    #[cfg(feature = "overlay-2d")]
    let has_overlay = rt.has_overlay();
    #[cfg(not(feature = "overlay-2d"))]
    let has_overlay = false;
    let has_transitions = pipeline::has_transitions_in_range(&rt, start_frame, count);
    let has_data_lossless = args.data_lossless && passes.iter().any(|p| !p.is_visual());
    let prefer_nv12 = !args.no_video
        && !has_data_lossless
        && !has_transitions
        && width.is_multiple_of(2)
        && height.is_multiple_of(2);
    let mut renderer = FrameRenderer::open_with_options(
        width,
        height,
        args.software,
        args.cpu_raster,
        args.msaa,
        effective_jobs,
        prefer_nv12,
    );
    renderer.set_shadow_mode(args.shadows);
    if let Some(ref ip) = inline_post {
        renderer.configure_inline_post(ip)?;
    }
    if args.jobs.is_none() && count >= 30 && renderer.is_gpu() {
        let probe_t0 = Instant::now();
        let _ = rt.evaluate_frame(start_frame, eval_pass)?;
        let eval_ms = probe_t0.elapsed().as_secs_f64() * 1000.0;
        let sd = rt.scene_data();
        let heavy = eval_ms >= 1.5 || sd.triangles.len() >= 15_000 || sd.instances.len() >= 1_000;
        if !heavy {
            effective_jobs = 1;
        }
    }
    // Keep GPU overlay renders single-threaded so `run_gpu_single_with_overlay` stays on the zero-copy NV12 path.
    if has_overlay && !has_transitions && renderer.is_gpu() {
        effective_jobs = 1;
    }
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();
    let msaa = renderer.msaa_samples();
    let pixel_format = renderer.pixel_format();

    let sheet = want_sheet.then(|| {
        ContactSheetCollector::new(
            start_frame,
            count,
            &shot_plan.shots_in_range,
            args.sheet_mode,
            width,
            height,
        )
    });
    // Optional content-addressed shot caching (--cache <dir>) for multi-shot single-pass renders.
    if let Some(ref cache_dir) = args.cache
        && !args.no_video
        && !is_multi_pass
        && args.shot.is_none()
        && args.start.is_none()
        && args.frames.is_none()
        && rt.info.shots.len() >= 2
    {
        return run_cached_render(
            &args,
            &mut rt,
            &registry,
            &scene_name,
            &scene_source,
            &scene_sha256,
            passes[0],
            width,
            height,
            fps,
            depth_range,
            inline_post.as_ref(),
            cache_dir,
            &paths,
            started,
        );
    }

    // Optional pure-Rust audio mixing + voice ducking (attached strictly to `guide`).
    #[cfg_attr(not(feature = "audio-mix"), allow(unused_mut))]
    let mut temp_audio_cleanup: Option<PathBuf> = None;
    #[cfg(feature = "audio-mix")]
    let (audio_source, audio_audit): (
        Option<AudioPassthrough>,
        Option<crate::audio_mix::AudioAuditReport>,
    ) = if !args.no_audio
        && !args.no_video
        && !rt.audio_clips.is_empty()
        && passes.contains(&RenderPass::Guide)
    {
        let wav_path = paths.pass_video_paths[0].with_extension("mix-tmp.wav");
        let audit_rep = mix_scene_audio_to_wav(&rt, &registry, start_frame, count, fps, &wav_path)?;
        temp_audio_cleanup = Some(wav_path.clone());
        (
            Some(AudioPassthrough {
                source_path: wav_path,
                start_sec: None,
                duration_sec: Some(count as f64 / fps.max(1) as f64),
            }),
            audit_rep,
        )
    } else {
        (None, None)
    };
    #[cfg(not(feature = "audio-mix"))]
    let (audio_source, audio_audit): (Option<AudioPassthrough>, Option<()>) = (None, None);

    let writers = spawn_video_writers(
        &args,
        &passes,
        &paths.pass_video_paths,
        width,
        height,
        fps,
        count,
        pixel_format,
        audio_source.as_ref(),
    )?;
    let encoder_used = writers
        .first()
        .and_then(|w| w.as_ref())
        .map(|w| w.encoder().to_string());

    let mut framing_records: Vec<ShotFraming> = Vec::with_capacity(shot_plan.midpoint_shots.len());
    let audit_pass_idx = passes.iter().position(|p| p.is_visual());
    let audit = audit_pass_idx.map(|idx| {
        let shot_names: HashMap<usize, String> = rt
            .info
            .shots
            .iter()
            .map(|s| (s.shot, s.name.clone()))
            .collect();
        (idx, TemporalAuditor::new(width, height, shot_names))
    });
    let mut sink = FrameSink::new(
        writers,
        sheet,
        cut_strip,
        audit,
        pixel_format,
        width,
        height,
        fps,
    );

    let seq_cfg = SequenceConfig {
        scene_name: &scene_name,
        scene_source: &scene_source,
        vars: &scene_vars,
        registry: &registry,
        midpoint_shots: &shot_plan.midpoint_shots,
        passes: &passes,
        eval_pass,
        width,
        height,
        fps,
        total_frames: rt.info.total_frames,
        start_frame,
        count,
        effective_jobs,
        guides: args.guides,
        shadow_mode: args.shadows,
        depth_range,
        post_params: inline_post.as_ref().map(|ip| &ip.params),
    };
    run_sequence(
        &mut renderer,
        &mut rt,
        &mut sink,
        &seq_cfg,
        &mut framing_records,
    )?;

    let sink_out = sink.finish(
        &passes,
        &paths.pass_video_paths,
        &paths.sheet_out_path,
        &paths.cuts_out_path,
    )?;
    if let Some(wav) = temp_audio_cleanup {
        let _ = std::fs::remove_file(wav);
    }
    let pass_outputs = sink_out.pass_outputs;
    let sheet_path = sink_out.sheet_path;
    let cuts_path = sink_out.cuts_path;

    framing_records.sort_by_key(|f| f.shot);
    let (retained_meshes, models_loaded) = registry.retained_summary();

    let report = RenderReport {
        schema_version: crate::cli::SCHEMA_VERSION,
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
        shadows: args.shadows.as_str().to_string(),
        data_lossless: args.data_lossless,
        post_passes: inline_post.as_ref().map_or(0, InlinePostConfig::pass_count),
        post_uses_gbuffer: inline_post
            .as_ref()
            .is_some_and(InlinePostConfig::uses_gbuffer),
        depth_range: depth_range_json,
        zero_copy_readback: zero_copy,
        encoder: encoder_used,
        adapter,
        video_path: pass_outputs[0].video_path.clone(),
        video_sha256: pass_outputs[0].video_sha256.clone(),
        still_path: None,
        contact_sheet_path: sheet_path.as_ref().map(|p| p.display().to_string()),
        cuts_path: cuts_path.as_ref().map(|p| p.display().to_string()),
        manifest_path: Some(paths.manifest_path.display().to_string()),
        video: pass_outputs[0].video.clone(),
        pass_outputs,
        framing: framing_records,
        audit: sink_out.audit,
        audio_audit,
        vars: if scene_vars.is_empty() {
            None
        } else {
            Some(scene_vars)
        },
        cache_hit_shots: None,
        cache_miss_shots: None,
        retained_meshes,
        models_loaded,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };

    write_manifest(&paths.manifest_path, &report)?;
    emit_render_report(&report, args.json);
    Ok(())
}

fn parse_shard(spec: &str) -> Result<(usize, usize)> {
    let (i_s, n_s) = spec
        .trim()
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("invalid --shard {spec:?}; expected I/N (e.g. 1/4)"))?;
    let i: usize = i_s
        .trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid shard index {i_s:?} in --shard {spec:?}"))?;
    let n: usize = n_s
        .trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid shard total {n_s:?} in --shard {spec:?}"))?;
    if n == 0 || i == 0 || i > n {
        bail!("--shard {i}/{n} out of range (expected 1 <= I <= N, N >= 1)");
    }
    Ok((i, n))
}

fn resolve_frame_range(args: &RenderArgs, rt: &SceneRuntime) -> Result<(usize, usize, String)> {
    if let Some(ref shard_spec) = args.shard {
        let (idx, total) = parse_shard(shard_spec)?;
        let shot_count = rt.info.shots.len();
        if shot_count >= total {
            // Partition along shot boundaries so cuts never split mid-shot.
            let s0 = (idx - 1) * shot_count / total;
            let s1 = idx * shot_count / total;
            let first = rt.info.shots[s0].first;
            let end = rt.info.shots[s1 - 1].end_exclusive;
            return Ok((first, end - first, format!("-shard{idx}of{total}")));
        }
        let f_total = rt.info.total_frames;
        let first = (idx - 1) * f_total / total;
        let end = idx * f_total / total;
        if end <= first {
            bail!("--shard {idx}/{total} is empty for a {f_total}-frame scene");
        }
        Ok((first, end - first, format!("-shard{idx}of{total}")))
    } else if let Some(shot_num) = args.shot {
        if args.start.is_some() || args.frames.is_some() {
            bail!("specify either --shot or --start/--frames, not both");
        }
        if shot_num == 0 || shot_num > rt.info.shots.len() {
            bail!("--shot {shot_num} out of range 1..={}", rt.info.shots.len());
        }
        let s = &rt.info.shots[shot_num - 1];
        Ok((s.first, s.frames, format!("-shot{shot_num:02}")))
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
        Ok((start, count, sfx))
    }
}

pub(super) fn emit_render_report(report: &RenderReport, json: bool) {
    if json {
        if let Ok(s) = serde_json::to_string_pretty(report) {
            println!("{s}");
        }
        return;
    }
    println!(
        "{} | {}x{} {} | {} frame(s) | jobs={} | msaa={} | shadows={} | {:.2}s | zero_copy={}",
        report.adapter.name,
        report.width,
        report.height,
        report.pass,
        report.frame_count,
        report.jobs,
        report.msaa,
        report.shadows,
        report.elapsed_seconds,
        report.zero_copy_readback
    );
    if report.post_passes > 0 {
        println!(
            "  post:  {} pass(es) inline in VRAM (gbuffer={})",
            report.post_passes, report.post_uses_gbuffer
        );
    }
    if report.data_lossless {
        println!("  data:  lossless libx264 CRF 0 (yuv444p) for control passes");
    }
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
    if let Some(ref audit) = report.audit {
        for flag in &audit.review_flags {
            println!(
                "  audit [{}]: shot {:02} ({}) — {}",
                flag.kind, flag.shot, flag.name, flag.message
            );
        }
    }
}

#[cfg(feature = "audio-mix")]
fn mix_scene_audio_to_wav(
    rt: &SceneRuntime,
    registry: &Arc<AssetRegistry>,
    start_frame: usize,
    frame_count: usize,
    fps: u32,
    wav_path: &Path,
) -> Result<Option<crate::audio_mix::AudioAuditReport>> {
    let ff = find_ffmpeg_ffprobe().map(|(f, _)| f).ok();
    let total_samples = ((frame_count as f64) * (crate::audio_mix::MIX_SAMPLE_RATE as f64)
        / (fps.max(1) as f64))
        .round() as usize;
    let offset_sec = start_frame as f64 / fps.max(1) as f64;
    let shifted: Vec<_> = rt
        .audio_clips
        .iter()
        .cloned()
        .map(|mut c| {
            if c.at_sec < offset_sec {
                c.trim_start_sec += offset_sec - c.at_sec;
                c.at_sec = 0.0;
            } else {
                c.at_sec -= offset_sec;
            }
            c
        })
        .collect();
    let (mixed, audit_rep) = crate::audio_mix::mix_audio_clips_with_master(
        &shifted,
        registry,
        total_samples,
        ff.as_deref(),
        rt.audio_master.as_ref(),
    )?;
    crate::audio_mix::write_wav_i16_atomic(wav_path, &mixed, crate::audio_mix::MIX_SAMPLE_RATE)?;
    Ok(audit_rep)
}

#[allow(clippy::too_many_arguments)]
fn run_cached_render(
    args: &RenderArgs,
    rt: &mut SceneRuntime,
    registry: &Arc<AssetRegistry>,
    scene_name: &str,
    scene_source: &str,
    scene_sha256: &str,
    pass: RenderPass,
    width: u32,
    height: u32,
    fps: u32,
    depth_range: Option<(f32, f32)>,
    inline_post: Option<&InlinePostConfig>,
    cache_dir: &Path,
    paths: &RenderPaths,
    started: Instant,
) -> Result<()> {
    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("failed to create cache dir {}", cache_dir.display()))?;
    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
    let resolved_enc = resolve_video_encoder(args.hw, args.draft)?;
    let enc_name = resolved_enc.selected.as_str().to_string();
    let shots = rt.info.shots.clone();
    let mut segments = Vec::with_capacity(shots.len());
    let mut cache_hits = 0usize;
    let mut framing_records = Vec::new();
    let eval_pass = if pass.is_clean() {
        RenderPass::Clean
    } else {
        RenderPass::Guide
    };
    #[cfg(feature = "overlay-2d")]
    let has_overlay = rt.has_overlay();
    #[cfg(not(feature = "overlay-2d"))]
    let has_overlay = false;
    let has_transitions = pipeline::has_transitions_in_range(rt, 0, rt.info.total_frames);
    let prefer_nv12 = !(args.data_lossless && !pass.is_visual())
        && !has_transitions
        && width.is_multiple_of(2)
        && height.is_multiple_of(2);

    let mut renderer = FrameRenderer::open_with_options(
        width,
        height,
        args.software,
        args.cpu_raster,
        args.msaa,
        resolve_jobs(args.jobs, rt.info.total_frames)?,
        prefer_nv12,
    );
    renderer.set_shadow_mode(args.shadows);
    if let Some(ip) = inline_post {
        renderer.configure_inline_post(ip)?;
    }
    let pixel_format = renderer.pixel_format();
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();
    let msaa = renderer.msaa_samples();

    // Pre-evaluate first/mid/last frames per shot so AssetRegistry records conditional mid-shot deps.
    for s in &shots {
        let mid = s.first + s.frames / 2;
        let last = s.first + s.frames.saturating_sub(1);
        for &f in &[s.first, mid, last] {
            let _ = rt.evaluate_frame(f, eval_pass)?;
            #[cfg(feature = "overlay-2d")]
            if has_overlay {
                let _ = rt.render_overlay_for_frame(f, width, height, None);
            }
        }
        if let Some(ref tr) = s.transition
            && tr.kind == crate::scene::TransitionKind::Wgsl
            && let Some(ref rel_shader) = tr.shader
            && let Ok(canon) = registry.resolve_sandboxed_wgsl_path(rel_shader)
        {
            registry.record_dependency_file(&canon);
        }
    }
    let deps_hash = registry.deps_sha256();
    let cached_vars = rt.vars.clone();
    let vars_hash = vars_sha256(&cached_vars);
    let post_hash = inline_post.map_or_else(
        || "none".to_string(),
        |ip| {
            let mut h = String::new();
            for sp in &ip.specs {
                h.push_str(&sp.wgsl);
                h.push('|');
            }
            h.push_str(&format!("{:?}|", ip.params));
            if let Some(ref lut) = ip.lut {
                let lut_data_hash = sha256_bytes(&lut.lut.data_rgba8);
                h.push_str(&format!(
                    "lut:{}:{:?}:{:?}:{}:{:?}:{lut_data_hash}",
                    lut.lut.size, lut.lut.domain_min, lut.lut.domain_max, lut.mix, lut.space
                ));
            } else {
                h.push_str("lut:none");
            }
            sha256_bytes(h.as_bytes())
        },
    );

    for s in &shots {
        let transition_hash = match s.transition {
            Some(ref tr) => {
                let shader_hash = tr
                    .shader
                    .as_deref()
                    .and_then(|rel| registry.resolve_sandboxed_wgsl_path(rel).ok())
                    .and_then(|p| crate::sha256::sha256_file(&p).ok())
                    .unwrap_or_else(|| "none".to_string());
                sha256_bytes(format!("{}:{}:{shader_hash}", tr.kind.as_str(), tr.frames).as_bytes())
            }
            None => "none".to_string(),
        };
        let key = cache::shot_cache_key(
            scene_sha256,
            &deps_hash,
            &vars_hash,
            &post_hash,
            &transition_hash,
            pass,
            width,
            height,
            fps,
            msaa,
            args.guides,
            args.shadows,
            args.data_lossless && !pass.is_visual(),
            depth_range,
            s.shot,
            s.first,
            s.frames,
            &enc_name,
        );
        let seg_path = cache::shot_cache_path(cache_dir, &key);
        if seg_path.is_file() {
            cache_hits += 1;
            segments.push(seg_path);
            continue;
        }
        let writer = VideoWriter::spawn(
            &seg_path,
            &VideoConfig {
                width,
                height,
                fps,
                fps_rate: None,
                frame_count: s.frames,
                draft: args.draft,
                concurrent_writers: 1,
                pixel_format,
                lossless_data: args.data_lossless && !pass.is_visual(),
                codec: args.codec,
                crf: args.crf,
                audio_source: None,
            },
            &resolved_enc,
        )?;
        let mut sink = FrameSink::new(
            vec![Some(writer)],
            None,
            None,
            None,
            pixel_format,
            width,
            height,
            fps,
        );
        let empty_mid = HashMap::new();
        let seq_cfg = SequenceConfig {
            scene_name,
            scene_source,
            vars: &cached_vars,
            registry,
            midpoint_shots: &empty_mid,
            passes: &[pass],
            eval_pass,
            width,
            height,
            fps,
            total_frames: rt.info.total_frames,
            start_frame: s.first,
            count: s.frames,
            effective_jobs: if has_overlay && !has_transitions && renderer.is_gpu() {
                1
            } else {
                resolve_jobs(args.jobs, s.frames)?
            },
            guides: args.guides,
            shadow_mode: args.shadows,
            depth_range,
            post_params: inline_post.map(|ip| &ip.params),
        };
        run_sequence(&mut renderer, rt, &mut sink, &seq_cfg, &mut framing_records)?;
        let _ = sink.finish(
            &[pass],
            std::slice::from_ref(&seg_path),
            &paths.sheet_out_path,
            &paths.cuts_out_path,
        )?;
        segments.push(seg_path);
    }

    let out_mp4 = &paths.pass_video_paths[0];
    #[cfg(feature = "audio-mix")]
    let (temp_audio_wav, audio_audit) =
        if !args.no_audio && pass == RenderPass::Guide && !rt.audio_clips.is_empty() {
            let wav_path = out_mp4.with_extension("mix-tmp.wav");
            let audit =
                mix_scene_audio_to_wav(rt, registry, 0, rt.info.total_frames, fps, &wav_path)?;
            (Some(wav_path), audit)
        } else {
            (None, None)
        };
    #[cfg(not(feature = "audio-mix"))]
    let (temp_audio_wav, audio_audit): (Option<PathBuf>, Option<()>) = (None, None);

    let video_meta = cache::concat_mp4_segments(
        &ffmpeg,
        &ffprobe,
        &segments,
        out_mp4,
        fps,
        rt.info.total_frames,
        width,
        height,
        temp_audio_wav.as_deref(),
    )?;
    if let Some(wav) = temp_audio_wav {
        let _ = std::fs::remove_file(wav);
    }
    let video_sha = crate::sha256::sha256_file(out_mp4)?;
    eprintln!(
        "cache: {cache_hits}/{} shot(s) reused from {}",
        shots.len(),
        cache_dir.display()
    );
    let (retained_meshes, models_loaded) = registry.retained_summary();
    let pass_out = PassOutputReport {
        pass: pass.as_str().to_string(),
        video_path: Some(out_mp4.display().to_string()),
        video_sha256: Some(video_sha.clone()),
        still_path: None,
        video: Some(video_meta.clone()),
    };
    let report = RenderReport {
        schema_version: crate::cli::SCHEMA_VERSION,
        ok: true,
        scene: rt.path.clone(),
        scene_sha256: scene_sha256.to_string(),
        pass: pass.as_str().to_string(),
        width,
        height,
        fps,
        start_frame: 0,
        frame_count: rt.info.total_frames,
        jobs: resolve_jobs(args.jobs, rt.info.total_frames)?,
        msaa,
        guides: args.guides,
        shadows: args.shadows.as_str().to_string(),
        data_lossless: args.data_lossless,
        post_passes: inline_post.map_or(0, InlinePostConfig::pass_count),
        post_uses_gbuffer: inline_post.is_some_and(InlinePostConfig::uses_gbuffer),
        depth_range: depth_range.map(|(n, f)| [n, f]),
        zero_copy_readback: zero_copy,
        encoder: Some(enc_name),
        adapter,
        video_path: Some(out_mp4.display().to_string()),
        video_sha256: Some(video_sha),
        still_path: None,
        contact_sheet_path: None,
        cuts_path: None,
        manifest_path: Some(paths.manifest_path.display().to_string()),
        video: Some(video_meta),
        pass_outputs: vec![pass_out],
        framing: framing_records,
        audit: None,
        audio_audit,
        vars: if rt.vars.is_empty() {
            None
        } else {
            Some(rt.vars.clone())
        },
        cache_hit_shots: Some(cache_hits),
        cache_miss_shots: Some(shots.len().saturating_sub(cache_hits)),
        retained_meshes,
        models_loaded,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };
    write_manifest(&paths.manifest_path, &report)?;
    emit_render_report(&report, args.json);
    Ok(())
}
