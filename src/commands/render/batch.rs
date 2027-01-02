//! Parameterized `--batch rows.json` rendering reusing a single `GpuContext`,
//! `FrameRenderer`, and `AssetRegistry` across rows while freeing per-row video writers.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::assets::AssetRegistry;
use crate::cli::{RenderArgs, SCHEMA_VERSION};
use crate::inspect::{ContactSheetCollector, CutStripCollector, TemporalAuditor};
use crate::lua_rt::{
    SceneRuntime, SceneVars, merge_scene_vars_json, parse_scene_vars, scene_var_token,
};
use crate::scene::RenderPass;
use crate::sha256::sha256_bytes;
use crate::telemetry::ShotFraming;
use crate::video::AudioPassthrough;

use super::backend::FrameRenderer;
use super::pipeline::{self, SequenceConfig, run_sequence};
use super::sink::{FrameSink, FrameSinkConfig};
use super::{
    RenderPaths, RenderReport, WriterBatchSpec, build_inline_post_config, check_no_overwrite,
    derive_pass_path, parse_depth_range, plan_shots, resolve_frame_range, resolve_jobs,
    resolve_passes, sidecar_path, spawn_video_writers, validate_resolution, write_manifest,
};

#[derive(Serialize)]
struct BatchItemReport {
    index: usize,
    ok: bool,
    out_path: String,
    manifest_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frame_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Serialize)]
struct BatchReport {
    schema_version: u32,
    ok: bool,
    scene: String,
    batch_file: String,
    total: usize,
    succeeded: usize,
    failed: usize,
    reused_renderer: bool,
    retained_meshes: usize,
    models_loaded: Vec<String>,
    elapsed_seconds: f64,
    items: Vec<BatchItemReport>,
}

fn load_batch_rows(path: &Path) -> Result<Vec<serde_json::Map<String, Value>>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read --batch file {}", path.display()))?;
    let parsed: Value = serde_json::from_str(&raw)
        .with_context(|| format!("invalid JSON in --batch file {}", path.display()))?;
    let arr = match parsed {
        Value::Array(a) => a,
        Value::Object(mut obj) => match obj.remove("rows") {
            Some(Value::Array(a)) => a,
            _ => bail!("--batch JSON must be an array of objects or `{{\"rows\": [...]}}`"),
        },
        _ => bail!("--batch JSON must be an array of objects or `{{\"rows\": [...]}}`"),
    };
    if arr.is_empty() {
        bail!("--batch file contains no rows");
    }
    let mut rows = Vec::with_capacity(arr.len());
    for (i, item) in arr.into_iter().enumerate() {
        match item {
            Value::Object(m) => rows.push(m),
            _ => bail!("--batch row {i} must be a JSON object"),
        }
    }
    Ok(rows)
}

fn validate_token_value(key: &str, token: &str) -> Result<()> {
    if token.is_empty() {
        bail!("--batch output template token {{{key}}} resolved to an empty string");
    }
    if token == "." || token == ".." || token.contains("..") {
        bail!("--batch token {{{key}}} contains forbidden `..` path component: {token:?}");
    }
    if token.contains('/') || token.contains('\\') || token.contains('\0') {
        bail!("--batch token {{{key}}} must not contain path separators or NUL bytes: {token:?}");
    }
    Ok(())
}

pub(crate) fn expand_batch_template(
    template: &str,
    row_vars: &SceneVars,
    index_1based: usize,
) -> Result<PathBuf> {
    let mut out = String::with_capacity(template.len() + 16);
    let mut chars = template.chars().peekable();
    let mut used_placeholder = false;
    while let Some(ch) = chars.next() {
        if ch == '{' {
            let mut key = String::new();
            let mut closed = false;
            for kc in chars.by_ref() {
                if kc == '}' {
                    closed = true;
                    break;
                }
                key.push(kc);
            }
            if !closed || key.is_empty() {
                bail!("invalid placeholder in --out template {template:?}");
            }
            used_placeholder = true;
            if key == "index" {
                out.push_str(&format!("{index_1based:03}"));
            } else {
                let val = row_vars.get(&key).ok_or_else(|| {
                    anyhow::anyhow!(
                        "--out template references {{{key}}}, but key {key:?} is missing in batch row {index_1based}"
                    )
                })?;
                let tok = scene_var_token(val);
                validate_token_value(&key, &tok)?;
                out.push_str(&tok);
            }
        } else {
            out.push(ch);
        }
    }
    if !used_placeholder {
        bail!(
            "--batch requires at least one placeholder in --out (e.g. `renders/{{name}}.mp4` or `renders/row-{{index}}.mp4`)"
        );
    }
    Ok(PathBuf::from(out))
}

fn default_batch_template(scene_stem: &str, passes: &[RenderPass], is_multi: bool) -> String {
    let pass_tag = if is_multi {
        "multi"
    } else {
        passes[0].as_str()
    };
    format!("renders/{scene_stem}-{pass_tag}-{{index}}.mp4")
}

struct PreparedRow {
    index: usize,
    vars: SceneVars,
    base_out: PathBuf,
    paths: RenderPaths,
}

pub(super) fn run_batch_render(args: RenderArgs, effective_shutter: u32) -> Result<()> {
    let batch_started = Instant::now();
    let batch_path = args
        .batch
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("missing --batch path"))?;
    let rows = load_batch_rows(batch_path)?;
    let base_vars = parse_scene_vars(&args.vars)?;
    let depth_range = parse_depth_range(args.depth_range.as_deref())?;
    let depth_range_json = depth_range.map(|(n, f)| [n, f]);

    let passes = resolve_passes(args.pass, args.passes.clone());
    let is_multi_pass = passes.len() > 1;
    let solo_clean = !is_multi_pass && passes[0].is_clean();

    let scene_name = args.scene.display().to_string();
    let scene_source = std::fs::read_to_string(&args.scene)
        .with_context(|| format!("failed to read scene file {scene_name}"))?;
    let scene_sha256 = sha256_bytes(scene_source.as_bytes());
    let scene_stem = args
        .scene
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("scene");
    let out_template = args
        .out
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| default_batch_template(scene_stem, &passes, is_multi_pass));

    // Pre-resolve every row's variables and target paths before touching GPU/ffmpeg.
    let mut prepared = Vec::with_capacity(rows.len());
    let mut seen_outputs = HashSet::new();
    let mut guarded_paths = Vec::new();
    for (idx0, row) in rows.iter().enumerate() {
        let index = idx0 + 1;
        let vars = merge_scene_vars_json(&base_vars, row)
            .with_context(|| format!("--batch row {index}"))?;
        let base_out = expand_batch_template(&out_template, &vars, index)?;
        if !seen_outputs.insert(base_out.clone()) {
            bail!(
                "--batch rows produce duplicate output path: {} (use unique {{name}} or {{index}})",
                base_out.display()
            );
        }
        let pass_video_paths: Vec<PathBuf> = passes
            .iter()
            .map(|&p| derive_pass_path(&base_out, p, is_multi_pass))
            .collect();
        let paths = RenderPaths {
            sheet_out_path: sidecar_path(&base_out, "sheet.png"),
            cuts_out_path: sidecar_path(&base_out, "cuts.png"),
            manifest_path: sidecar_path(&base_out, "json"),
            pass_video_paths,
        };
        guarded_paths.push(paths.manifest_path.clone());
        if !args.no_video {
            for p in &paths.pass_video_paths {
                guarded_paths.push(p.clone());
            }
        }
        if args.contact_sheet || args.draft {
            guarded_paths.push(paths.sheet_out_path.clone());
        }
        if args.cuts {
            guarded_paths.push(paths.cuts_out_path.clone());
        }
        prepared.push(PreparedRow {
            index,
            vars,
            base_out,
            paths,
        });
    }
    let guarded_refs: Vec<&Path> = guarded_paths.iter().map(PathBuf::as_path).collect();
    check_no_overwrite(&guarded_refs, args.force)?;

    let scene_root = match args.scene.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let registry = Arc::new(AssetRegistry::new(scene_root, args.assets_dir.clone()));

    let mut cached_renderer: Option<(u32, u32, bool, FrameRenderer)> = None;
    let mut reused_renderer = false;
    let mut items = Vec::with_capacity(prepared.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;

    let eval_pass = if solo_clean {
        RenderPass::Clean
    } else {
        RenderPass::Guide
    };

    for row in prepared {
        let row_started = Instant::now();
        let row_res: Result<RenderReport> = (|| {
            let mut rt = SceneRuntime::load_source_with_registry_and_vars(
                &scene_name,
                &scene_source,
                Arc::clone(&registry),
                &row.vars,
            )?;
            rt.set_transparent_bg(args.transparent);
            let fps = rt.info.fps;
            let inline_post = build_inline_post_config(&args, fps)?;
            if inline_post.is_some() && !passes.contains(&RenderPass::Guide) {
                bail!("--post-preset / --post-shader / --post-lut require the `guide` pass");
            }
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
            validate_resolution(width, height, !args.no_video)?;

            let (start_frame, count, _) = resolve_frame_range(&args, &rt)?;
            let mut effective_jobs = resolve_jobs(args.jobs, count)?;
            let shot_plan = plan_shots(&rt, start_frame, start_frame + count);
            let want_sheet = args.contact_sheet || args.draft;
            let cut_strip = args.cuts.then(|| {
                CutStripCollector::new(start_frame, count, &shot_plan.cuts_all, width, height)
            });

            #[cfg(feature = "overlay-2d")]
            let has_overlay = rt.has_overlay();
            #[cfg(not(feature = "overlay-2d"))]
            let has_overlay = false;
            let has_transitions = pipeline::has_transitions_in_range(&rt, start_frame, count);
            let has_data_lossless = args.data_lossless && passes.iter().any(|p| !p.is_visual());
            let prefer_nv12 = !args.no_video
                && !has_data_lossless
                && !has_transitions
                && !args.codec.requires_rgba()
                && !args.transparent
                && width.is_multiple_of(2)
                && height.is_multiple_of(2);

            let can_reuse = cached_renderer
                .as_ref()
                .is_some_and(|(w, h, nv, _)| *w == width && *h == height && *nv == prefer_nv12);
            if !can_reuse {
                let mut r = FrameRenderer::open_with_options(
                    width,
                    height,
                    args.software,
                    args.cpu_raster,
                    args.msaa,
                    effective_jobs,
                    prefer_nv12,
                );
                r.set_shadow_mode(args.shadows);
                if let Some(ref ip) = inline_post {
                    r.configure_inline_post(ip)?;
                }
                cached_renderer = Some((width, height, prefer_nv12, r));
            } else {
                reused_renderer = true;
                if let Some((_, _, _, r)) = cached_renderer.as_mut() {
                    r.set_shadow_mode(args.shadows);
                    if let Some(ref ip) = inline_post {
                        r.configure_inline_post(ip)?;
                    }
                }
            }
            let (_, _, _, renderer) = cached_renderer.as_mut().expect("renderer initialized");
            if (has_overlay && !has_transitions && renderer.is_gpu()) || effective_shutter > 1 {
                effective_jobs = 1;
            }
            if args.jobs.is_none() && count >= 30 && renderer.is_gpu() {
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
                let wav_path = row.paths.pass_video_paths[0].with_extension("mix-tmp.wav");
                let audit_rep = super::mix_scene_audio_to_wav(
                    &rt,
                    &registry,
                    start_frame,
                    count,
                    fps,
                    &wav_path,
                )?;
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
                &WriterBatchSpec {
                    passes: &passes,
                    pass_video_paths: &row.paths.pass_video_paths,
                    width,
                    height,
                    fps,
                    frame_count: count,
                    pixel_format,
                    audio_source: audio_source.as_ref(),
                },
            )?;
            let encoder_used = writers
                .first()
                .and_then(|w| w.as_ref())
                .map(|w| w.encoder().to_string());

            let mut framing_records: Vec<ShotFraming> =
                Vec::with_capacity(shot_plan.midpoint_shots.len());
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
                FrameSinkConfig {
                    pixel_format,
                    width,
                    height,
                    fps,
                },
            );

            let seq_cfg = SequenceConfig {
                scene_name: &scene_name,
                scene_source: &scene_source,
                vars: &row.vars,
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
                shutter: effective_shutter,
                shutter_angle: args.shutter_angle,
                transparent: args.transparent,
            };
            run_sequence(renderer, &mut rt, &mut sink, &seq_cfg, &mut framing_records)?;

            let sink_out = sink.finish(
                &passes,
                &row.paths.pass_video_paths,
                &row.paths.sheet_out_path,
                &row.paths.cuts_out_path,
            )?;
            if let Some(wav) = temp_audio_cleanup {
                let _ = std::fs::remove_file(wav);
            }
            framing_records.sort_by_key(|f| f.shot);
            let (retained_meshes, models_loaded) = registry.retained_summary();

            let report = RenderReport {
                schema_version: SCHEMA_VERSION,
                ok: true,
                scene: rt.path,
                scene_sha256: scene_sha256.clone(),
                pass: sink_out.pass_outputs[0].pass.clone(),
                width,
                height,
                fps,
                start_frame,
                frame_count: count,
                jobs: effective_jobs,
                msaa,
                shutter: effective_shutter,
                guides: args.guides,
                shadows: args.shadows.as_str().to_string(),
                data_lossless: args.data_lossless,
                post_passes: inline_post
                    .as_ref()
                    .map_or(0, crate::gpu::InlinePostConfig::pass_count),
                post_uses_gbuffer: inline_post
                    .as_ref()
                    .is_some_and(crate::gpu::InlinePostConfig::uses_gbuffer),
                depth_range: depth_range_json,
                zero_copy_readback: zero_copy,
                encoder: encoder_used,
                adapter,
                video_path: sink_out.pass_outputs[0].video_path.clone(),
                video_sha256: sink_out.pass_outputs[0].video_sha256.clone(),
                still_path: None,
                contact_sheet_path: sink_out
                    .sheet_path
                    .as_ref()
                    .map(|p| p.display().to_string()),
                cuts_path: sink_out.cuts_path.as_ref().map(|p| p.display().to_string()),
                manifest_path: Some(row.paths.manifest_path.display().to_string()),
                video: sink_out.pass_outputs[0].video.clone(),
                pass_outputs: sink_out.pass_outputs,
                framing: framing_records,
                audit: sink_out.audit,
                audio_audit,
                vars: if row.vars.is_empty() {
                    None
                } else {
                    Some(row.vars.clone())
                },
                cache_hit_shots: None,
                cache_miss_shots: None,
                retained_meshes,
                models_loaded,
                elapsed_seconds: row_started.elapsed().as_secs_f64(),
            };
            write_manifest(&row.paths.manifest_path, &report)?;
            Ok(report)
        })();

        match row_res {
            Ok(rep) => {
                succeeded += 1;
                items.push(BatchItemReport {
                    index: row.index,
                    ok: true,
                    out_path: row.base_out.display().to_string(),
                    manifest_path: row.paths.manifest_path.display().to_string(),
                    video_sha256: rep.video_sha256,
                    frame_count: Some(rep.frame_count),
                    elapsed_seconds: Some(rep.elapsed_seconds),
                    error: None,
                });
            }
            Err(err) => {
                failed += 1;
                let msg = format!("{err:#}");
                items.push(BatchItemReport {
                    index: row.index,
                    ok: false,
                    out_path: row.base_out.display().to_string(),
                    manifest_path: row.paths.manifest_path.display().to_string(),
                    video_sha256: None,
                    frame_count: None,
                    elapsed_seconds: Some(row_started.elapsed().as_secs_f64()),
                    error: Some(msg.clone()),
                });
                if !args.batch_continue {
                    bail!(
                        "--batch row {} failed ({}): {msg}",
                        row.index,
                        row.base_out.display()
                    );
                }
            }
        }
    }

    let (retained_meshes, models_loaded) = registry.retained_summary();
    let report = BatchReport {
        schema_version: SCHEMA_VERSION,
        ok: failed == 0,
        scene: scene_name,
        batch_file: batch_path.display().to_string(),
        total: items.len(),
        succeeded,
        failed,
        reused_renderer,
        retained_meshes,
        models_loaded,
        elapsed_seconds: batch_started.elapsed().as_secs_f64(),
        items,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "batch: {}/{} ok (failed={}) | reused_renderer={} | {:.2}s",
            report.succeeded,
            report.total,
            report.failed,
            report.reused_renderer,
            report.elapsed_seconds
        );
        for it in &report.items {
            if it.ok {
                println!(
                    "  [{:03}] OK   {} ({:.2}s)",
                    it.index,
                    it.out_path,
                    it.elapsed_seconds.unwrap_or(0.0)
                );
            } else {
                println!(
                    "  [{:03}] FAIL {} — {}",
                    it.index,
                    it.out_path,
                    it.error.as_deref().unwrap_or("error")
                );
            }
        }
    }
    if failed > 0 {
        bail!("--batch finished with {failed} failed row(s)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lua_rt::SceneVar;

    #[test]
    fn expands_batch_template_and_blocks_traversal() {
        let mut vars = SceneVars::new();
        vars.insert("name".into(), SceneVar::String("promo_en".into()));
        vars.insert("id".into(), SceneVar::Number(7.0));
        let p = expand_batch_template("renders/{name}-{id}-{index}.mp4", &vars, 2).unwrap();
        assert_eq!(p, PathBuf::from("renders/promo_en-7-002.mp4"));

        // Path traversal / separators must be rejected.
        vars.insert("name".into(), SceneVar::String("../evil".into()));
        assert!(expand_batch_template("renders/{name}.mp4", &vars, 1).is_err());
        vars.insert("name".into(), SceneVar::String("a/b".into()));
        assert!(expand_batch_template("renders/{name}.mp4", &vars, 1).is_err());
        // Missing placeholder or missing key must fail.
        assert!(expand_batch_template("renders/static.mp4", &vars, 1).is_err());
        assert!(expand_batch_template("renders/{missing}.mp4", &vars, 1).is_err());
    }
}
