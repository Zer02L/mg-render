//! Content-addressed shot cache (`--cache <dir>`) and lossless `ffmpeg -f concat` assembly.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::scene::{RenderPass, ShadowMode};
use crate::sha256::sha256_bytes;
use crate::video::verify_mp4_ext;

#[allow(clippy::too_many_arguments)]
pub(super) fn shot_cache_key(
    scene_sha256: &str,
    deps_sha256: &str,
    vars_sha256: &str,
    post_sha256: &str,
    transition_sha256: &str,
    pass: RenderPass,
    width: u32,
    height: u32,
    fps: u32,
    msaa: u32,
    guides: bool,
    shadows: ShadowMode,
    data_lossless: bool,
    depth_range: Option<(f32, f32)>,
    shot_num: usize,
    first: usize,
    frames: usize,
    encoder: &str,
) -> String {
    let payload = format!(
        "v={}|scene={scene_sha256}|deps={deps_sha256}|vars={vars_sha256}|post={post_sha256}|tr={transition_sha256}|pass={}|res={width}x{height}|fps={fps}|msaa={msaa}|guides={guides}|shadows={}|lossless={data_lossless}|depth={depth_range:?}|shot={shot_num}:{first}+{frames}|enc={encoder}",
        env!("CARGO_PKG_VERSION"),
        pass.as_str(),
        shadows.as_str(),
    );
    sha256_bytes(payload.as_bytes())
}

pub(super) fn shot_cache_path(cache_dir: &Path, key: &str) -> PathBuf {
    cache_dir.join(format!("shot-{}.mp4", &key[..24.min(key.len())]))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn concat_mp4_segments(
    ffmpeg: &Path,
    ffprobe: &Path,
    segments: &[PathBuf],
    out_path: &Path,
    fps: u32,
    expected_frames: usize,
    width: u32,
    height: u32,
    audio_wav: Option<&Path>,
) -> Result<crate::video::VideoProbeMeta> {
    if segments.is_empty() {
        bail!("cannot concatenate zero cached shot segments");
    }
    let list_path = out_path.with_extension("concat.txt");
    let mut list_txt = String::new();
    for seg in segments {
        let abs = seg.canonicalize().unwrap_or_else(|_| seg.to_path_buf());
        let escaped = abs.display().to_string().replace('\'', "'\\''");
        list_txt.push_str(&format!("file '{escaped}'\n"));
    }
    std::fs::write(&list_path, &list_txt)
        .with_context(|| format!("failed to write concat list {}", list_path.display()))?;

    let tmp_out = out_path.with_extension("concat-tmp.mp4");
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-y", "-f", "concat", "-safe", "0", "-i"])
        .arg(&list_path);
    if let Some(wav) = audio_wav {
        let dur_sec = expected_frames as f64 / fps.max(1) as f64;
        cmd.args(["-t", &format!("{dur_sec:.6}")])
            .arg("-i")
            .arg(wav)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "copy",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
            ]);
    } else {
        cmd.args(["-c", "copy", "-movflags", "+faststart"]);
    }
    let status = cmd.arg(&tmp_out).output();
    let _ = std::fs::remove_file(&list_path);

    let out = status.with_context(|| format!("failed to spawn ffmpeg ({})", ffmpeg.display()))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp_out);
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("ffmpeg concat failed: {}", stderr.trim());
    }
    std::fs::rename(&tmp_out, out_path).with_context(|| {
        format!(
            "failed to move concatenated MP4 {} to {}",
            tmp_out.display(),
            out_path.display()
        )
    })?;
    let rate = format!("{fps}/1");
    verify_mp4_ext(
        ffprobe,
        out_path,
        width,
        height,
        &rate,
        fps as f64,
        expected_frames,
        audio_wav.is_some(),
        "h264",
    )
}
