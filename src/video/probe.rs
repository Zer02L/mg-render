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

#[derive(Clone, Debug, Serialize)]
pub struct InputVideoMeta {
    pub codec_name: String,
    pub width: u32,
    pub height: u32,
    pub r_frame_rate: String,
    pub fps_num: u32,
    pub fps_den: u32,
    pub fps: f64,
    pub nb_frames: Option<u64>,
    pub duration: f64,
    pub start_time: f64,
    pub audio_start_time: Option<f64>,
    pub has_audio: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioMediaMeta {
    pub has_audio: bool,
    pub audio_start_time: f64,
    pub duration: f64,
    pub video_fps: Option<f64>,
    pub video_frames: Option<usize>,
}

#[derive(Deserialize)]
struct FfprobeOut {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    #[serde(default)]
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    #[serde(default)]
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: String,
    #[serde(default)]
    codec_name: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    r_frame_rate: String,
    #[serde(default)]
    nb_frames: Option<String>,
    #[serde(default)]
    nb_read_frames: Option<String>,
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    start_time: Option<String>,
    #[serde(default)]
    color_space: String,
}

fn parse_rate(rate: &str) -> Result<(u32, u32)> {
    let (num_s, den_s) = rate
        .split_once('/')
        .ok_or_else(|| anyhow!("invalid r_frame_rate {rate:?} from ffprobe"))?;
    let num: u32 = num_s
        .parse()
        .with_context(|| format!("invalid frame rate numerator in {rate:?}"))?;
    let den: u32 = den_s
        .parse()
        .with_context(|| format!("invalid frame rate denominator in {rate:?}"))?;
    if num == 0 || den == 0 {
        bail!("invalid zero frame rate {rate:?} from ffprobe");
    }
    Ok((num, den))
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
        "stream=codec_type,codec_name,width,height,r_frame_rate,nb_frames,duration,start_time,color_space"
    };
    cmd.args(["-of", "json", "-show_entries", entries]);
    if !count_frames {
        cmd.args(["-show_entries", "format=duration"]);
    }
    cmd.arg(path);
    let out = cmd
        .output()
        .with_context(|| format!("failed to run ffprobe on {}", path.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("ffprobe failed: {}", stderr.trim());
    }
    serde_json::from_slice(&out.stdout).context("failed to parse ffprobe JSON output")
}

pub fn probe_input_video(ffprobe: &Path, path: &Path) -> Result<InputVideoMeta> {
    if !path.is_file() {
        bail!("input video not found: {}", path.display());
    }
    let parsed = run_ffprobe_streams(ffprobe, path, false)?;
    let audio_stream = parsed.streams.iter().find(|s| s.codec_type == "audio");
    let has_audio = audio_stream.is_some();
    let audio_start_time = audio_stream
        .and_then(|s| s.start_time.as_deref())
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|t| t.is_finite());
    let v = parsed
        .streams
        .iter()
        .find(|s| s.codec_type == "video")
        .ok_or_else(|| anyhow!("no video stream found in {}", path.display()))?;
    if v.width == 0 || v.height == 0 {
        bail!(
            "invalid video dimensions {}x{} in {}",
            v.width,
            v.height,
            path.display()
        );
    }
    let (fps_num, fps_den) = parse_rate(&v.r_frame_rate)?;
    let fps = fps_num as f64 / fps_den as f64;
    let nb_frames = v.nb_frames.as_deref().and_then(|s| s.parse::<u64>().ok());
    let stream_dur = v.duration.as_deref().and_then(|s| s.parse::<f64>().ok());
    let fmt_dur = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok());
    let duration = stream_dur
        .or(fmt_dur)
        .or_else(|| nb_frames.map(|n| n as f64 / fps))
        .unwrap_or(0.0);
    let start_time = v
        .start_time
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|t| t.is_finite())
        .unwrap_or(0.0);

    Ok(InputVideoMeta {
        codec_name: v.codec_name.clone(),
        width: v.width,
        height: v.height,
        r_frame_rate: v.r_frame_rate.clone(),
        fps_num,
        fps_den,
        fps,
        nb_frames,
        duration,
        start_time,
        audio_start_time,
        has_audio,
    })
}

/// Probe either a video file with audio or a standalone audio file (`.wav`, `.mp3`, `.m4a`, `.ogg`, `.flac`).
pub fn probe_audio_media(ffprobe: &Path, path: &Path) -> Result<AudioMediaMeta> {
    if !path.is_file() {
        bail!("input media not found: {}", path.display());
    }
    let parsed = run_ffprobe_streams(ffprobe, path, false)?;
    let audio_stream = parsed.streams.iter().find(|s| s.codec_type == "audio");
    let Some(a) = audio_stream else {
        return Ok(AudioMediaMeta {
            has_audio: false,
            audio_start_time: 0.0,
            duration: 0.0,
            video_fps: None,
            video_frames: None,
        });
    };
    let audio_start_time = a
        .start_time
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|t| t.is_finite())
        .unwrap_or(0.0);
    let video_stream = parsed.streams.iter().find(|s| s.codec_type == "video");
    let video_fps = video_stream
        .and_then(|v| parse_rate(&v.r_frame_rate).ok())
        .map(|(n, d)| n as f64 / d as f64);
    let video_frames = video_stream
        .and_then(|v| v.nb_frames.as_deref())
        .and_then(|s| s.parse::<usize>().ok());
    let fmt_dur = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok());
    let a_dur = a.duration.as_deref().and_then(|s| s.parse::<f64>().ok());
    let v_dur = video_stream
        .and_then(|v| v.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok());
    let duration = a_dur.or(v_dur).or(fmt_dur).unwrap_or(0.0);

    Ok(AudioMediaMeta {
        has_audio: true,
        audio_start_time,
        duration,
        video_fps,
        video_frames,
    })
}

#[allow(
    clippy::too_many_arguments,
    reason = "ffprobe parser passes explicit stream expectations"
)]
pub(crate) fn verify_mp4_ext(
    ffprobe: &Path,
    path: &Path,
    width: u32,
    height: u32,
    expected_rate: &str,
    fps_f64: f64,
    frame_count: usize,
    allow_audio: bool,
    expected_codec: &str,
) -> Result<VideoProbeMeta> {
    // Fast header-based verification first; fall back to full `-count_frames` only if `nb_frames` is absent.
    let mut parsed = run_ffprobe_streams(ffprobe, path, false)?;
    let check_stream_counts = |streams: &[FfprobeStream]| -> Result<usize> {
        let video_count = streams.iter().filter(|s| s.codec_type == "video").count();
        let audio_count = streams.iter().filter(|s| s.codec_type == "audio").count();
        let other_count = streams
            .iter()
            .filter(|s| s.codec_type != "video" && s.codec_type != "audio")
            .count();
        if allow_audio {
            if video_count != 1 || audio_count > 1 || other_count > 0 {
                bail!(
                    "expected 1 video stream and 0..=1 audio stream in MP4, found video={video_count} audio={audio_count} other={other_count}"
                );
            }
        } else if streams.len() != 1 || video_count != 1 {
            bail!(
                "expected exactly 1 silent video stream (0 audio) in MP4, found {} stream(s)",
                streams.len()
            );
        }
        streams
            .iter()
            .position(|s| s.codec_type == "video")
            .ok_or_else(|| anyhow!("missing video stream in MP4"))
    };

    let mut v_idx = check_stream_counts(&parsed.streams)?;
    let header_frames = parsed.streams[v_idx]
        .nb_frames
        .as_deref()
        .and_then(|v| v.parse::<u64>().ok());
    let nb_read_frames = match header_frames {
        Some(n) => n,
        None => {
            parsed = run_ffprobe_streams(ffprobe, path, true)?;
            v_idx = check_stream_counts(&parsed.streams)?;
            parsed.streams[v_idx]
                .nb_read_frames
                .as_deref()
                .ok_or_else(|| anyhow!("missing nb_read_frames from ffprobe"))?
                .parse()
                .context("invalid nb_read_frames from ffprobe")?
        }
    };
    let s = &parsed.streams[v_idx];
    let duration: f64 = s
        .duration
        .as_deref()
        .ok_or_else(|| anyhow!("missing video duration from ffprobe"))?
        .parse()
        .context("invalid duration from ffprobe")?;
    let expected_dur = frame_count as f64 / fps_f64.max(1e-6);
    let is_gif = expected_codec == "gif";
    let is_bt709_mp4 = expected_codec == "h264" || expected_codec == "hevc";
    let dur_tol = if allow_audio || is_gif || expected_codec == "vp9" {
        0.12
    } else {
        0.002
    };

    let rate_ok = is_gif || s.r_frame_rate == expected_rate;
    let cs_ok = !is_bt709_mp4 || s.color_space == "bt709";
    if s.codec_name != expected_codec
        || s.width != width
        || s.height != height
        || !rate_ok
        || nb_read_frames != frame_count as u64
        || !cs_ok
        || (duration - expected_dur).abs() > dur_tol
    {
        bail!(
            "ffprobe verification mismatch: got codec={} {}x{} rate={} frames={} dur={:.4} cs={}, \
             expected {} {}x{} rate={} frames={} dur={:.4} cs={}",
            s.codec_name,
            s.width,
            s.height,
            s.r_frame_rate,
            nb_read_frames,
            duration,
            s.color_space,
            expected_codec,
            width,
            height,
            expected_rate,
            frame_count,
            expected_dur,
            if is_bt709_mp4 { "bt709" } else { "any" }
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
