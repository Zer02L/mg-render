//! `mg-render concat` — losslessly assemble MP4 shards from `--shard i/N` (plus optional scene audio).

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::PathBuf;
use std::time::Instant;

use crate::cli::{ConcatArgs, SCHEMA_VERSION};
use crate::sha256::sha256_file;
use crate::video::{VideoProbeMeta, find_ffmpeg_ffprobe, probe_input_video};

use super::check_no_overwrite;
use super::render::{ConcatSpec, concat_mp4_segments};

#[derive(Serialize)]
struct ConcatReport {
    schema_version: u32,
    ok: bool,
    inputs: Vec<String>,
    out_path: String,
    video_sha256: String,
    frame_count: usize,
    width: u32,
    height: u32,
    fps: u32,
    audio_muxed: bool,
    video: VideoProbeMeta,
    elapsed_seconds: f64,
}

pub(crate) fn cmd_concat(args: ConcatArgs) -> Result<()> {
    let started = Instant::now();
    if args.inputs.len() < 2 {
        bail!("concat requires at least 2 input MP4 files");
    }
    check_no_overwrite(&[args.out.as_path()], args.force)?;
    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;

    let mut width = 0u32;
    let mut height = 0u32;
    let mut fps = 0u32;
    let mut total_frames = 0usize;

    for (idx, p) in args.inputs.iter().enumerate() {
        let meta = probe_input_video(&ffprobe, p)
            .with_context(|| format!("failed to probe concat input {}", p.display()))?;
        let pf = meta.fps.round().max(1.0) as u32;
        if idx == 0 {
            width = meta.width;
            height = meta.height;
            fps = pf;
        } else if meta.width != width || meta.height != height || pf != fps {
            bail!(
                "concat input {} ({}x{} @ {} fps) does not match first segment ({width}x{height} @ {fps} fps)",
                p.display(),
                meta.width,
                meta.height,
                pf
            );
        }
        let frames = match meta.nb_frames {
            Some(n) if n > 0 => n as usize,
            _ => (meta.duration * meta.fps).round().max(0.0) as usize,
        };
        total_frames += frames;
    }

    if total_frames == 0 {
        bail!("concat inputs contain zero total frames");
    }

    #[cfg(feature = "audio-mix")]
    let temp_wav: Option<PathBuf> = if let Some(ref scene_path) = args.audio_scene {
        let vars = crate::lua_rt::parse_scene_vars(&args.vars)?;
        let rt =
            crate::lua_rt::SceneRuntime::load_file_with_assets_and_vars(scene_path, None, &vars)?;
        if rt.audio_clips.is_empty() {
            None
        } else {
            let reg = rt.asset_registry();
            let total_samples = ((total_frames as f64) * (crate::audio_mix::MIX_SAMPLE_RATE as f64)
                / (fps.max(1) as f64))
                .round() as usize;
            let (mixed, _) = crate::audio_mix::mix_audio_clips_with_master(
                &rt.audio_clips,
                &reg,
                total_samples,
                Some(&ffmpeg),
                rt.audio_master.as_ref(),
            )?;
            let wav = args.out.with_extension("concat-mix-tmp.wav");
            crate::audio_mix::write_wav_i16_atomic(
                &wav,
                &mixed,
                crate::audio_mix::MIX_SAMPLE_RATE,
            )?;
            Some(wav)
        }
    } else {
        None
    };
    #[cfg(not(feature = "audio-mix"))]
    let temp_wav: Option<PathBuf> = {
        if args.audio_scene.is_some() {
            bail!("--audio-scene requires compiling with the `audio-mix` feature");
        }
        None
    };

    if let Some(parent) = args.out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let video = concat_mp4_segments(&ConcatSpec {
        ffmpeg: &ffmpeg,
        ffprobe: &ffprobe,
        segments: &args.inputs,
        out_path: &args.out,
        fps,
        expected_frames: total_frames,
        width,
        height,
        audio_wav: temp_wav.as_deref(),
    })?;
    let audio_muxed = temp_wav.is_some();
    if let Some(wav) = temp_wav {
        let _ = std::fs::remove_file(wav);
    }

    let video_sha256 = sha256_file(&args.out)?;
    let report = ConcatReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        inputs: args
            .inputs
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        out_path: args.out.display().to_string(),
        video_sha256,
        frame_count: total_frames,
        width,
        height,
        fps,
        audio_muxed,
        video,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "concatenated {} shard(s) -> {} ({width}x{height} @ {fps} fps, {total_frames} frames, audio={audio_muxed}, {:.2}s)",
            args.inputs.len(),
            report.out_path,
            report.elapsed_seconds
        );
    }
    Ok(())
}
