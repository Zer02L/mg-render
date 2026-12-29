//! CLI command dispatcher and shared argument/path validation helpers.

mod audio_keys;
mod basic;
mod concat;
mod inspect_glb;
mod postprod;
mod presets;
mod render;
mod sample;
mod skills;
mod templates;
mod track;

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

use crate::cli::{Cli, Command};
use crate::scene::RenderPass;

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Doctor(args) => basic::cmd_doctor(args.json),
        Command::Capabilities(args) => basic::cmd_capabilities(args.json),
        Command::List(args) => basic::cmd_list(&args.dir, args.json),
        Command::New(args) => basic::cmd_new(&args.name, &args.dir, &args.template),
        Command::Validate(args) => basic::cmd_validate(args),
        Command::Info(args) => basic::cmd_info(&args.scene, &args.vars, args.json),
        Command::InspectGlb(args) => inspect_glb::cmd_inspect_glb(args),
        Command::Diff(args) => basic::cmd_diff(args),
        Command::Render(args) => render::cmd_render(args),
        Command::Concat(args) => concat::cmd_concat(args),
        Command::Skills(args) => skills::cmd_skills(args),
        Command::Postprod(args) => postprod::cmd_postprod(args),
        Command::Presets(args) => presets::cmd_presets(args),
        Command::Sample(args) => sample::cmd_sample(args),
        Command::AudioKeys(args) => audio_keys::cmd_audio_keys(args),
        Command::Track(args) => track::cmd_track(args),
    }
}

pub(crate) fn parse_slot_name(slot: &str) -> Result<&str> {
    parse_slot_index(slot)?;
    Ok(slot)
}

pub(crate) fn parse_slot_index(slot: &str) -> Result<usize> {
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

pub(crate) fn validate_msaa(msaa: u32) -> Result<()> {
    if msaa != 1 && msaa != 4 {
        bail!("--msaa must be 1 or 4 (got {msaa})");
    }
    Ok(())
}

pub(crate) fn validate_resolution(width: u32, height: u32, for_video: bool) -> Result<()> {
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        bail!("invalid resolution {width}x{height} (expected 1..=4096)");
    }
    if for_video && (!width.is_multiple_of(2) || !height.is_multiple_of(2)) {
        bail!("resolution {width}x{height} must be even for yuv420p video encoding");
    }
    Ok(())
}

pub(crate) fn check_no_overwrite(paths: &[&Path], force: bool) -> Result<()> {
    if force {
        return Ok(());
    }
    let existing: Vec<String> = paths
        .iter()
        .filter(|p| p.exists())
        .map(|p| p.display().to_string())
        .collect();
    if !existing.is_empty() {
        bail!(
            "refusing to overwrite existing output file(s): {} (pass --force to overwrite or choose a different --out)",
            existing.join(", ")
        );
    }
    Ok(())
}

pub(crate) fn sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("render");
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!("{stem}.{suffix}"))
}

pub(crate) fn derive_pass_path(base: &Path, pass: RenderPass, is_multi: bool) -> PathBuf {
    if !is_multi {
        return base.to_path_buf();
    }
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("render");
    let ext = base.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    let dir = base.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!("{stem}-{}.{ext}", pass.as_str()))
}

pub(crate) fn resolve_passes(
    single: Option<RenderPass>,
    multi: Option<Vec<RenderPass>>,
) -> Vec<RenderPass> {
    if let Some(list) = multi {
        let mut out = Vec::new();
        for p in list {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    vec![single.unwrap_or(RenderPass::Guide)]
}

pub(crate) fn parse_depth_range(spec: Option<&str>) -> Result<Option<(f32, f32)>> {
    let Some(s) = spec else {
        return Ok(None);
    };
    let mut parts = s.split(',').map(str::trim);
    let near_s = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("--depth-range expects `near,far` (e.g. `1,40`)"))?;
    let far_s = parts
        .next()
        .ok_or_else(|| anyhow::anyhow!("--depth-range expects `near,far` (e.g. `1,40`)"))?;
    if parts.next().is_some() {
        bail!("--depth-range expects exactly two comma-separated values `near,far`");
    }
    let near: f32 = near_s
        .parse()
        .with_context(|| format!("invalid near value in --depth-range: {near_s:?}"))?;
    let far: f32 = far_s
        .parse()
        .with_context(|| format!("invalid far value in --depth-range: {far_s:?}"))?;
    if !near.is_finite() || !far.is_finite() || near <= 0.0 || far <= near {
        bail!("--depth-range must satisfy 0 < near < far (got {near}, {far})");
    }
    Ok(Some((near, far)))
}

use std::sync::atomic::{AtomicU64, Ordering};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpCleanup<'a>(&'a Path, bool);

impl Drop for TmpCleanup<'_> {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_file(self.0);
        }
    }
}

/// Write a file atomically via a temp sibling in the same directory and `rename`,
/// removing the temporary file automatically if `write_fn` fails.
pub(crate) fn write_file_atomic<F>(path: &Path, write_fn: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{stem}.tmp-{}-{seq}{ext}", std::process::id());
    let tmp_path = path.with_file_name(tmp_name);
    let mut guard = TmpCleanup(&tmp_path, false);

    write_fn(&tmp_path)?;
    std::fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "failed to move atomic temp file {} to {}",
            tmp_path.display(),
            path.display()
        )
    })?;
    guard.1 = true;
    Ok(())
}

pub(crate) fn resolve_jobs(requested: Option<usize>, frame_count: usize) -> Result<usize> {
    if let Some(j) = requested {
        if j == 0 {
            bail!("--jobs must be >= 1");
        }
        return Ok(j.clamp(1, 32).min(frame_count.max(1)));
    }
    if frame_count < 30 {
        return Ok(1);
    }
    let n = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(2);
    Ok(n.clamp(2, 4).min(frame_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_file_atomic_replaces_and_cleans_up_on_error() {
        let dir = std::env::temp_dir().join(format!("mg-render-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.json");

        write_file_atomic(&target, |tmp| {
            std::fs::write(tmp, b"{\"ok\":true}")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"ok\":true}");

        let err = write_file_atomic(&target, |tmp| {
            std::fs::write(tmp, b"partial")?;
            bail!("boom");
        });
        assert!(err.is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"ok\":true}");
        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(entries.len(), 1, "temp file must be cleaned up on error");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
