//! Content-addressed shot cache (`--cache <dir>`) and lossless `ffmpeg -f concat` assembly.

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::scene::{RenderPass, ShadowMode};
use crate::sha256::sha256_bytes;
use crate::video::verify_mp4_ext;

pub(super) struct ShotCacheKey<'a> {
    pub(super) scene_sha256: &'a str,
    pub(super) deps_sha256: &'a str,
    pub(super) vars_sha256: &'a str,
    pub(super) post_sha256: &'a str,
    pub(super) transition_sha256: &'a str,
    pub(super) pass: RenderPass,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps: u32,
    pub(super) msaa: u32,
    pub(super) guides: bool,
    pub(super) shadows: ShadowMode,
    pub(super) data_lossless: bool,
    pub(super) depth_range: Option<(f32, f32)>,
    pub(super) shot_num: usize,
    pub(super) first: usize,
    pub(super) frames: usize,
    pub(super) encoder: &'a str,
    pub(super) shutter: u32,
    pub(super) shutter_angle: f32,
}

pub(super) fn shot_cache_key(k: &ShotCacheKey<'_>) -> String {
    let payload = format!(
        "v={}|scene={}|deps={}|vars={}|post={}|tr={}|pass={}|res={}x{}|fps={}|msaa={}|guides={}|shadows={}|lossless={}|depth={:?}|shot={}:{}+{}|enc={}|shutter={}@{:.2}",
        env!("CARGO_PKG_VERSION"),
        k.scene_sha256,
        k.deps_sha256,
        k.vars_sha256,
        k.post_sha256,
        k.transition_sha256,
        k.pass.as_str(),
        k.width,
        k.height,
        k.fps,
        k.msaa,
        k.guides,
        k.shadows.as_str(),
        k.data_lossless,
        k.depth_range,
        k.shot_num,
        k.first,
        k.frames,
        k.encoder,
        k.shutter,
        k.shutter_angle,
    );
    sha256_bytes(payload.as_bytes())
}

pub(super) fn shot_cache_path(cache_dir: &Path, key: &str) -> PathBuf {
    cache_dir.join(format!("shot-{}.mp4", &key[..24.min(key.len())]))
}

/// Prune least-recently-used `shot-*.mp4` cache entries so total size stays within `max_bytes`.
pub(super) fn prune_cache_lru(cache_dir: &Path, max_bytes: u64) -> usize {
    if max_bytes == 0 {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(cache_dir) else {
        return 0;
    };
    let mut entries: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    let mut total = 0u64;
    for ent in rd.flatten() {
        let p = ent.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("shot-") || !name.ends_with(".mp4") {
            continue;
        }
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size = meta.len();
        total = total.saturating_add(size);
        let ts = meta
            .accessed()
            .or_else(|_| meta.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((ts, size, p));
    }
    if total <= max_bytes {
        return 0;
    }
    // Oldest first.
    entries.sort_by_key(|(ts, _, _)| *ts);
    let mut removed = 0usize;
    for (_, size, path) in entries {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(size);
            removed += 1;
        }
    }
    removed
}

pub(crate) struct ConcatSpec<'a> {
    pub(crate) ffmpeg: &'a Path,
    pub(crate) ffprobe: &'a Path,
    pub(crate) segments: &'a [PathBuf],
    pub(crate) out_path: &'a Path,
    pub(crate) fps: u32,
    pub(crate) expected_frames: usize,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) audio_wav: Option<&'a Path>,
}

pub(crate) fn concat_mp4_segments(spec: &ConcatSpec<'_>) -> Result<crate::video::VideoProbeMeta> {
    let ConcatSpec {
        ffmpeg,
        ffprobe,
        segments,
        out_path,
        fps,
        expected_frames,
        width,
        height,
        audio_wav,
    } = *spec;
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
