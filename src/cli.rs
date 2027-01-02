use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

use crate::gpu::MaskMode;
use crate::inspect::SheetMode;
use crate::postprod::{AudioBand, LutSpace};
use crate::scene::{RenderPass, ShadowMode};
use crate::video::{HwAccel, VideoCodec};

pub use crate::common::SCHEMA_VERSION;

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
    /// Report compiled features, supported passes, presets, templates, and JSON schema version.
    Capabilities(CapabilitiesArgs),
    /// List `.luau` scene files inside a workspace directory.
    List(ListArgs),
    /// Create a starter `.luau` scene file.
    New(NewArgs),
    /// Validate built-in WGSL (naga), a Luau scene, a postprod WGSL shader, or params.json without GPU/ffmpeg.
    Validate(ValidateArgs),
    /// Print exact integer frame ranges, durations, and cut points for a scene.
    Info(SceneArgs),
    /// Print a unified JSON timeline summary (shots, transitions, audio, vars_schema, dependencies).
    Timeline(SceneArgs),
    /// Inspect a binary `.glb` asset (AABB, mesh/triangle counts) and optionally render a preview PNG.
    InspectGlb(InspectGlbArgs),
    /// Compare two PNG frames and optionally write a visual diff heatmap.
    Diff(DiffArgs),
    /// Render a scene to MP4 and/or PNG inspection outputs (--still, --quad-view, --contact-sheet, --cuts).
    Render(RenderArgs),
    /// Losslessly concatenate MP4 shards produced with `--shard i/N` (and optional scene audio mux).
    Concat(ConcatArgs),
    /// Install embedded AI agent skills (`mg-render` + companion skills) without Node/npx.
    Skills(SkillsArgs),
    /// Run a compact stdio JSON-RPC 2.0 MCP server (`validate`, `inspect`, `render`, `postprod`).
    Mcp(McpArgs),
    /// Account token spend across 5 canonical buckets from an `mg-render mcp --log` JSONL journal.
    Ledger(LedgerArgs),
    /// Run a custom WGSL shader pass graph over a video or PNG image (with audio passthrough).
    Postprod(PostprodArgs),
    /// Browse, inspect, or extract built-in WGSL post-production presets.
    Presets(PresetsArgs),
    /// Search the offline catalog of reusable editable Luau blocks (`include("blocks/...")`).
    Catalog(CatalogArgs),
    /// Install a reusable Luau block from the offline catalog into your project.
    Add(AddArgs),
    /// Detect BPM and beat timestamps/frames from an audio or video file.
    Beats(BeatsArgs),
    /// Sample an image or video frame region in OKLab/OKLCH and emit `selective-recolor` params.json.
    Sample(SampleArgs),
    /// Analyze audio into 3-band RDP-simplified keyframed `params.json` for `postprod`.
    AudioKeys(AudioKeysArgs),
    /// Track a 2D point across video frames (pyramidal Lucas–Kanade) into `PostParams` keyframes.
    Track(TrackArgs),
    /// Inspect or record lightweight `.mg-history/` scene revisions (`human` vs `agent`).
    History(HistoryArgs),
    /// Show human edits made to a scene since the last agent revision.
    CatchUp(CatchUpArgs),
}

impl Command {
    pub fn wants_json(&self) -> bool {
        match self {
            Self::Doctor(a) => a.json,
            Self::Capabilities(a) => a.json,
            Self::List(a) => a.json,
            Self::New(_) => false,
            Self::Validate(a) => a.json,
            Self::Info(a) => a.json,
            Self::Timeline(a) => a.json,
            Self::InspectGlb(a) => a.json,
            Self::Diff(a) => a.json,
            Self::Render(a) => a.json,
            Self::Concat(a) => a.json,
            Self::Skills(a) => a.json,
            Self::Mcp(_) => false,
            Self::Ledger(a) => a.json,
            Self::Postprod(a) => a.json,
            Self::Presets(a) => a.json,
            Self::Catalog(a) => a.json,
            Self::Add(a) => a.json,
            Self::Beats(a) => a.json,
            Self::Sample(a) => a.json,
            Self::AudioKeys(a) => a.json,
            Self::Track(a) => a.json,
            Self::History(a) => a.json,
            Self::CatchUp(a) => a.json,
        }
    }
}

#[derive(Args, Debug)]
pub struct DoctorArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct CapabilitiesArgs {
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
    /// Scene template: 3d-guide, explainer, reel-9x16, storyboard, or product-showcase.
    #[arg(long, default_value = "3d-guide")]
    pub template: String,
}

#[derive(Args, Debug)]
pub struct SceneArgs {
    pub scene: PathBuf,
    /// Repeatable typed scene variable overrides (`--set key=value`), exposed to Luau as `vars`.
    #[arg(long = "set")]
    pub vars: Vec<String>,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct ValidateArgs {
    /// Path to a `.luau` scene file (optional when `--shader` or `--params` is provided).
    pub scene: Option<PathBuf>,
    /// Validate a custom `postprod` WGSL shader against syntax, safety rules, and ABI.
    #[arg(long)]
    pub shader: Option<PathBuf>,
    /// Validate a `postprod` uniform/keyframe `params.json` file.
    #[arg(long)]
    pub params: Option<PathBuf>,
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
    /// Repeatable typed scene variable overrides (`--set key=value`), exposed to Luau as `vars`.
    #[arg(long = "set")]
    pub vars: Vec<String>,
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
pub struct HistoryArgs {
    /// Path to a `.luau` scene file.
    pub scene: PathBuf,
    /// Record a new snapshot if the file content changed.
    #[arg(long)]
    pub record: bool,
    /// Author label for `--record` and `--since-mine` (`human` or `agent`).
    #[arg(long, default_value = "agent")]
    pub author: String,
    /// Optional short summary attached to a recorded revision.
    #[arg(long)]
    pub note: Option<String>,
    /// Show only revisions created after the latest revision by `--author`.
    #[arg(long)]
    pub since_mine: bool,
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct CatchUpArgs {
    /// Path to a `.luau` scene file.
    pub scene: PathBuf,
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

    /// Deterministic distributed shard slice as `I/N` (1-based, e.g. `1/4`).
    #[arg(long, conflicts_with_all = ["shot", "start", "frames"])]
    pub shard: Option<String>,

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

    /// With --still, render via cross-platform compute BVH path tracing on wgpu (soft shadows, multi-bounce GI, GGX).
    #[arg(long)]
    pub pathtrace: bool,

    /// Samples per pixel for `--still --pathtrace` (default 32).
    #[arg(long, default_value_t = 32)]
    pub spp: u32,

    /// Maximum ray bounces for `--still --pathtrace` (default 4).
    #[arg(long, default_value_t = 4)]
    pub bounces: u32,

    /// Disable the built-in edge-preserving À-Trous WGSL denoiser on `--still --pathtrace`.
    #[arg(long)]
    pub no_denoise: bool,

    /// Tone-mapping operator for `--still --pathtrace` (`agx` or `aces`).
    #[arg(long, value_enum, default_value_t = PathtraceTonemap::Agx)]
    pub tonemap: PathtraceTonemap,

    /// Write a PNG contact sheet with HUD timecodes (enabled automatically with --draft).
    #[arg(long)]
    pub contact_sheet: bool,

    /// Contact sheet sampling mode (auto picks per-shot midpoints for 2..=16 shots).
    #[arg(long, value_enum, default_value_t = SheetMode::Auto)]
    pub sheet_mode: SheetMode,

    /// Write a side-by-side PNG strip of OUT/IN frames for every cut in range.
    #[arg(long)]
    pub cuts: bool,

    /// Shadow rendering strategy for `guide` pass (control passes never receive shadows).
    #[arg(long, value_enum, default_value_t = ShadowMode::Planar)]
    pub shadows: ShadowMode,

    /// Encode non-visual data passes (depth, matte, normal, edge) losslessly (libx264 CRF 0, yuv444p) to prevent chroma bleed.
    #[arg(long)]
    pub data_lossless: bool,

    /// Optional built-in WGSL preset chained in-VRAM onto the `guide` pass (GPU-only, zero MP4 roundtrip).
    #[arg(long)]
    pub post_preset: Option<String>,

    /// One or more custom WGSL fragment shaders chained in-VRAM onto `guide` (supports optional @binding 4..=6 G-buffer: depth_tex/normal_tex/matte_tex).
    #[arg(long = "post-shader", value_delimiter = ',')]
    pub post_shaders: Vec<PathBuf>,

    /// Optional JSON params file (static or keyframed) for `--post-preset` / `--post-shader`.
    #[arg(long)]
    pub post_params: Option<PathBuf>,

    /// Optional `.cube` 3D LUT applied in-VRAM after `--post-preset` / `--post-shader`.
    #[arg(long)]
    pub post_lut: Option<PathBuf>,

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

    /// Hardware H.264/HEVC encoder selection (with safe fallback to software).
    #[arg(long, value_enum, default_value_t = HwAccel::Off)]
    pub hw: HwAccel,

    /// Output video codec (`h264`, `hevc`, `vp9-alpha`, `prores4444`, `gif`, or `png-seq`).
    #[arg(long, value_enum, default_value_t = VideoCodec::H264)]
    pub codec: VideoCodec,

    /// Render transparent background (`alpha = 0`) on `guide`/`clean` (requires `--still` or an alpha codec).
    #[arg(long)]
    pub transparent: bool,

    /// Quality CRF/CQ override (`0..=51`; lower = higher quality). Defaults: 18 (H.264), 24 (HEVC).
    #[arg(long)]
    pub crf: Option<u8>,

    /// Sub-frame shutter motion-blur samples (`1..=64`, default `1` = off). Opt-in master quality; auto-disabled on `--draft`.
    #[arg(long, default_value_t = 1)]
    pub shutter: u32,

    /// Shutter angle in degrees for `--shutter` (`1..=360`, default `180` = half-frame exposure).
    #[arg(long, default_value_t = 180.0)]
    pub shutter_angle: f32,

    /// Number of parallel Luau VM / CPU raster worker threads (auto: 1 for <30 frames, 2..=4 otherwise).
    #[arg(long)]
    pub jobs: Option<usize>,

    /// Optional additional directory allowed for relative `scene:model("...")` `.glb` paths.
    #[arg(long)]
    pub assets_dir: Option<PathBuf>,

    /// Disable mixing declarative Luau `audio = { ... }` tracks into the `guide` MP4.
    #[arg(long)]
    pub no_audio: bool,

    /// Content-addressed shot cache directory (re-renders only changed shots, assembles via lossless ffmpeg concat).
    #[arg(long)]
    pub cache: Option<PathBuf>,

    /// Maximum `--cache` directory size in GiB before LRU eviction (default 2.0; 0 disables pruning).
    #[arg(long, default_value_t = 2.0)]
    pub cache_max_gb: f64,

    /// Split long shots into cached chunks of N frames (0 = one cache segment per shot).
    #[arg(long, default_value_t = 0)]
    pub cache_chunk_frames: usize,

    /// Repeatable typed scene variable overrides (`--set key=value`), exposed to Luau as `vars`.
    #[arg(long = "set")]
    pub vars: Vec<String>,

    /// Batch render one video per JSON row (`[{ "name": "en", ... }]`), reusing GPU context and assets.
    #[arg(long, conflicts_with_all = ["still", "shard", "cache"])]
    pub batch: Option<PathBuf>,

    /// Continue rendering remaining `--batch` rows if one row fails (errors are recorded in the report).
    #[arg(long, requires = "batch")]
    pub batch_continue: bool,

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
    /// Input video file (e.g. .mp4) or single .png image (omit when using `--generate`).
    pub input: Option<PathBuf>,

    /// Generative WGSL/Shadertoy mode: render frames from a blank canvas without an input video/image.
    #[arg(long)]
    pub generate: bool,

    /// Frame rate for `--generate` mode (default 24).
    #[arg(long, default_value_t = 24.0)]
    pub fps: f64,

    /// Built-in WGSL preset name (see `mg-render presets`).
    #[arg(long)]
    pub preset: Option<String>,

    /// One or more custom WGSL fragment shaders applied in sequence (repeat --shader or comma-separate, max 8).
    #[arg(long = "shader", value_delimiter = ',')]
    pub shaders: Vec<PathBuf>,

    /// Optional JSON file with static or keyframed `params0..params7` uniforms.
    #[arg(long)]
    pub params: Option<PathBuf>,

    /// Optional grayscale/luma mask video (.mp4) or image (.png) packed into `orig_tex.a`.
    #[arg(long)]
    pub mask: Option<PathBuf>,

    /// Invert the mask values (1 - mask).
    #[arg(long)]
    pub mask_invert: bool,

    /// Gaussian feather radius in pixels when compositing `--mask` (0..=32).
    #[arg(long, default_value_t = 0.0)]
    pub mask_feather: f32,

    /// How `--mask` is applied: auto (shader if preset consumes mask, else composite), composite, or shader.
    #[arg(long, value_enum, default_value_t = MaskMode::Auto)]
    pub mask_mode: MaskMode,

    /// Preview the active mask as a ruby overlay instead of applying final grading.
    #[arg(long)]
    pub show_mask: bool,

    /// Optional Adobe `.cube` 1D/3D LUT applied after preset/shader passes.
    #[arg(long)]
    pub lut: Option<PathBuf>,

    /// Optional sandboxed Luau overlay script (`function(ui, beat) ... end`) composited on top of every frame.
    #[arg(long)]
    pub overlay: Option<PathBuf>,

    /// Reframe input to a target aspect ratio (`9:16`, `1:1`, or `16:9`) via center crop inside the decoder.
    #[arg(long)]
    pub aspect: Option<String>,

    /// Reframe input using an explicit crop rectangle `x,y,w,h` inside the decoder.
    #[arg(long)]
    pub crop: Option<String>,

    /// Blend factor for `--lut` (0.0..=1.0).
    #[arg(long, default_value_t = 1.0)]
    pub lut_mix: f32,

    /// Working color space expected by `--lut`.
    #[arg(long, value_enum, default_value_t = LutSpace::Srgb)]
    pub lut_space: LutSpace,

    /// Before/after split comparison: float `0..=1` (e.g. `0.5`) or `sweep` for animated wipe.
    #[arg(long)]
    pub wipe: Option<String>,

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

    /// Number of warmup frames to run before output to prime temporal history (`prev_tex`).
    #[arg(long, default_value_t = 0)]
    pub warmup: usize,

    /// Write a uniform PNG contact sheet with HUD timecodes (enabled automatically with --draft).
    #[arg(long)]
    pub contact_sheet: bool,

    /// Skip MP4 encoding (PNG-only inspection).
    #[arg(long)]
    pub no_video: bool,

    /// Strip audio instead of copying the input audio stream.
    #[arg(long)]
    pub no_audio: bool,

    /// Hardware H.264/HEVC encoder selection (with safe fallback to software).
    #[arg(long, value_enum, default_value_t = HwAccel::Off)]
    pub hw: HwAccel,

    /// Output video codec (`h264` or `hevc`). `hevc` cuts file sizes ~2–3x with `hvc1` tag.
    #[arg(long, value_enum, default_value_t = VideoCodec::H264)]
    pub codec: VideoCodec,

    /// Quality CRF/CQ override (`0..=51`; lower = higher quality). Defaults: 18 (H.264), 24 (HEVC).
    #[arg(long)]
    pub crf: Option<u8>,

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
#[derive(Args, Debug)]
pub struct PresetsArgs {
    /// Search presets by visual clue (material, optics, mood, or name).
    #[arg(long, conflicts_with_all = ["show", "extract"])]
    pub find: Option<String>,

    /// Filter presets by category or tag (e.g. film, lighting, stylized, optics, halftone).
    #[arg(long, conflicts_with_all = ["show", "extract"])]
    pub tag: Option<String>,

    /// Limit the number of returned presets.
    #[arg(long, conflicts_with_all = ["show", "extract"])]
    pub limit: Option<usize>,

    /// Show the full recipe card (optics, risk, check, bypass, default params) for one preset.
    #[arg(long, conflicts_with_all = ["find", "tag", "limit", "extract"])]
    pub show: Option<String>,

    /// Extract a preset's editable WGSL shader(s), params.json, and recipe.json into a directory.
    #[arg(long, conflicts_with_all = ["find", "tag", "limit", "show"])]
    pub extract: Option<String>,

    /// Output directory for `--extract` (defaults to `preset-<name>`).
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Allow overwriting existing files during `--extract`.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct CatalogArgs {
    /// Filter blocks by keyword (matches name, category, tags, or summary).
    #[arg(long)]
    pub query: Option<String>,

    /// Filter blocks by tag or category (e.g. overlay, title, chart, camera).
    #[arg(long)]
    pub tag: Option<String>,

    /// Print machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct AddArgs {
    /// Block name from `mg-render catalog` (e.g. `lower-third`, `camera-rigs`).
    pub name: String,

    /// Destination directory when `--out` is omitted (default `blocks`).
    #[arg(long, default_value = "blocks")]
    pub dir: PathBuf,

    /// Explicit destination file path (overrides `--dir`).
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Allow overwriting an existing block file.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct BeatsArgs {
    /// Input audio or video file containing an audio stream.
    pub input: PathBuf,

    /// Optional output path for JSON report (prints to stdout when omitted or with --json).
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Target frame rate used to compute integer `beat_frames` (defaults to video fps or 24).
    #[arg(long)]
    pub fps: Option<f64>,

    /// Minimum BPM candidate for tempo estimation.
    #[arg(long, default_value_t = 60.0)]
    pub min_bpm: f64,

    /// Maximum BPM candidate for tempo estimation.
    #[arg(long, default_value_t = 180.0)]
    pub max_bpm: f64,

    /// Allow overwriting an existing `--out` file.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON output.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct SampleArgs {
    /// Input PNG image or video file.
    pub input: PathBuf,

    /// Frame index (0-based) for video input.
    #[arg(long, default_value_t = 0)]
    pub frame: usize,

    /// Sample rectangle as `x,y,w,h` in pixels.
    #[arg(long = "box", conflicts_with = "point")]
    pub region_box: Option<String>,

    /// Sample square around pixel `x,y` with half-size `--radius`.
    #[arg(long, conflicts_with = "region_box")]
    pub point: Option<String>,

    /// Half-size in pixels when using `--point`.
    #[arg(long, default_value_t = 8)]
    pub radius: u32,

    /// Target OKLCH hue in degrees for recommended `selective-recolor` params (default 235 = blue).
    #[arg(long, default_value_t = 235.0)]
    pub target_hue: f32,

    /// Optional output path to write recommended `params.json`.
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Allow overwriting an existing `--out` file.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct AudioKeysArgs {
    /// Input video or audio file containing an audio stream.
    pub input: PathBuf,

    /// Output path for generated keyframed `params.json`.
    #[arg(long)]
    pub out: PathBuf,

    /// Target frame rate (defaults to input video fps, or 24 for audio-only inputs).
    #[arg(long)]
    pub fps: Option<f64>,

    /// First frame index (0-based).
    #[arg(long, default_value_t = 0)]
    pub start: usize,

    /// Number of frames to analyze (defaults to remaining input duration).
    #[arg(long)]
    pub frames: Option<usize>,

    /// Target uniform slot (`params0`..`params7`).
    #[arg(long, default_value = "params0")]
    pub slot: String,

    /// Frequency band to extract (`all` writes `[bass, mid, high, overall]`).
    #[arg(long, value_enum, default_value_t = AudioBand::All)]
    pub band: AudioBand,

    /// Override a single vector component (0..=3) while keeping other components from `--preset`/`--template`.
    #[arg(long)]
    pub component: Option<usize>,

    /// Optional built-in preset whose default slot values seed unchanged components.
    #[arg(long, conflicts_with = "template")]
    pub preset: Option<String>,

    /// Optional JSON params file whose slot values seed unchanged components.
    #[arg(long, conflicts_with = "preset")]
    pub template: Option<PathBuf>,

    /// Mapped value at silence (0.0).
    #[arg(long, default_value_t = 0.0)]
    pub min: f32,

    /// Mapped value at peak (1.0).
    #[arg(long, default_value_t = 1.0)]
    pub max: f32,

    /// Envelope attack time in milliseconds.
    #[arg(long, default_value_t = 12.0)]
    pub attack_ms: f32,

    /// Envelope release time in milliseconds.
    #[arg(long, default_value_t = 180.0)]
    pub release_ms: f32,

    /// Ramer–Douglas–Peucker simplification tolerance (0 keeps every frame).
    #[arg(long, default_value_t = 0.015)]
    pub simplify: f32,

    /// Allow overwriting an existing `--out` file.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct TrackArgs {
    /// Input video file to track.
    pub input: PathBuf,

    /// Initial point coordinates `x,y` in input video pixels.
    #[arg(long)]
    pub point: String,

    /// Optional second point `x2,y2` enabling 2-point tracking outputting `[mid_x, mid_y, scale, angle_rad]` keyframes.
    #[arg(long)]
    pub point2: Option<String>,

    /// Output path for generated keyframed `params.json` (`[x, y, dx, dy]`, or `[mid_x, mid_y, scale, angle_rad]` with `--point2`).
    #[arg(long)]
    pub out: PathBuf,

    /// First frame index (0-based).
    #[arg(long, default_value_t = 0)]
    pub start: usize,

    /// Number of frames to track (defaults to remaining video).
    #[arg(long)]
    pub frames: Option<usize>,

    /// Target uniform slot (`params0`..`params7`).
    #[arg(long, default_value = "params0")]
    pub slot: String,

    /// Maximum tracking width in pixels (frames are downscaled internally for speed; 0 disables).
    #[arg(long, default_value_t = 640)]
    pub max_width: u32,

    /// Half-size of square Lucas–Kanade patch window (`2 * window + 1`).
    #[arg(long, default_value_t = 7)]
    pub window: usize,

    /// Number of coarse-to-fine pyramid levels (1..=5).
    #[arg(long, default_value_t = 3)]
    pub levels: usize,

    /// Maximum allowed forward–backward consistency error in tracking pixels before reporting lost.
    #[arg(long, default_value_t = 2.0)]
    pub max_fb_error: f32,

    /// Ramer–Douglas–Peucker simplification tolerance (0 keeps every frame).
    #[arg(long, default_value_t = 0.002)]
    pub simplify: f32,

    /// Output input-resolution pixel coordinates `[px, py, dx, dy]` instead of normalized `[u, v, dx, dy]`.
    #[arg(long)]
    pub pixels: bool,

    /// Optional PNG path showing the tracked trajectory overlaid on the start frame.
    #[arg(long)]
    pub debug_out: Option<PathBuf>,

    /// Allow overwriting existing `--out` / `--debug-out` files.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct ConcatArgs {
    /// Ordered MP4 shard files to concatenate losslessly (`-c:v copy`).
    #[arg(required = true)]
    pub inputs: Vec<PathBuf>,

    /// Output MP4 path.
    #[arg(long)]
    pub out: PathBuf,

    /// Optional `.luau` scene to mix declarative `audio = { ... }` into the concatenated MP4.
    #[arg(long)]
    pub audio_scene: Option<PathBuf>,

    /// Repeatable typed scene variable overrides for `--audio-scene`.
    #[arg(long = "set")]
    pub vars: Vec<String>,

    /// Allow overwriting an existing `--out` file.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum PathtraceTonemap {
    #[default]
    Agx,
    Aces,
}

#[derive(Args, Debug)]
pub struct SkillsArgs {
    /// Target directory where skill folders will be written (e.g. `.claude/skills` or `.agents/skills`).
    #[arg(long, default_value = ".agents/skills")]
    pub target: PathBuf,

    /// Allow overwriting existing SKILL.md files.
    #[arg(long)]
    pub force: bool,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug)]
pub struct McpArgs {
    /// Restrict MCP file reads/writes to these root directories (repeatable; or `MG_RENDER_ROOT`).
    #[arg(long)]
    pub root: Vec<PathBuf>,

    /// Append JSONL session records for later analysis with `mg-render ledger`.
    #[arg(long)]
    pub log: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct LedgerArgs {
    /// Path to a JSONL journal written by `mg-render mcp --log <path>`.
    pub log: PathBuf,

    /// External skill/doc files charged to the `skill_docs` bucket (repeatable).
    #[arg(long = "skill-file")]
    pub skill_file: Vec<PathBuf>,

    /// Estimated vision tokens per inline PNG preview.
    #[arg(long, default_value_t = 350)]
    pub vision_tokens: usize,

    /// Print machine-readable JSON summary to stdout.
    #[arg(long)]
    pub json: bool,
}
