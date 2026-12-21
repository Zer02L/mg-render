//! CLI command dispatcher and shared argument/path validation helpers.

mod basic;
mod inspect_glb;
mod render;

use anyhow::{Context, Result, bail};
use clap::Parser;
use std::path::{Path, PathBuf};

use crate::cli::{Cli, Command};
use crate::scene::RenderPass;

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Doctor(args) => basic::cmd_doctor(args.json),
        Command::List(args) => basic::cmd_list(&args.dir, args.json),
        Command::New(args) => basic::cmd_new(&args.name, &args.dir),
        Command::Validate(args) => basic::cmd_validate(
            &args.scene,
            args.assets_dir.as_deref(),
            args.all_frames,
            args.json,
        ),
        Command::Info(args) => basic::cmd_info(&args.scene, args.json),
        Command::InspectGlb(args) => inspect_glb::cmd_inspect_glb(args),
        Command::Diff(args) => basic::cmd_diff(args),
        Command::Render(args) => render::cmd_render(args),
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
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        if for_video {
            bail!("resolution {width}x{height} must be even for yuv420p video encoding");
        }
        bail!("resolution {width}x{height} must be even");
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
