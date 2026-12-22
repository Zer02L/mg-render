use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::process::{Command, Stdio};

use crate::cli::{AudioKeysArgs, SCHEMA_VERSION};
use crate::postprod::{
    AudioBand, AudioKeysConfig, PostParams, all_presets, analyze_pcm_stream, build_params_json,
    find_preset, simplify_keyframes_rdp,
};
use crate::video::{find_ffmpeg_ffprobe, probe_audio_media, spawn_stderr_reader};

use super::{check_no_overwrite, write_file_atomic};

const AUDIO_SAMPLE_RATE: u32 = 44100;

#[derive(Serialize)]
struct AudioKeysReport {
    schema_version: u32,
    ok: bool,
    input: String,
    out_path: String,
    slot: String,
    band: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    component: Option<usize>,
    fps: f64,
    start_frame: usize,
    frame_count: usize,
    keyframe_count: usize,
    compression_ratio: f64,
    audio_start_time: f64,
    example_command: String,
}

fn parse_slot_index(slot: &str) -> Result<usize> {
    match slot {
        "params0" => Ok(0),
        "params1" => Ok(1),
        "params2" => Ok(2),
        "params3" => Ok(3),
        "params4" => Ok(4),
        "params5" => Ok(5),
        "params6" => Ok(6),
        "params7" => Ok(7),
        other => bail!("invalid --slot {other:?}; expected params0..params7"),
    }
}

fn band_name(band: AudioBand) -> &'static str {
    match band {
        AudioBand::All => "all",
        AudioBand::Bass => "bass",
        AudioBand::Mid => "mid",
        AudioBand::High => "high",
        AudioBand::Overall => "overall",
    }
}

pub(crate) fn cmd_audio_keys(args: AudioKeysArgs) -> Result<()> {
    let slot_idx = parse_slot_index(&args.slot)?;
    if let Some(c) = args.component {
        if c >= 4 {
            bail!("--component must be in 0..=3 (got {c})");
        }
        if args.band == AudioBand::All {
            bail!("--component requires a single band (--band bass|mid|high|overall)");
        }
    }
    if !args.attack_ms.is_finite() || args.attack_ms <= 0.0 {
        bail!("--attack-ms must be > 0 (got {})", args.attack_ms);
    }
    if !args.release_ms.is_finite() || args.release_ms <= 0.0 {
        bail!("--release-ms must be > 0 (got {})", args.release_ms);
    }
    if !args.simplify.is_finite() || args.simplify < 0.0 {
        bail!("--simplify must be >= 0 (got {})", args.simplify);
    }
    if !args.min.is_finite() || !args.max.is_finite() {
        bail!("--min and --max must be finite numbers");
    }
    if !args.input.is_file() {
        bail!("input file not found: {}", args.input.display());
    }
    check_no_overwrite(&[args.out.as_path()], args.force)?;

    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
    let meta = probe_audio_media(&ffprobe, &args.input)?;
    if !meta.has_audio {
        bail!("no audio stream found in {}", args.input.display());
    }

    let fps = match args.fps {
        Some(f) if f.is_finite() && f > 0.0 => f,
        Some(f) => bail!("--fps must be finite and > 0 (got {f})"),
        None => meta.video_fps.unwrap_or(24.0),
    };
    let start_frame = args.start;
    let frame_count = match args.frames {
        Some(n) if n > 0 => n,
        Some(_) => bail!("--frames must be >= 1"),
        None => {
            if let Some(total) = meta.video_frames {
                if start_frame >= total {
                    bail!("--start {start_frame} outside video range 0..{total}");
                }
                total - start_frame
            } else {
                let start_s = start_frame as f64 / fps;
                let rem = (meta.duration - start_s).max(0.0);
                let n = (rem * fps).round() as usize;
                if n == 0 {
                    bail!(
                        "input audio duration is too short for --start {start_frame} at {fps} fps"
                    );
                }
                n
            }
        }
    };

    let base_vec = if let Some(ref name) = args.preset {
        let p = find_preset(name).ok_or_else(|| {
            let available: Vec<&str> = all_presets().iter().map(|it| it.name).collect();
            anyhow!(
                "unknown preset {name:?} (available: {})",
                available.join(", ")
            )
        })?;
        let parsed = PostParams::parse_json(
            p.default_params_json,
            &format!("preset:{}:params.json", p.name),
        )?;
        Some(parsed.static_slot(slot_idx))
    } else if let Some(ref path) = args.template {
        let parsed = PostParams::load_file(path)?;
        Some(parsed.static_slot(slot_idx))
    } else {
        None
    };

    let dur_needed =
        ((start_frame + frame_count) as f64 / fps - meta.audio_start_time + 0.1).max(0.1);
    let mut cmd = Command::new(&ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-i"]);
    cmd.arg(&args.input);
    cmd.args([
        "-vn",
        "-t",
        &format!("{dur_needed:.4}"),
        "-ac",
        "1",
        "-ar",
        &AUDIO_SAMPLE_RATE.to_string(),
        "-f",
        "f32le",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "failed to spawn ffmpeg audio decoder ({})",
            ffmpeg.display()
        )
    })?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("failed to open ffmpeg audio stdout"))?;
    let stderr_worker = child.stderr.take().map(spawn_stderr_reader);

    let cfg = AudioKeysConfig {
        fps,
        start_frame,
        frame_count,
        audio_start_time: meta.audio_start_time,
        sample_rate: AUDIO_SAMPLE_RATE,
        attack_ms: args.attack_ms,
        release_ms: args.release_ms,
    };
    let env_res = analyze_pcm_stream(&mut stdout, &cfg);
    drop(stdout);
    let status = child
        .wait()
        .context("failed waiting for ffmpeg audio decoder exit")?;
    let stderr = stderr_worker
        .and_then(|sw| sw.join().ok())
        .unwrap_or_default();
    let env = env_res?;
    if !status.success() {
        bail!(
            "ffmpeg audio decode exited with {status}: {}",
            stderr.trim()
        );
    }

    let simplified = simplify_keyframes_rdp(&env.frames, &env.values, args.simplify);
    let keyframe_count = simplified.len();
    let json_val = build_params_json(
        &args.slot,
        &simplified,
        base_vec,
        args.component,
        args.band,
        args.min,
        args.max,
    );
    let serialized = serde_json::to_string_pretty(&json_val)?;
    write_file_atomic(&args.out, |tmp| {
        std::fs::write(tmp, format!("{serialized}\n").as_bytes())
            .with_context(|| format!("failed to write audio keyframes {}", args.out.display()))
    })?;

    let compression_ratio = if keyframe_count > 0 {
        frame_count as f64 / keyframe_count as f64
    } else {
        1.0
    };
    let preset_flag = args
        .preset
        .as_deref()
        .map_or_else(String::new, |p| format!(" --preset {p}"));
    let example_command = format!(
        "mg-render postprod {}{preset_flag} --params {} --out renders/audio-reactive.mp4",
        args.input.display(),
        args.out.display()
    );
    let rep = AudioKeysReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        input: args.input.display().to_string(),
        out_path: args.out.display().to_string(),
        slot: args.slot,
        band: band_name(args.band).to_string(),
        component: args.component,
        fps,
        start_frame,
        frame_count,
        keyframe_count,
        compression_ratio,
        audio_start_time: meta.audio_start_time,
        example_command,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        println!(
            "audio-keys: {} frames -> {} keyframes ({:.1}x) | slot={} band={}",
            rep.frame_count, rep.keyframe_count, rep.compression_ratio, rep.slot, rep.band
        );
        println!("  wrote: {}", rep.out_path);
        println!("  try:   {}", rep.example_command);
    }
    Ok(())
}
