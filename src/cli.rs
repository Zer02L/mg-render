use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

use crate::scene::RenderPass;
use crate::video::HwAccel;

#[derive(Parser, Debug)]
#[command(
    name = "mg-render",
    version,
    about = "Headless cross-platform 3D motion-guide renderer for AI agents (wgpu + Luau)"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Inspect GPU/Vulkan adapters, CPU fallback, ffmpeg, ffprobe, and encoder availability.
    Doctor(DoctorArgs),
    /// List `.luau` scene files inside a workspace directory.
    List(ListArgs),
    /// Create a starter `.luau` scene file.
    New(NewArgs),
    /// Validate built-in WGSL (naga) and a Luau scene without launching GPU or ffmpeg.
    Validate(SceneArgs),
    /// Print exact integer frame ranges, durations, and cut points for a scene.
    Info(SceneArgs),
    /// Render a scene to MP4 and/or PNG inspection outputs (--still, --contact-sheet, --cuts).
    Render(RenderArgs),
}

#[derive(Args, Debug)]
pub struct DoctorArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct ListArgs {
    /// Directory to search recursively for `.luau` scenes.
    #[arg(long, default_value = "films")]
    pub dir: PathBuf,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct NewArgs {
    /// Lowercase scene name (creates `<dir>/<name>.luau`).
    pub name: String,
    #[arg(long, default_value = "films")]
    pub dir: PathBuf,
}

#[derive(Args, Debug)]
pub struct SceneArgs {
    pub scene: PathBuf,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct RenderArgs {
    pub scene: PathBuf,

    /// Fast 960x540 draft (256-byte row-aligned zero-copy readback) + fast encode + auto contact sheet.
    #[arg(long)]
    pub draft: bool,

    #[arg(long)]
    pub width: Option<u32>,

    #[arg(long)]
    pub height: Option<u32>,

    /// Render a single shot (1-based).
    #[arg(long)]
    pub shot: Option<usize>,

    /// First frame index (0-based).
    #[arg(long)]
    pub start: Option<usize>,

    /// Number of frames to render.
    #[arg(long)]
    pub frames: Option<usize>,

    /// Output render pass.
    #[arg(long, value_enum, default_value_t = RenderPass::Guide)]
    pub pass: RenderPass,

    /// Render a single still frame to PNG (works without ffmpeg).
    #[arg(long)]
    pub still: Option<usize>,

    /// Write a 3x3 PNG contact sheet with HUD timecodes (enabled automatically with --draft).
    #[arg(long)]
    pub contact_sheet: bool,

    /// Write a side-by-side PNG strip of OUT/IN frames for every cut in range.
    #[arg(long)]
    pub cuts: bool,

    /// Overlay composition guides (rule of thirds, 90% safe frame, center crosshair).
    #[arg(long)]
    pub guides: bool,

    /// Skip MP4 encoding (useful for PNG-only inspection without ffmpeg).
    #[arg(long)]
    pub no_video: bool,

    /// Force software/fallback Vulkan adapter (e.g. lavapipe).
    #[arg(long)]
    pub software: bool,

    /// Force the built-in pure-Rust CPU software rasterizer (no Vulkan required).
    #[arg(long)]
    pub cpu_raster: bool,

    /// Hardware H.264 encoder selection (with safe fallback to libx264).
    #[arg(long, value_enum, default_value_t = HwAccel::Off)]
    pub hw: HwAccel,

    /// Number of parallel Luau VM producer threads (auto: 1 for <30 frames, 2..=4 otherwise).
    #[arg(long)]
    pub jobs: Option<usize>,

    /// Allow overwriting existing output files (.mp4, .json, .png).
    #[arg(long)]
    pub force: bool,

    /// Output file path (.mp4 for video, .png for --still).
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}
