use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, Serialize)]
pub struct VideoProbeMeta {
    pub codec_name: String,
    pub width: u32,
    pub height: u32,
    pub r_frame_rate: String,
    pub nb_read_frames: u64,
    pub duration: f64,
    pub color_space: String,
}

#[derive(Deserialize)]
struct FfprobeOut {
    streams: Vec<FfprobeStream>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: String,
    codec_name: String,
    width: u32,
    height: u32,
    r_frame_rate: String,
    #[serde(default)]
    nb_frames: Option<String>,
    #[serde(default)]
    nb_read_frames: Option<String>,
    duration: String,
    #[serde(default)]
    color_space: String,
}

fn run_ffprobe_streams(ffprobe: &Path, path: &Path, count_frames: bool) -> Result<FfprobeOut> {
    let mut cmd = Command::new(ffprobe);
    cmd.args(["-v", "error"]);
    if count_frames {
        cmd.arg("-count_frames");
    }
    let entries = if count_frames {
        "stream=codec_type,codec_name,width,height,r_frame_rate,nb_read_frames,duration,color_space"
    } else {
        "stream=codec_type,codec_name,width,height,r_frame_rate,nb_frames,duration,color_space"
    };
    cmd.args(["-of", "json", "-show_entries", entries])
        .arg(path);
    let out = cmd
        .output()
        .with_context(|| format!("failed to run ffprobe on {}", path.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("ffprobe failed: {}", stderr.trim());
    }
    serde_json::from_slice(&out.stdout).context("failed to parse ffprobe JSON output")
}

pub(crate) fn verify_mp4(
    ffprobe: &Path,
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
) -> Result<VideoProbeMeta> {
    // Fast header-based verification first; fall back to full `-count_frames` only if `nb_frames` is absent.
    let mut parsed = run_ffprobe_streams(ffprobe, path, false)?;
    if parsed.streams.len() != 1 || parsed.streams[0].codec_type != "video" {
        bail!(
            "expected exactly 1 silent video stream (0 audio) in MP4, found {} stream(s)",
            parsed.streams.len()
        );
    }
    let header_frames = parsed.streams[0]
        .nb_frames
        .as_deref()
        .and_then(|v| v.parse::<u64>().ok());
    let nb_read_frames = match header_frames {
        Some(n) => n,
        None => {
            parsed = run_ffprobe_streams(ffprobe, path, true)?;
            if parsed.streams.len() != 1 || parsed.streams[0].codec_type != "video" {
                bail!(
                    "expected exactly 1 silent video stream (0 audio) in MP4, found {} stream(s)",
                    parsed.streams.len()
                );
            }
            parsed.streams[0]
                .nb_read_frames
                .as_deref()
                .ok_or_else(|| anyhow!("missing nb_read_frames from ffprobe"))?
                .parse()
                .context("invalid nb_read_frames from ffprobe")?
        }
    };
    let s = &parsed.streams[0];
    let duration: f64 = s
        .duration
        .parse()
        .context("invalid duration from ffprobe")?;
    let expected_rate = format!("{fps}/1");
    let expected_dur = frame_count as f64 / fps as f64;

    if s.codec_name != "h264"
        || s.width != width
        || s.height != height
        || s.r_frame_rate != expected_rate
        || nb_read_frames != frame_count as u64
        || s.color_space != "bt709"
        || (duration - expected_dur).abs() > 0.001
    {
        bail!(
            "ffprobe verification mismatch: got codec={} {}x{} rate={} frames={} dur={:.4} cs={}, \
             expected h264 {}x{} rate={} frames={} dur={:.4} cs=bt709",
            s.codec_name,
            s.width,
            s.height,
            s.r_frame_rate,
            nb_read_frames,
            duration,
            s.color_space,
            width,
            height,
            expected_rate,
            frame_count,
            expected_dur
        );
    }

    Ok(VideoProbeMeta {
        codec_name: s.codec_name.clone(),
        width: s.width,
        height: s.height,
        r_frame_rate: s.r_frame_rate.clone(),
        nb_read_frames,
        duration,
        color_space: s.color_space.clone(),
    })
}
