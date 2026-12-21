use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

use crate::inspect::SheetMode;
use crate::scene::RenderPass;
use crate::video::HwAccel;

pub const SCHEMA_VERSION: u32 = 1;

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
    Validate(ValidateArgs),
    /// Print exact integer frame ranges, durations, and cut points for a scene.
    Info(SceneArgs),
    /// Inspect a binary `.glb` asset (AABB, mesh/triangle counts) and optionally render a preview PNG.
    InspectGlb(InspectGlbArgs),
    /// Compare two PNG frames and optionally write a visual diff heatmap.
    Diff(DiffArgs),
    /// Render a scene to MP4 and/or PNG inspection outputs (--still, --quad-view, --contact-sheet, --cuts).
    Render(RenderArgs),
    /// Run a custom WGSL shader pass graph over a video or PNG image (with audio passthrough).
    Postprod(PostprodArgs),
}

impl Command {
    pub fn wants_json(&self) -> bool {
        match self {
            Self::Doctor(a) => a.json,
            Self::List(a) => a.json,
            Self::New(_) => false,
            Self::Validate(a) => a.json,
            Self::Info(a) => a.json,
            Self::InspectGlb(a) => a.json,
            Self::Diff(a) => a.json,
            Self::Render(a) => a.json,
            Self::Postprod(a) => a.json,
        }
    }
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
pub struct ValidateArgs {
    /// Path to a `.luau` scene file (optional when `--shader` is provided).
    pub scene: Option<PathBuf>,
    /// Validate a custom `postprod` WGSL shader against syntax, safety rules, and ABI.
    #[arg(long)]
    pub shader: Option<PathBuf>,
    /// Optional additional directory allowed for relative `scene:model("...")` `.glb` paths.
    #[arg(long)]
    pub assets_dir: Option<PathBuf>,
    /// Target frame width for framing telemetry (defaults to scene `width` or 1920).
    #[arg(long)]
    pub width: Option<u32>,
    /// Target frame height for framing telemetry (defaults to scene `height` or 1080).
    #[arg(long)]
    pub height: Option<u32>,
    /// Evaluate every frame in every shot (default checks first, midpoint, and last frame).
    #[arg(long)]
    pub all_frames: bool,
    /// Number of parallel Luau VM worker threads for `--all-frames`.
    #[arg(long)]
    pub jobs: Option<usize>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct InspectGlbArgs {
    /// Path to a binary `.glb` model file.
    pub model: PathBuf,
    /// Optional output path for a preview PNG (`--out` is an alias).
    #[arg(long, alias = "out")]
    pub preview: Option<PathBuf>,
    /// With --preview, combine guide, depth, matte, and wire into one 2x2 inspection PNG.
    #[arg(long)]
    pub quad_view: bool,
    #[arg(long, default_value_t = 960)]
    pub width: u32,
    #[arg(long, default_value_t = 540)]
    pub height: u32,
    /// MSAA sample count for visual passes (guide, wire): 1 or 4.
    #[arg(long, default_value_t = 4)]
    pub msaa: u32,
    /// Force software/fallback Vulkan adapter (e.g. lavapipe).
    #[arg(long)]
    pub software: bool,
    /// Force the built-in pure-Rust CPU software rasterizer (no Vulkan required).
    #[arg(long)]
    pub cpu_raster: bool,
    /// Allow overwriting an existing preview PNG.
    #[arg(long)]
    pub force: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct DiffArgs {
    pub image_a: PathBuf,
    pub image_b: PathBuf,
    /// Optional output path for a visual difference heatmap PNG.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Per-channel difference threshold (0..=255) to count a pixel as changed.
    #[arg(long, default_value_t = 2)]
    pub threshold: u8,
    /// Allow overwriting an existing diff heatmap PNG.
    #[arg(long)]
    pub force: bool,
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

    /// Output render pass (single pass).
    #[arg(long, value_enum)]
    pub pass: Option<RenderPass>,

    /// Comma-separated render passes sharing a single Luau evaluation and geometry upload per frame.
    #[arg(long, value_enum, value_delimiter = ',', conflicts_with = "pass")]
    pub passes: Option<Vec<RenderPass>>,

    /// Render a single still frame to PNG (works without ffmpeg).
    #[arg(long)]
    pub still: Option<usize>,

    /// With --still, combine guide, depth, matte, and wire into one 2x2 inspection PNG.
    #[arg(long)]
    pub quad_view: bool,

    /// Write a PNG contact sheet with HUD timecodes (enabled automatically with --draft).
    #[arg(long)]
    pub contact_sheet: bool,

    /// Contact sheet sampling mode (auto picks per-shot midpoints for 2..=16 shots).
    #[arg(long, value_enum, default_value_t = SheetMode::Auto)]
    pub sheet_mode: SheetMode,

    /// Write a side-by-side PNG strip of OUT/IN frames for every cut in range.
    #[arg(long)]
    pub cuts: bool,

    /// Overlay composition guides (rule of thirds, 90% safe frame, center crosshair) on visual passes (guide, clean, wire).
    #[arg(long)]
    pub guides: bool,

    /// MSAA sample count for visual passes (guide, clean, wire): 1 or 4. Depth/matte/normal stay 1x.
    #[arg(long, default_value_t = 4)]
    pub msaa: u32,

    /// Calibrated depth range in metres as `near,far` (e.g. `1,40`) for stable depth across cuts.
    #[arg(long)]
    pub depth_range: Option<String>,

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

    /// Number of parallel Luau VM / CPU raster worker threads (auto: 1 for <30 frames, 2..=4 otherwise).
    #[arg(long)]
    pub jobs: Option<usize>,

    /// Optional additional directory allowed for relative `scene:model("...")` `.glb` paths.
    #[arg(long)]
    pub assets_dir: Option<PathBuf>,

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

#[derive(Args, Debug)]
pub struct PostprodArgs {
    /// Input video file (e.g. .mp4) or single .png image.
    pub input: PathBuf,

    /// One or more custom WGSL fragment shaders applied in sequence (repeat --shader or comma-separate, max 8).
    #[arg(long = "shader", required = true, value_delimiter = ',')]
    pub shaders: Vec<PathBuf>,

    /// Optional JSON file with static or keyframed `params0..params7` uniforms.
    #[arg(long)]
    pub params: Option<PathBuf>,

    /// Draft preview: downscale long edge to 960px (preserving aspect), fast encode, auto contact sheet.
    #[arg(long)]
    pub draft: bool,

    #[arg(long)]
    pub width: Option<u32>,

    #[arg(long)]
    pub height: Option<u32>,

    /// First frame index (0-based) for video input.
    #[arg(long)]
    pub start: Option<usize>,

    /// Number of frames to process for video input.
    #[arg(long)]
    pub frames: Option<usize>,

    /// Process a single frame from a video input and save as PNG.
    #[arg(long)]
    pub still: Option<usize>,

    /// Write a uniform PNG contact sheet with HUD timecodes (enabled automatically with --draft).
    #[arg(long)]
    pub contact_sheet: bool,

    /// Skip MP4 encoding (PNG-only inspection).
    #[arg(long)]
    pub no_video: bool,

    /// Strip audio instead of copying the input audio stream.
    #[arg(long)]
    pub no_audio: bool,

    /// Hardware H.264 encoder selection (with safe fallback to libx264).
    #[arg(long, value_enum, default_value_t = HwAccel::Off)]
    pub hw: HwAccel,

    /// Force software/fallback Vulkan adapter (e.g. lavapipe).
    #[arg(long)]
    pub software: bool,

    /// Output file path (.mp4 for video, .png for PNG input or --still).
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Allow overwriting existing output files.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}
