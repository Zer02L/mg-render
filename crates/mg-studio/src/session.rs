//! Shared `StudioSession`, protocol types, file watcher, audio WAV preview, and sandboxed file I/O.

use anyhow::{Context, Result, bail};
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub use crate::backend::{PreviewBackend, PreviewFrameRequest, PreviewTransitionRequest};
pub use crate::watcher::FileWatcher;
use mg_render::assets::AssetRegistry;
use mg_render::inspect::write_png_rgba;
use mg_render::lua_rt::{
    BeatGrid, SceneError, SceneRuntime, SceneVar, SceneVars, ShotInfo, ValidateConfig, VarsSchema,
    extract_luau_line, parse_scene_vars,
};
use mg_render::overlay::{OverlayAssets, composite_pixmap_over_rgba, layout::render_overlay_doc};
use mg_render::scene::{RenderPass, TransitionSpec};

#[derive(Parser, Debug, Clone)]
#[command(
    name = "mg-studio",
    version,
    about = "Interactive live-preview & Vue web editor for mg-render Luau scenes"
)]
pub struct Args {
    /// Path to a `.luau` scene file.
    pub scene: PathBuf,
    #[arg(long, default_value_t = 960)]
    pub width: u32,
    #[arg(long, default_value_t = 540)]
    pub height: u32,
    #[arg(long)]
    pub assets_dir: Option<PathBuf>,
    #[arg(long)]
    pub software: bool,
    #[arg(long)]
    pub cpu_raster: bool,
    /// Repeatable typed scene variable overrides (`--set key=value`).
    #[arg(long = "set")]
    pub vars: Vec<String>,
    /// Start the embedded HTTP + WebSocket studio server (Vue 3 + TS + CodeMirror editor).
    #[arg(long)]
    pub serve: bool,
    /// Bind host for `--serve`.
    #[arg(long, default_value = "127.0.0.1")]
    pub host: String,
    /// Bind port for `--serve`.
    #[arg(long, default_value_t = 4173)]
    pub port: u16,
}

pub const PASSES: [RenderPass; 7] = [
    RenderPass::Guide,
    RenderPass::Wire,
    RenderPass::Depth,
    RenderPass::Matte,
    RenderPass::Normal,
    RenderPass::Edge,
    RenderPass::Clean,
];

pub const MAX_EDITABLE_FILE_BYTES: usize = 2 * 1024 * 1024;

pub fn parse_pass(s: &str) -> Option<usize> {
    let lower = s.trim().to_ascii_lowercase();
    PASSES.iter().position(|p| p.as_str() == lower)
}

pub fn timeline_bar_height(has_waveform: bool, height: u32) -> u32 {
    let wf_h = if has_waveform { 18u32 } else { 0u32 };
    (30u32 + wf_h).min(height)
}

#[cfg(test)]
pub use mg_render::audio_mix::encode_wav_pcm16;

pub fn parse_error_line(err: &str) -> Option<usize> {
    extract_luau_line(err)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StudioCommand {
    SetFrame {
        frame: usize,
    },
    Step {
        delta: isize,
    },
    JumpShot {
        delta: isize,
    },
    SetPass {
        pass: String,
    },
    SetGuides {
        guides: bool,
    },
    SetPlaying {
        playing: bool,
    },
    SetVar {
        key: String,
        value: serde_json::Value,
    },
    RemoveVar {
        key: String,
    },
    Reload,
    ExportPng,
    ExportMp4,
    SaveFile {
        path: String,
        content: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct EditableFileEntry {
    pub path: String,
    pub is_main: bool,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportStatus {
    pub kind: String,
    pub path: String,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StudioSnapshot {
    pub revision: u64,
    pub scene: String,
    pub main_file: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub total_frames: usize,
    pub duration_seconds: f64,
    pub beat_grid: Option<BeatGrid>,
    pub shots: Vec<ShotInfo>,
    pub frame: usize,
    pub pass: String,
    pub passes: Vec<String>,
    pub guides: bool,
    pub playing: bool,
    pub vars: SceneVars,
    pub vars_schema: VarsSchema,
    pub waveform_peaks: Vec<f32>,
    pub qa_markers: Vec<crate::audio::QaMarker>,
    pub audio_lufs: Option<f64>,
    pub has_audio: bool,
    pub audio_rev: u64,
    pub reload_error: Option<String>,
    pub error_line: Option<usize>,
    pub warnings: Vec<String>,
    pub files: Vec<EditableFileEntry>,
    pub last_export: Option<ExportStatus>,
    pub backend: String,
}

pub fn encode_png_fast(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((width * height) as usize / 2);
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::Filter::Sub);
        let mut writer = enc.write_header().context("png header")?;
        writer.write_image_data(rgba).context("png write")?;
    }
    Ok(out)
}

pub fn json_to_scene_var(val: &serde_json::Value) -> Result<SceneVar> {
    match val {
        serde_json::Value::Bool(b) => Ok(SceneVar::Bool(*b)),
        serde_json::Value::Number(n) => {
            let f = n
                .as_f64()
                .ok_or_else(|| anyhow::anyhow!("non-finite numeric var"))?;
            if !f.is_finite() {
                bail!("numeric var must be finite");
            }
            Ok(SceneVar::Number(f))
        }
        serde_json::Value::String(s) => {
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))
                && !hex.is_empty()
                && hex.len() <= 8
                && hex.bytes().all(|b| b.is_ascii_hexdigit())
            {
                let v = u32::from_str_radix(hex, 16)?;
                return Ok(SceneVar::Number(v as f64));
            }
            Ok(SceneVar::String(s.clone()))
        }
        _ => bail!("unsupported var type (expected bool, number, or string)"),
    }
}

use crate::audio::compute_studio_audio_preview;

fn collect_warnings(rt: &mut SceneRuntime, width: u32, height: u32) -> Vec<String> {
    let cfg = ValidateConfig {
        wgsl_ok: false,
        all_frames: false,
        width: Some(width),
        height: Some(height),
        jobs: None,
        elapsed_start: Instant::now(),
    };
    match rt.validate(cfg) {
        Ok(rep) => rep.warnings,
        Err(e) => vec![format!("validate: {e:#}")],
    }
}

pub struct StudioSession {
    pub args: Args,
    pub scene_canon: PathBuf,
    pub scene_root: PathBuf,
    pub rt: SceneRuntime,
    pub registry: Arc<AssetRegistry>,
    pub watcher: FileWatcher,
    pub frame: usize,
    pub pass_idx: usize,
    pub guides: bool,
    pub playing: bool,
    pub vars: SceneVars,
    pub waveform_peaks: Vec<f32>,
    pub qa_markers: Vec<crate::audio::QaMarker>,
    pub audio_lufs: Option<f64>,
    pub audio_wav: Option<Vec<u8>>,
    pub audio_rev: u64,
    pub reload_error: Option<String>,
    pub error_line: Option<usize>,
    pub warnings: Vec<String>,
    pub last_export: Option<ExportStatus>,
    export_rx: Option<std::sync::mpsc::Receiver<ExportStatus>>,
    pub last_rgba: Vec<u8>,
    pub overlay_assets: OverlayAssets,
    pub revision: u64,
    pub backend_label: String,
    build_wav: bool,
}

impl StudioSession {
    pub fn new(args: Args, build_wav: bool) -> Result<Self> {
        let vars = parse_scene_vars(&args.vars)?;
        let scene_canon = std::fs::canonicalize(&args.scene).unwrap_or_else(|_| args.scene.clone());
        let scene_root = scene_canon
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut rt = SceneRuntime::load_file_with_assets_and_vars(
            &args.scene,
            args.assets_dir.as_deref(),
            &vars,
        )?;
        let registry = rt.asset_registry();
        let (waveform_peaks, audio_lufs, audio_wav, qa_markers) =
            compute_studio_audio_preview(&rt, &registry, args.width, build_wav);
        let warnings = collect_warnings(&mut rt, args.width, args.height);
        let watcher = FileWatcher::new(args.scene.clone(), registry.dependency_paths());
        let has_audio = audio_wav.is_some() || !waveform_peaks.is_empty();
        Ok(Self {
            last_rgba: vec![0u8; (args.width * args.height * 4) as usize],
            args,
            scene_canon,
            scene_root,
            rt,
            registry,
            watcher,
            frame: 0,
            pass_idx: 0,
            guides: false,
            playing: true,
            vars,
            waveform_peaks,
            qa_markers,
            audio_lufs,
            audio_wav,
            audio_rev: if has_audio { 1 } else { 0 },
            reload_error: None,
            error_line: None,
            warnings,
            last_export: None,
            export_rx: None,
            overlay_assets: OverlayAssets::default(),
            revision: 1,
            backend_label: "initializing".to_string(),
            build_wav,
        })
    }

    pub fn current_pass(&self) -> RenderPass {
        PASSES[self.pass_idx]
    }

    pub fn total_frames(&self) -> usize {
        self.rt.info.total_frames.max(1)
    }

    pub fn fps(&self) -> u32 {
        self.rt.info.fps.max(1)
    }

    pub fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn poll_hot_reload(&mut self) -> bool {
        if self.watcher.poll_changed() {
            self.try_reload();
            return true;
        }
        false
    }

    pub fn poll_export_status(&mut self) -> bool {
        let Some(rx) = self.export_rx.take() else {
            return false;
        };
        match rx.try_recv() {
            Ok(status) => {
                self.last_export = Some(status);
                self.bump_revision();
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.export_rx = Some(rx);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        }
    }

    pub fn try_reload(&mut self) {
        match SceneRuntime::load_file_with_assets_and_vars(
            &self.args.scene,
            self.args.assets_dir.as_deref(),
            &self.vars,
        ) {
            Ok(mut new_rt) => {
                self.registry = new_rt.asset_registry();
                self.watcher
                    .set_extra_deps(self.registry.dependency_paths());
                let (wf, lufs, wav, qa_markers) = compute_studio_audio_preview(
                    &new_rt,
                    &self.registry,
                    self.args.width,
                    self.build_wav,
                );
                self.waveform_peaks = wf;
                self.qa_markers = qa_markers;
                self.audio_lufs = lufs;
                self.audio_wav = wav;
                self.audio_rev = self.audio_rev.wrapping_add(1);
                self.warnings = collect_warnings(&mut new_rt, self.args.width, self.args.height);
                self.rt = new_rt;
                self.frame = self.frame.min(self.rt.info.total_frames.saturating_sub(1));
                self.reload_error = None;
                self.error_line = None;
                self.bump_revision();
                eprintln!("[mg-studio] reloaded {}", self.args.scene.display());
            }
            Err(err) => {
                let msg = format!("{err:#}");
                self.error_line = err
                    .downcast_ref::<SceneError>()
                    .and_then(|se| se.line)
                    .or_else(|| parse_error_line(&msg));
                eprintln!("[mg-studio] reload error: {msg}");
                self.reload_error = Some(msg);
                self.bump_revision();
            }
        }
    }

    pub fn apply_command(&mut self, cmd: StudioCommand) -> Result<bool> {
        let total = self.total_frames();
        let mut dirty = false;
        match cmd {
            StudioCommand::SetFrame { frame } => {
                let next = frame.min(total - 1);
                if next != self.frame {
                    self.frame = next;
                    dirty = true;
                }
                self.bump_revision();
            }
            StudioCommand::Step { delta } => {
                self.playing = false;
                let n = (self.frame as isize + delta).rem_euclid(total as isize) as usize;
                self.frame = n;
                dirty = true;
                self.bump_revision();
            }
            StudioCommand::JumpShot { delta } => {
                if let Ok((s, _)) = self.rt.shot_for_frame(self.frame) {
                    let count = self.rt.info.shots.len().max(1);
                    let target = (s.shot as isize + delta).clamp(1, count as isize) as usize;
                    self.frame = self.rt.shot_info(target).first.min(total - 1);
                    dirty = true;
                    self.bump_revision();
                }
            }
            StudioCommand::SetPass { pass } => {
                if let Some(idx) = parse_pass(&pass) {
                    self.pass_idx = idx;
                    dirty = true;
                    self.bump_revision();
                }
            }
            StudioCommand::SetGuides { guides } => {
                self.guides = guides;
                dirty = true;
                self.bump_revision();
            }
            StudioCommand::SetPlaying { playing } => {
                self.playing = playing;
                self.bump_revision();
            }
            StudioCommand::SetVar { key, value } => {
                let parsed = json_to_scene_var(&value)?;
                self.vars.insert(key, parsed);
                self.try_reload();
                dirty = true;
            }
            StudioCommand::RemoveVar { key } => {
                self.vars.remove(&key);
                self.try_reload();
                dirty = true;
            }
            StudioCommand::Reload => {
                self.try_reload();
                dirty = true;
            }
            StudioCommand::ExportPng => {
                let rgba = self.last_rgba.clone();
                match self.export_png(&rgba) {
                    Ok(p) => {
                        self.last_export = Some(ExportStatus {
                            kind: "png".to_string(),
                            path: p.display().to_string(),
                            ok: true,
                            message: format!("Saved {}", p.display()),
                        });
                    }
                    Err(e) => {
                        self.last_export = Some(ExportStatus {
                            kind: "png".to_string(),
                            path: String::new(),
                            ok: false,
                            message: format!("{e:#}"),
                        });
                    }
                }
                self.bump_revision();
            }
            StudioCommand::ExportMp4 => {
                let out = self.export_mp4_background();
                self.last_export = Some(ExportStatus {
                    kind: "mp4".to_string(),
                    path: out.display().to_string(),
                    ok: true,
                    message: format!("Exporting {} in background", out.display()),
                });
                self.bump_revision();
            }
            StudioCommand::SaveFile { path, content } => {
                let saved = self.write_sandboxed_file(&path, &content)?;
                if saved == self.main_file_rel() {
                    let _ = mg_render::commands::record_scene_revision(
                        &self.scene_canon,
                        "human",
                        Some("studio save"),
                    );
                }
                eprintln!("[mg-studio] saved {saved}");
                self.try_reload();
                dirty = true;
            }
        }
        Ok(dirty)
    }

    pub fn transition_for_frame(
        &self,
        frame: usize,
        pass: RenderPass,
    ) -> Option<(usize, usize, TransitionSpec)> {
        if pass != RenderPass::Guide {
            return None;
        }
        let (shot, local) = self.rt.shot_for_frame(frame).ok()?;
        if shot.shot >= 2
            && let Some(ref tr) = shot.transition
            && local < tr.frames
        {
            return Some((shot.shot, local, tr.clone()));
        }
        None
    }

    pub fn render_current_rgba(&mut self, backend: &mut PreviewBackend) -> Result<Vec<u8>> {
        if self.reload_error.is_some() {
            return Ok(self.last_rgba.clone());
        }
        match self.render_frame_rgba(backend, self.frame, self.current_pass(), self.guides) {
            Ok(buf) => {
                self.last_rgba = buf.clone();
                Ok(buf)
            }
            Err(err) => {
                let msg = format!("{err:#}");
                self.error_line = err
                    .downcast_ref::<SceneError>()
                    .and_then(|se| se.line)
                    .or_else(|| parse_error_line(&msg));
                self.reload_error = Some(msg);
                self.bump_revision();
                Ok(self.last_rgba.clone())
            }
        }
    }

    pub fn render_frame_rgba(
        &mut self,
        backend: &mut PreviewBackend,
        frame: usize,
        pass: RenderPass,
        guides: bool,
    ) -> Result<Vec<u8>> {
        let w = self.args.width;
        let h = self.args.height;
        let f = frame.min(self.total_frames() - 1);
        self.rt.evaluate_frame(f, pass)?;
        let base_u = self
            .rt
            .scene_data()
            .build_uniforms_ext(w, h, pass, guides, None)?;
        let ov_pm =
            if matches!(pass, RenderPass::Guide | RenderPass::Clean) && self.rt.has_overlay() {
                self.rt.render_overlay_for_frame(f, w, h, Some(base_u))?
            } else {
                None
            };
        let mut rgba = {
            let sd = self.rt.scene_data();
            backend.render_one_rgba(&PreviewFrameRequest {
                pass,
                uniforms: &base_u,
                triangles: &sd.triangles,
                instances: &sd.instances,
                registry: &self.registry,
                width: w,
                height: h,
                overlay: None,
            })?
        };
        if let Some((sn, local, tr)) = self.transition_for_frame(f, pass) {
            let prev_f = self.rt.shot_info(sn - 1).end_exclusive - 1;
            self.rt.evaluate_frame(prev_f, RenderPass::Guide)?;
            let pu =
                self.rt
                    .scene_data()
                    .build_uniforms_ext(w, h, RenderPass::Guide, guides, None)?;
            let prev_buf = {
                let sd = self.rt.scene_data();
                backend.render_one_rgba(&PreviewFrameRequest {
                    pass: RenderPass::Guide,
                    uniforms: &pu,
                    triangles: &sd.triangles,
                    instances: &sd.instances,
                    registry: &self.registry,
                    width: w,
                    height: h,
                    overlay: None,
                })?
            };
            let t = (local + 1) as f32 / (tr.frames + 1) as f32;
            rgba = backend.blend_transition(&PreviewTransitionRequest {
                spec: &tr,
                prev_rgba: &prev_buf,
                curr_rgba: &rgba,
                t,
                registry: &self.registry,
                width: w,
                height: h,
                fps: self.fps(),
                total_frames: self.total_frames(),
                frame_idx: f,
                force_software: self.args.software,
            })?;
        }
        if let Some(ov) = ov_pm {
            composite_pixmap_over_rgba(&mut rgba, w, h, &ov);
        }
        Ok(rgba)
    }

    pub fn status_text(&self) -> String {
        let total = self.total_frames();
        let f = self.frame.min(total - 1);
        let shot_num = self.rt.shot_for_frame(f).map(|(s, _)| s.shot).unwrap_or(1);
        let tc = f as f64 / self.fps() as f64;
        let beat_tag = self
            .rt
            .info
            .beat_grid
            .map(|bg| {
                let b = bg.beat_at_frame(f, self.fps());
                let bi = b.floor() as i64;
                let bpb = bg.beats_per_bar.max(1) as i64;
                let bar = bi.div_euclid(bpb) + 1;
                let in_bar = bi.rem_euclid(bpb) + 1;
                format!(" | B{bar}:{in_bar}")
            })
            .unwrap_or_default();
        let lufs_tag = self
            .audio_lufs
            .map(|l| format!(" | {l:.1}LUFS"))
            .unwrap_or_default();
        format!(
            "{} | S{shot_num:02} F{f:04}/{total:04} ({tc:.2}s){beat_tag}{lufs_tag} | {} | {} | [Space]play [1-7]pass [G]guides [E]png [R]mp4",
            if self.playing { "PLAY" } else { "PAUSE" },
            self.current_pass().as_str(),
            if self.reload_error.is_some() {
                "ERR"
            } else {
                "OK"
            },
        )
    }

    pub fn main_file_rel(&self) -> String {
        crate::sandbox::main_file_rel(&self.scene_canon, &self.scene_root)
    }

    #[cfg(test)]
    pub fn resolve_editable_path(&self, req_path: &str) -> Result<(PathBuf, String)> {
        crate::sandbox::resolve_editable_path(&self.registry, &self.scene_root, req_path)
    }

    pub fn list_editable_files(&self) -> Vec<EditableFileEntry> {
        crate::sandbox::list_editable_files(&self.registry, &self.scene_canon, &self.scene_root)
    }

    pub fn read_sandboxed_file(&self, req_path: &str) -> Result<(String, String)> {
        crate::sandbox::read_sandboxed_file(&self.registry, &self.scene_root, req_path)
    }

    pub fn write_sandboxed_file(&self, req_path: &str, content: &str) -> Result<String> {
        crate::sandbox::write_sandboxed_file(&self.registry, &self.scene_root, req_path, content)
    }

    pub fn export_png(&self, rgba: &[u8]) -> Result<PathBuf> {
        let stem = self
            .args
            .scene
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("frame");
        let out = PathBuf::from("renders").join(format!("{stem}-f{:04}.png", self.frame));
        write_png_rgba(&out, self.args.width, self.args.height, rgba)?;
        eprintln!("[mg-studio] saved {}", out.display());
        Ok(out)
    }

    pub fn export_mp4_background(&mut self) -> PathBuf {
        let stem = self
            .args
            .scene
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("scene");
        let out = PathBuf::from("renders").join(format!("{stem}-studio.mp4"));
        let out_clone = out.clone();
        let scene = self.args.scene.clone();
        let assets_dir = self.args.assets_dir.clone();
        let width = self.args.width;
        let height = self.args.height;
        let vars: Vec<String> = self
            .vars
            .iter()
            .map(|(k, v)| match v {
                SceneVar::Bool(b) => format!("{k}={b}"),
                SceneVar::Number(n) => format!("{k}={n}"),
                SceneVar::String(s) => format!("{k}={s}"),
            })
            .collect();
        let mg_bin = resolve_mg_render_bin();
        let (tx, rx) = std::sync::mpsc::channel();
        self.export_rx = Some(rx);
        eprintln!(
            "[mg-studio] exporting {} via {} ...",
            out.display(),
            mg_bin.display()
        );
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new(&mg_bin);
            cmd.arg("render")
                .arg(&scene)
                .args([
                    "--width",
                    &width.to_string(),
                    "--height",
                    &height.to_string(),
                    "--force",
                    "--out",
                ])
                .arg(&out_clone);
            if let Some(ref ad) = assets_dir {
                cmd.arg("--assets-dir").arg(ad);
            }
            for kv in &vars {
                cmd.args(["--set", kv]);
            }
            let status = match cmd.output() {
                Ok(output) if output.status.success() => {
                    let msg = format!("Exported {}", out_clone.display());
                    eprintln!("[mg-studio] {msg}");
                    ExportStatus {
                        kind: "mp4".to_string(),
                        path: out_clone.display().to_string(),
                        ok: true,
                        message: msg,
                    }
                }
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let detail = stderr
                        .lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("")
                        .trim();
                    let msg = if detail.is_empty() {
                        format!("Export failed (exit {})", output.status)
                    } else {
                        format!("Export failed: {detail}")
                    };
                    eprintln!("[mg-studio] {msg}");
                    ExportStatus {
                        kind: "mp4".to_string(),
                        path: out_clone.display().to_string(),
                        ok: false,
                        message: msg,
                    }
                }
                Err(e) => {
                    let msg = format!("Failed to run {}: {e}", mg_bin.display());
                    eprintln!("[mg-studio] {msg}");
                    ExportStatus {
                        kind: "mp4".to_string(),
                        path: out_clone.display().to_string(),
                        ok: false,
                        message: msg,
                    }
                }
            };
            let _ = tx.send(status);
        });
        out
    }

    pub fn snapshot(&self) -> StudioSnapshot {
        StudioSnapshot {
            revision: self.revision,
            scene: self.args.scene.display().to_string(),
            main_file: self.main_file_rel(),
            width: self.args.width,
            height: self.args.height,
            fps: self.fps(),
            total_frames: self.total_frames(),
            duration_seconds: self.rt.info.duration_seconds,
            beat_grid: self.rt.info.beat_grid,
            shots: self.rt.info.shots.clone(),
            frame: self.frame.min(self.total_frames() - 1),
            pass: self.current_pass().as_str().to_string(),
            passes: PASSES.iter().map(|p| p.as_str().to_string()).collect(),
            guides: self.guides,
            playing: self.playing,
            vars: self.vars.clone(),
            vars_schema: self.rt.info.vars_schema.clone(),
            waveform_peaks: self.waveform_peaks.clone(),
            qa_markers: self.qa_markers.clone(),
            audio_lufs: self.audio_lufs,
            has_audio: self.audio_wav.is_some() || !self.waveform_peaks.is_empty(),
            audio_rev: self.audio_rev,
            reload_error: self.reload_error.clone(),
            error_line: self.error_line,
            warnings: self.warnings.clone(),
            files: self.list_editable_files(),
            last_export: self.last_export.clone(),
            backend: self.backend_label.clone(),
        }
    }
}

pub fn resolve_mg_render_bin_from(current_exe: Option<&Path>) -> PathBuf {
    let exe_name = if std::env::consts::EXE_EXTENSION.is_empty() {
        "mg-render".to_string()
    } else {
        format!("mg-render.{}", std::env::consts::EXE_EXTENSION)
    };
    if let Some(dir) = current_exe.and_then(Path::parent) {
        let candidate = dir.join(&exe_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from("mg-render")
}

pub fn resolve_mg_render_bin() -> PathBuf {
    let exe = std::env::current_exe().ok();
    resolve_mg_render_bin_from(exe.as_deref())
}

pub fn render_error_banner_rgba(
    width: u32,
    height: u32,
    err: &str,
    assets: &mut OverlayAssets,
    registry: &AssetRegistry,
) -> Option<Vec<u8>> {
    use mg_render::overlay::layout::{Align, OverlayDoc, OverlayNode, PanelStyle};
    use mg_render::overlay::text::TextStyle;
    let doc = OverlayDoc {
        nodes: vec![OverlayNode::Panel {
            style: PanelStyle {
                x: Some(16.0),
                y: Some(16.0),
                w: Some((width as f32 - 32.0).max(100.0)),
                pad: 14.0,
                radius: 8.0,
                bg: Some([127, 29, 29, 225]),
                border: Some([248, 113, 113, 255]),
                border_width: 2.0,
                align: Align::Start,
                ..PanelStyle::default()
            },
            children: vec![OverlayNode::Text {
                content: err.lines().take(6).collect::<Vec<_>>().join("\n"),
                font: None,
                style: TextStyle {
                    size: 16.0,
                    color: [255, 240, 240, 255],
                    max_width: Some((width as f32 - 64.0).max(100.0)),
                    ..TextStyle::default()
                },
                x: None,
                y: None,
                w: Some((width as f32 - 64.0).max(100.0)),
            }],
        }],
    };
    let pm = render_overlay_doc(&doc, width, height, 0.0, assets, registry).ok()?;
    let mut out = vec![0u8; (width * height * 4) as usize];
    composite_pixmap_over_rgba(&mut out, width, height, &pm);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_error_line_extracts_luau_line_numbers() {
        assert_eq!(
            parse_error_line("starter.luau:42: unexpected symbol"),
            Some(42)
        );
        assert_eq!(
            parse_error_line("[string \"scene.luau\"]:17: attempt to index nil"),
            Some(17)
        );
        assert_eq!(parse_error_line("syntax error on line 9"), Some(9));
        assert_eq!(parse_error_line("plain error with no line"), None);
    }

    #[test]
    fn wav_encoder_writes_valid_riff_header() {
        let samples = vec![[0.0, 0.0], [0.5, -0.5], [1.0, -1.0]];
        let wav = encode_wav_pcm16(&samples, 48_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + samples.len() * 4);
    }

    #[test]
    fn timeline_bar_height_includes_waveform() {
        assert_eq!(timeline_bar_height(false, 540), 30);
        assert_eq!(timeline_bar_height(true, 540), 48);
        assert_eq!(timeline_bar_height(true, 20), 20);
    }

    #[test]
    fn json_var_conversion_handles_hex_and_primitives() {
        assert_eq!(
            json_to_scene_var(&serde_json::json!(true)).unwrap(),
            SceneVar::Bool(true)
        );
        assert_eq!(
            json_to_scene_var(&serde_json::json!(1.5)).unwrap(),
            SceneVar::Number(1.5)
        );
        assert_eq!(
            json_to_scene_var(&serde_json::json!("0xff511b")).unwrap(),
            SceneVar::Number(0xff511b as f64)
        );
        assert_eq!(
            json_to_scene_var(&serde_json::json!("hello")).unwrap(),
            SceneVar::String("hello".to_string())
        );
    }

    #[test]
    fn sandbox_rejects_traversal_and_absolute_paths() {
        let session = StudioSession::new(
            Args {
                scene: PathBuf::from("../../examples/starter.luau"),
                width: 320,
                height: 180,
                assets_dir: None,
                software: false,
                cpu_raster: true,
                vars: Vec::new(),
                serve: false,
                host: "127.0.0.1".to_string(),
                port: 4173,
            },
            false,
        )
        .expect("load starter example");
        assert!(session.resolve_editable_path("../Cargo.toml").is_err());
        assert!(session.resolve_editable_path("/etc/passwd").is_err());
        assert!(session.resolve_editable_path("binary.glb").is_err());
        let (name, src) = session.read_sandboxed_file("starter.luau").unwrap();
        assert_eq!(name, "starter.luau");
        assert!(src.contains("shot"));
    }

    #[test]
    fn resolve_mg_render_bin_prefers_sibling_then_path_fallback() {
        let tmp =
            std::env::temp_dir().join(format!("mg_studio_resolve_bin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let fake_studio = tmp.join("mg-studio");
        assert_eq!(
            resolve_mg_render_bin_from(Some(&fake_studio)),
            PathBuf::from("mg-render")
        );
        let exe_name = if std::env::consts::EXE_EXTENSION.is_empty() {
            "mg-render".to_string()
        } else {
            format!("mg-render.{}", std::env::consts::EXE_EXTENSION)
        };
        let sibling = tmp.join(&exe_name);
        std::fs::write(&sibling, b"").unwrap();
        assert_eq!(resolve_mg_render_bin_from(Some(&fake_studio)), sibling);
        assert_eq!(resolve_mg_render_bin_from(None), PathBuf::from("mg-render"));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
