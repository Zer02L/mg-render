//! `mg-render beats` — fast streaming BPM and onset beat extraction using FFmpeg PCM decode.

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::process::{Command, Stdio};

use crate::cli::{BeatsArgs, SCHEMA_VERSION};
use crate::postprod::{BeatDetectConfig, analyze_beats_stream};
use crate::video::{find_ffmpeg_ffprobe, probe_audio_media, spawn_stderr_reader};

use super::{check_no_overwrite, write_file_atomic};

const BEATS_SAMPLE_RATE: u32 = 44100;

#[derive(Serialize)]
struct BeatsReport {
    schema_version: u32,
    ok: bool,
    input: String,
    duration_sec: f64,
    fps: f64,
    bpm: f64,
    confidence: f64,
    beat_count: usize,
    beats_sec: Vec<f64>,
    beat_frames: Vec<usize>,
    luau_snippet: String,
}

pub(crate) fn cmd_beats(args: BeatsArgs) -> Result<()> {
    if !args.input.is_file() {
        bail!("input file not found: {}", args.input.display());
    }
    if let Some(ref out) = args.out {
        check_no_overwrite(&[out.as_path()], args.force)?;
    }
    if !args.min_bpm.is_finite()
        || !args.max_bpm.is_finite()
        || args.min_bpm < 30.0
        || args.max_bpm <= args.min_bpm
    {
        bail!(
            "invalid BPM bounds: --min-bpm {} --max-bpm {} (expected 30 <= min < max)",
            args.min_bpm,
            args.max_bpm
        );
    }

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

    let mut cmd = Command::new(&ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-i"])
        .arg(&args.input)
        .args([
            "-vn",
            "-ac",
            "1",
            "-ar",
            &BEATS_SAMPLE_RATE.to_string(),
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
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

    let res = analyze_beats_stream(
        &mut stdout,
        &BeatDetectConfig {
            sample_rate: BEATS_SAMPLE_RATE,
            fps,
            min_bpm: args.min_bpm,
            max_bpm: args.max_bpm,
        },
    );
    drop(stdout);
    let status = child
        .wait()
        .context("failed waiting for ffmpeg audio decoder exit")?;
    let stderr = stderr_worker
        .and_then(|sw| sw.join().ok())
        .unwrap_or_default();
    let detected = res?;
    if !status.success() {
        bail!(
            "ffmpeg audio decode exited with {status}: {}",
            stderr.trim()
        );
    }

    let first_offset = detected.beats_sec.first().copied().unwrap_or(0.0);
    let luau_snippet = format!(
        "beat_grid = {{ bpm = {:.1}, offset = {:.3} }}",
        detected.bpm, first_offset
    );
    let rep = BeatsReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        input: args.input.display().to_string(),
        duration_sec: (detected.duration_sec * 1000.0).round() / 1000.0,
        fps,
        bpm: detected.bpm,
        confidence: detected.confidence,
        beat_count: detected.beats_sec.len(),
        beats_sec: detected.beats_sec,
        beat_frames: detected.beat_frames,
        luau_snippet,
    };

    let serialized = serde_json::to_string_pretty(&rep)?;
    if let Some(ref out) = args.out {
        write_file_atomic(out, |tmp| {
            std::fs::write(tmp, format!("{serialized}\n").as_bytes())
                .with_context(|| format!("failed to write beats JSON {}", out.display()))
        })?;
    }

    if args.json {
        println!("{serialized}");
    } else {
        println!(
            "beats: {:.1} bpm (confidence={:.2}) | {} beats over {:.2}s @ {:.2} fps",
            rep.bpm, rep.confidence, rep.beat_count, rep.duration_sec, rep.fps
        );
        println!("  luau: {}", rep.luau_snippet);
        if let Some(ref out) = args.out {
            println!("  wrote: {}", out.display());
        }
    }
    Ok(())
}
