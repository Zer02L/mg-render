//! Content-addressed per-shot MP4 caching for multi-shot single-pass renders (`--cache <dir>`).

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;
#[cfg(not(feature = "audio-mix"))]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::assets::AssetRegistry;
use crate::cli::RenderArgs;
use crate::gpu::InlinePostConfig;
use crate::lua_rt::{SceneRuntime, vars_sha256};
use crate::scene::RenderPass;
use crate::sha256::sha256_bytes;
use crate::video::{
    VideoConfig, VideoWriter, find_ffmpeg_ffprobe, resolve_video_encoder_for_codec,
};

use super::backend::FrameRenderer;
use super::cache;
#[cfg(feature = "audio-mix")]
use super::mix_scene_audio_to_wav;
use super::pipeline::{self, SequenceConfig, run_sequence};
use super::sink::{FrameSink, FrameSinkConfig};
use super::{
    PassOutputReport, RenderPaths, RenderReport, emit_render_report, resolve_jobs, write_manifest,
};

pub(super) struct CachedRenderRequest<'a> {
    pub(super) args: &'a RenderArgs,
    pub(super) registry: &'a Arc<AssetRegistry>,
    pub(super) scene_name: &'a str,
    pub(super) scene_source: &'a str,
    pub(super) scene_sha256: &'a str,
    pub(super) pass: RenderPass,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps: u32,
    pub(super) depth_range: Option<(f32, f32)>,
    pub(super) inline_post: Option<&'a InlinePostConfig>,
    pub(super) shutter: u32,
    pub(super) cache_dir: &'a Path,
    pub(super) paths: &'a RenderPaths,
    pub(super) started: Instant,
}

pub(super) fn run_cached_render(
    req: &CachedRenderRequest<'_>,
    rt: &mut SceneRuntime,
) -> Result<()> {
    let CachedRenderRequest {
        args,
        registry,
        scene_name,
        scene_source,
        scene_sha256,
        pass,
        width,
        height,
        fps,
        depth_range,
        inline_post,
        shutter,
        cache_dir,
        paths,
        started,
    } = *req;
    std::fs::create_dir_all(cache_dir)
        .with_context(|| format!("failed to create cache dir {}", cache_dir.display()))?;
    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
    let resolved_enc = resolve_video_encoder_for_codec(args.hw, args.codec, args.draft)?;
    let enc_name = resolved_enc
        .selected
        .ffmpeg_encoder_name(args.codec)
        .to_string();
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

    let mut total_segments = 0usize;
    let chunk_size = args.cache_chunk_frames;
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
        let step = if chunk_size > 0 && chunk_size < s.frames {
            chunk_size
        } else {
            s.frames
        };
        let mut offset = 0usize;
        while offset < s.frames {
            let seg_first = s.first + offset;
            let seg_frames = step.min(s.frames - offset);
            offset += seg_frames;
            total_segments += 1;
            let key = cache::shot_cache_key(&cache::ShotCacheKey {
                scene_sha256,
                deps_sha256: &deps_hash,
                vars_sha256: &vars_hash,
                post_sha256: &post_hash,
                transition_sha256: &transition_hash,
                pass,
                width,
                height,
                fps,
                msaa,
                guides: args.guides,
                shadows: args.shadows,
                data_lossless: args.data_lossless && !pass.is_visual(),
                depth_range,
                shot_num: s.shot,
                first: seg_first,
                frames: seg_frames,
                encoder: &enc_name,
                shutter,
                shutter_angle: args.shutter_angle,
            });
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
                    frame_count: seg_frames,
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
                FrameSinkConfig {
                    pixel_format,
                    width,
                    height,
                    fps,
                },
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
                start_frame: seg_first,
                count: seg_frames,
                effective_jobs: if (has_overlay && !has_transitions && renderer.is_gpu())
                    || shutter > 1
                {
                    1
                } else {
                    resolve_jobs(args.jobs, seg_frames)?
                },
                guides: args.guides,
                shadow_mode: args.shadows,
                depth_range,
                post_params: inline_post.map(|ip| &ip.params),
                shutter,
                shutter_angle: args.shutter_angle,
                transparent: false,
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

    let video_meta = cache::concat_mp4_segments(&cache::ConcatSpec {
        ffmpeg: &ffmpeg,
        ffprobe: &ffprobe,
        segments: &segments,
        out_path: out_mp4,
        fps,
        expected_frames: rt.info.total_frames,
        width,
        height,
        audio_wav: temp_audio_wav.as_deref(),
    })?;
    if let Some(wav) = temp_audio_wav {
        let _ = std::fs::remove_file(wav);
    }
    let video_sha = crate::sha256::sha256_file(out_mp4)?;
    if args.cache_max_gb > 0.0 && args.cache_max_gb.is_finite() {
        let max_bytes = (args.cache_max_gb * 1024.0 * 1024.0 * 1024.0) as u64;
        let pruned = cache::prune_cache_lru(cache_dir, max_bytes);
        if pruned > 0 {
            eprintln!(
                "cache: pruned {pruned} old segment(s) (limit {:.2} GiB)",
                args.cache_max_gb
            );
        }
    }
    let seg_label = if chunk_size > 0 {
        "segment(s)"
    } else {
        "shot(s)"
    };
    eprintln!(
        "cache: {cache_hits}/{total_segments} {seg_label} reused from {}",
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
        shutter,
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
        cache_miss_shots: Some(total_segments.saturating_sub(cache_hits)),
        retained_meshes,
        models_loaded,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };
    write_manifest(&paths.manifest_path, &report)?;
    emit_render_report(&report, args.json);
    Ok(())
}
