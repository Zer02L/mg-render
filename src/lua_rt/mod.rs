//! Sandboxed Luau scene runtime, shot metadata, framing validation, and reusable frame evaluation.

mod bindings;
mod convert;
mod errors;
mod include;
mod manifest;
#[cfg(feature = "overlay-2d")]
mod overlay_rt;
mod stdlib;
#[cfg(test)]
mod tests;
mod validate;
pub mod vars;

pub use errors::{SceneError, extract_luau_line};
#[cfg(feature = "overlay-2d")]
pub use overlay_rt::OverlayScriptRuntime;
pub use vars::{
    SceneVar, SceneVars, VarSchemaEntry, VarsSchema, merge_scene_vars_json, parse_scene_vars,
    parse_vars_schema, register_scene_vars, resolve_and_validate_vars, scene_var_token,
    vars_sha256,
};

use anyhow::{Context, Result, bail};
use mlua::{Function, Lua, RegistryKey, Table, Value, VmState};
use serde::Serialize;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::assets::{AssetRegistry, LocalAssetCache};
#[cfg(feature = "audio-mix")]
use crate::audio_mix::{AudioClipSpec, MasterConfig};
#[cfg(feature = "overlay-2d")]
use crate::overlay::{
    OverlayAssets, layout::render_overlay_doc, luau::LuaUi, luau::register_overlay_helpers,
};
use crate::scene::{
    CameraUniforms, RenderPass, SceneData, SceneInstance, TransitionSpec, Triangle,
};
use crate::telemetry::ShotFraming;

use bindings::LuaScene;
use errors::{format_luau_error, format_luau_error_at};
use include::register_include;
#[cfg(feature = "audio-mix")]
use manifest::{parse_audio_clips, parse_audio_master};
use manifest::{parse_beat_grid, parse_shot_transition};
use stdlib::register_globals;

const LUAU_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const FRAME_TIME_BUDGET_US: u64 = 500_000;
const FRAME_INTERRUPT_BUDGET: u64 = 500_000;

#[derive(Clone, Debug, Serialize)]
pub struct ShotInfo {
    pub shot: usize, // 1-based
    pub name: String,
    pub first: usize, // 0-based inclusive
    pub frames: usize,
    pub end_exclusive: usize,
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub cut_in: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transition: Option<TransitionSpec>,
}

/// Optional derived musical timing grid layered on top of integer `frame`/`fps`.
#[derive(Copy, Clone, Debug, Serialize)]
pub struct BeatGrid {
    pub bpm: f64,
    pub beat_offset_sec: f64,
    pub beats_per_bar: u32,
}

impl BeatGrid {
    /// Continuous beat position at `frame` (`fps` is always the authoritative primary clock).
    #[inline]
    pub fn beat_at_frame_f64(self, frame: f64, fps: u32) -> f64 {
        let t = frame / fps.max(1) as f64;
        (t - self.beat_offset_sec) * (self.bpm / 60.0)
    }

    /// Continuous beat position at `frame` (`fps` is always the authoritative primary clock).
    #[inline]
    pub fn beat_at_frame(self, frame: usize, fps: u32) -> f64 {
        self.beat_at_frame_f64(frame as f64, fps)
    }

    #[inline]
    pub fn populate_table(self, beat_tbl: &Table, frame: usize, fps: u32) -> mlua::Result<()> {
        self.populate_table_at(beat_tbl, frame, 0.0, fps)
    }

    #[inline]
    pub fn populate_table_at(
        self,
        beat_tbl: &Table,
        frame: usize,
        time_offset_frames: f64,
        fps: u32,
    ) -> mlua::Result<()> {
        let b = self.beat_at_frame_f64(frame as f64 + time_offset_frames, fps);
        let b_idx = b.floor() as i64;
        let bpb = self.beats_per_bar.max(1) as i64;
        let bar = b_idx.div_euclid(bpb) + 1;
        let beat_u = b.rem_euclid(1.0);
        let prev_idx = if frame == 0 {
            b_idx - 1
        } else {
            self.beat_at_frame(frame - 1, fps).floor() as i64
        };
        let on_beat = frame == 0 && beat_u < 1e-6 || b_idx > prev_idx;
        let on_bar = on_beat && b_idx.rem_euclid(bpb) == 0;
        beat_tbl.set("bpm", self.bpm)?;
        beat_tbl.set("beat", b)?;
        beat_tbl.set("beat_index", b_idx)?;
        beat_tbl.set("bar", bar)?;
        beat_tbl.set("beat_u", beat_u)?;
        beat_tbl.set("on_beat", on_beat)?;
        beat_tbl.set("on_bar", on_bar)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CompatIssue {
    pub severity: &'static str,
    pub code: &'static str,
    pub message: String,
    pub fix: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct FilmInfo {
    pub fps: u32,
    pub total_frames: usize,
    pub duration_seconds: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beat_grid: Option<BeatGrid>,
    #[serde(skip_serializing_if = "VarsSchema::is_empty")]
    pub vars_schema: VarsSchema,
    pub shots: Vec<ShotInfo>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShotValidation {
    pub shot: usize,
    pub name: String,
    pub frames: usize,
    pub first_triangles: usize,
    pub last_triangles: usize,
    pub first_lens_mm: f32,
    pub last_lens_mm: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct ValidationReport {
    pub schema_version: u32,
    pub ok: bool,
    pub scene: String,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub total_frames: usize,
    pub duration_seconds: f64,
    pub wgsl_ok: bool,
    pub suggested_depth_range: Option<[f32; 2]>,
    pub shots: Vec<ShotValidation>,
    pub framing: Vec<ShotFraming>,
    pub models_loaded: Vec<String>,
    pub retained_meshes: usize,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub compat_issues: Vec<CompatIssue>,
    #[serde(skip_serializing_if = "VarsSchema::is_empty")]
    pub vars_schema: VarsSchema,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub geometry_lint: Vec<crate::inspect::GeometryLintFinding>,
    #[cfg(feature = "overlay-2d")]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overlay_qa: Vec<crate::overlay::OverlayQaFinding>,
    pub elapsed_ms: f64,
}

#[derive(Copy, Clone, Debug)]
pub struct ValidateConfig {
    pub wgsl_ok: bool,
    pub all_frames: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub jobs: Option<usize>,
    pub elapsed_start: Instant,
}

impl ValidateConfig {
    #[cfg(test)]
    pub fn new(wgsl_ok: bool, all_frames: bool, elapsed_start: Instant) -> Self {
        Self {
            wgsl_ok,
            all_frames,
            width: None,
            height: None,
            jobs: None,
            elapsed_start,
        }
    }
}

/// Parameters for `SceneRuntime::evaluate_frame_into`.
#[derive(Copy, Clone, Debug)]
pub struct EvalFrameConfig {
    pub frame: usize,
    pub pass: RenderPass,
    pub width: u32,
    pub height: u32,
    pub guides: bool,
    pub depth_range: Option<(f32, f32)>,
}

pub struct PreparedFrame {
    pub frame_idx: usize,
    pub shot_num: usize,
    pub lens_mm: f32,
    pub uniforms: CameraUniforms,
    pub triangles: Vec<Triangle>,
    pub instances: Vec<SceneInstance>,
}

struct GuardState {
    epoch: Instant,
    deadline_us: AtomicU64,
    counter: AtomicU64,
}

impl GuardState {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            deadline_us: AtomicU64::new(FRAME_TIME_BUDGET_US),
            counter: AtomicU64::new(0),
        }
    }

    fn arm(&self) {
        self.counter.store(0, Ordering::Relaxed);
        let now_us = self.epoch.elapsed().as_micros() as u64;
        self.deadline_us.store(
            now_us.saturating_add(FRAME_TIME_BUDGET_US),
            Ordering::Relaxed,
        );
    }

    fn check(&self) -> mlua::Result<VmState> {
        let count = self.counter.fetch_add(1, Ordering::Relaxed);
        if count > FRAME_INTERRUPT_BUDGET {
            return Err(mlua::Error::runtime(
                "Luau execution exceeded step budget (possible infinite loop)",
            ));
        }
        if count & 0x3ff == 0
            && (self.epoch.elapsed().as_micros() as u64) > self.deadline_us.load(Ordering::Relaxed)
        {
            return Err(mlua::Error::runtime(
                "Luau execution exceeded 500ms frame timeout (possible infinite loop)",
            ));
        }
        Ok(VmState::Continue)
    }
}

pub struct SceneRuntime {
    lua: Lua,
    guard: Arc<GuardState>,
    scene_data: Rc<RefCell<SceneData>>,
    registry: Arc<AssetRegistry>,
    scene_key: RegistryKey,
    beat_key: RegistryKey,
    stage_keys: Vec<RegistryKey>,
    #[cfg(feature = "overlay-2d")]
    global_overlay_key: Option<RegistryKey>,
    #[cfg(feature = "overlay-2d")]
    shot_overlay_keys: Vec<Option<RegistryKey>>,
    #[cfg(feature = "overlay-2d")]
    overlay_assets: RefCell<OverlayAssets>,
    #[cfg(feature = "audio-mix")]
    pub audio_clips: Vec<AudioClipSpec>,
    #[cfg(feature = "audio-mix")]
    pub audio_master: Option<MasterConfig>,
    pub vars: SceneVars,
    pub unknown_vars: Vec<String>,
    source: String,
    pub info: FilmInfo,
    pub path: String,
}

impl SceneRuntime {
    pub fn load_file(path: &Path) -> Result<Self> {
        Self::load_file_with_assets(path, None)
    }

    pub fn load_file_with_assets(path: &Path, assets_dir: Option<&Path>) -> Result<Self> {
        Self::load_file_with_assets_and_vars(path, assets_dir, &SceneVars::new())
    }

    pub fn load_file_with_assets_and_vars(
        path: &Path,
        assets_dir: Option<&Path>,
        vars: &SceneVars,
    ) -> Result<Self> {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read scene file {}", path.display()))?;
        let scene_root = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        let registry = Arc::new(AssetRegistry::new(
            scene_root,
            assets_dir.map(Path::to_path_buf),
        ));
        Self::load_source_with_registry_and_vars(
            &path.display().to_string(),
            &source,
            registry,
            vars,
        )
    }

    #[cfg(test)]
    pub fn load_source(name: &str, source: &str) -> Result<Self> {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let registry = Arc::new(AssetRegistry::new(root, None));
        Self::load_source_with_registry_and_vars(name, source, registry, &SceneVars::new())
    }

    pub fn load_source_with_registry(
        name: &str,
        source: &str,
        registry: Arc<AssetRegistry>,
    ) -> Result<Self> {
        Self::load_source_with_registry_and_vars(name, source, registry, &SceneVars::new())
    }

    pub fn load_source_with_registry_and_vars(
        name: &str,
        source: &str,
        registry: Arc<AssetRegistry>,
        vars: &SceneVars,
    ) -> Result<Self> {
        let lua = Lua::new();
        register_globals(&lua)?;
        register_scene_vars(&lua, vars)?;
        #[cfg(feature = "overlay-2d")]
        register_overlay_helpers(&lua)?;
        register_include(&lua, Arc::clone(&registry))?;
        lua.sandbox(true).context("failed to enable Luau sandbox")?;
        lua.set_memory_limit(LUAU_MEMORY_LIMIT_BYTES)
            .context("failed to set Luau memory limit")?;

        let guard = Arc::new(GuardState::new());
        {
            let g = Arc::clone(&guard);
            lua.set_interrupt(move |_| g.check());
        }
        guard.arm();

        let scene_data = Rc::new(RefCell::new(SceneData::default()));
        let scene_ud = lua
            .create_userdata(LuaScene {
                data: Rc::clone(&scene_data),
                assets: RefCell::new(LocalAssetCache::new(Arc::clone(&registry))),
            })
            .map_err(|e| format_luau_error(name, source, e))?;
        let scene_key = lua
            .create_registry_value(Value::UserData(scene_ud))
            .map_err(|e| format_luau_error(name, source, e))?;

        let root: Table = lua
            .load(source)
            .set_name(name)
            .eval()
            .map_err(|e| format_luau_error(name, source, e))?;

        let fps_raw: i64 = root
            .get("fps")
            .with_context(|| format!("{name}: scene table must contain integer field `fps`"))?;
        if !(1..=240).contains(&fps_raw) {
            bail!("{name}: `fps` must be in 1..=240 (got {fps_raw})");
        }
        let fps = fps_raw as u32;

        let parse_opt_dim = |field: &str| -> Result<Option<u32>> {
            match root.get::<Option<i64>>(field)? {
                None => Ok(None),
                Some(v) if (1..=4096).contains(&v) => Ok(Some(v as u32)),
                Some(v) => bail!("{name}: `{field}` must be in 1..=4096 (got {v})"),
            }
        };
        let scene_width = parse_opt_dim("width")?;
        let scene_height = parse_opt_dim("height")?;

        let shots_tbl: Table = root
            .get("shots")
            .with_context(|| format!("{name}: scene table must contain array field `shots`"))?;

        let mut shots = Vec::new();
        let mut stage_keys = Vec::new();
        #[cfg(feature = "overlay-2d")]
        let mut shot_overlay_keys: Vec<Option<RegistryKey>> = Vec::new();
        let mut cursor = 0usize;

        #[cfg(feature = "overlay-2d")]
        let global_overlay_key: Option<RegistryKey> =
            match root.get::<Option<Function>>("overlay")? {
                Some(f) => Some(
                    lua.create_registry_value(f)
                        .map_err(|e| format_luau_error(name, source, e))?,
                ),
                None => None,
            };

        let vars_schema = parse_vars_schema(&root, name)?;
        let (effective_vars, unknown_vars) = resolve_and_validate_vars(&vars_schema, vars)?;
        if !vars_schema.is_empty() {
            register_scene_vars(&lua, &effective_vars)?;
        }

        let beat_grid = parse_beat_grid(&root, fps, name)?;

        #[cfg(feature = "audio-mix")]
        let audio_clips = parse_audio_clips(&root, fps, beat_grid, name)?;
        #[cfg(feature = "audio-mix")]
        let audio_master = parse_audio_master(&root, name)?;

        for (idx, shot_val) in shots_tbl.sequence_values::<Table>().enumerate() {
            let shot_tbl = shot_val.map_err(|e| format_luau_error(name, source, e))?;
            let shot_num = idx + 1;
            let shot_name: String = shot_tbl.get("name").with_context(|| {
                format!("{name}: shot #{shot_num} must contain string field `name`")
            })?;
            if shot_name.is_empty() || shot_name.chars().any(|c| c.is_control()) {
                bail!("{name}: shot #{shot_num} has invalid name {shot_name:?}");
            }
            let frames_raw: i64 = shot_tbl.get("frames").with_context(|| {
                format!("{name}: shot #{shot_num} ({shot_name}) must contain integer `frames`")
            })?;
            if !(1..=1_000_000).contains(&frames_raw) {
                bail!(
                    "{name}: shot #{shot_num} ({shot_name}) `frames` must be in 1..=1000000 (got {frames_raw})"
                );
            }
            let frames = frames_raw as usize;
            let stage_fn: Function = shot_tbl.get("stage").with_context(|| {
                format!("{name}: shot #{shot_num} ({shot_name}) must contain function `stage`")
            })?;
            let key = lua
                .create_registry_value(stage_fn)
                .map_err(|e| format_luau_error(name, source, e))?;
            stage_keys.push(key);
            #[cfg(feature = "overlay-2d")]
            {
                let ov_key = match shot_tbl.get::<Option<Function>>("overlay")? {
                    Some(f) => Some(
                        lua.create_registry_value(f)
                            .map_err(|e| format_luau_error(name, source, e))?,
                    ),
                    None => None,
                };
                shot_overlay_keys.push(ov_key);
            }
            let transition = parse_shot_transition(&shot_tbl, name, shot_num, frames)?;
            shots.push(ShotInfo {
                shot: shot_num,
                name: shot_name,
                first: cursor,
                frames,
                end_exclusive: cursor + frames,
                start_seconds: cursor as f64 / fps as f64,
                duration_seconds: frames as f64 / fps as f64,
                cut_in: idx > 0,
                transition,
            });
            cursor += frames;
        }

        if shots.is_empty() {
            bail!("{name}: `shots` must contain at least one shot");
        }

        let info = FilmInfo {
            fps,
            total_frames: cursor,
            duration_seconds: cursor as f64 / fps as f64,
            width: scene_width,
            height: scene_height,
            beat_grid,
            vars_schema,
            shots,
        };

        let beat_tbl = lua
            .create_table()
            .map_err(|e| format_luau_error(name, source, e))?;
        let beat_key = lua
            .create_registry_value(beat_tbl)
            .map_err(|e| format_luau_error(name, source, e))?;

        Ok(Self {
            lua,
            guard,
            scene_data,
            registry,
            scene_key,
            beat_key,
            stage_keys,
            #[cfg(feature = "overlay-2d")]
            global_overlay_key,
            #[cfg(feature = "overlay-2d")]
            shot_overlay_keys,
            #[cfg(feature = "overlay-2d")]
            overlay_assets: RefCell::new(OverlayAssets::default()),
            #[cfg(feature = "audio-mix")]
            audio_clips,
            #[cfg(feature = "audio-mix")]
            audio_master,
            vars: effective_vars,
            unknown_vars,
            source: source.to_string(),
            info,
            path: name.to_string(),
        })
    }

    pub fn asset_registry(&self) -> Arc<AssetRegistry> {
        Arc::clone(&self.registry)
    }

    #[cfg(feature = "overlay-2d")]
    pub fn has_overlay(&self) -> bool {
        self.global_overlay_key.is_some() || self.shot_overlay_keys.iter().any(Option::is_some)
    }

    pub fn set_transparent_bg(&self, transparent: bool) {
        self.scene_data.borrow_mut().transparent_bg = transparent;
    }

    fn populate_beat_table_at(
        &self,
        frame: usize,
        shot: (usize, usize, usize, usize), // (shot_num, shot_first, local_frame, length)
        time_offset_frames: f64,
        clean: bool,
    ) -> Result<Table> {
        let (shot_num, shot_first, local_frame, length) = shot;
        let fps = self.info.fps;
        let max_local = length.saturating_sub(1) as f64;
        let frac_local = (local_frame as f64 + time_offset_frames).clamp(0.0, max_local);
        let frac_frame = shot_first as f64 + frac_local;
        let u = if length <= 1 {
            0.0
        } else {
            frac_local / max_local
        };
        let beat: Table = self.lua.registry_value(&self.beat_key)?;
        beat.set("frame", frame)?;
        beat.set("shot", shot_num)?;
        beat.set("local_frame", local_frame)?;
        beat.set("length", length)?;
        beat.set("fps", fps)?;
        beat.set("time", frac_frame / fps as f64)?;
        beat.set("shot_time", frac_local / fps as f64)?;
        beat.set("u", u)?;
        beat.set("clean", clean)?;
        if let Some(bg) = self.info.beat_grid {
            bg.populate_table_at(&beat, frame, frac_frame - frame as f64, fps)?;
        }
        Ok(beat)
    }

    #[cfg(feature = "overlay-2d")]
    pub fn render_overlay_for_frame(
        &self,
        frame: usize,
        width: u32,
        height: u32,
        camera: Option<CameraUniforms>,
    ) -> Result<Option<tiny_skia::Pixmap>> {
        self.render_overlay_for_frame_at(frame, 0.0, width, height, camera)
    }

    #[cfg(feature = "overlay-2d")]
    fn eval_overlay_doc_at(
        &self,
        frame: usize,
        time_offset_frames: f64,
        width: u32,
        height: u32,
        camera: Option<CameraUniforms>,
    ) -> Result<Option<(crate::overlay::layout::OverlayDoc, f64)>> {
        let (shot_num, shot_first, length, local_frame, shot_fn_key) = {
            let (shot, local_frame) = self.shot_for_frame(frame)?;
            let shot_idx = shot.shot - 1;
            let key = self
                .shot_overlay_keys
                .get(shot_idx)
                .and_then(|o| o.as_ref());
            (shot.shot, shot.first, shot.frames, local_frame, key)
        };
        if self.global_overlay_key.is_none() && shot_fn_key.is_none() {
            return Ok(None);
        }
        let fps = self.info.fps;
        let max_local = length.saturating_sub(1) as f64;
        let frac_frame =
            shot_first as f64 + (local_frame as f64 + time_offset_frames).clamp(0.0, max_local);
        let beat = self.populate_beat_table_at(
            frame,
            (shot_num, shot_first, local_frame, length),
            time_offset_frames,
            false,
        )?;

        let ui = LuaUi::new(width, height, camera);
        let ui_ud = self.lua.create_userdata(ui.clone())?;
        self.guard.arm();

        if let Some(fk) = shot_fn_key {
            let f: Function = self.lua.registry_value(fk)?;
            f.call::<()>((Value::UserData(ui_ud.clone()), beat.clone()))
                .map_err(|e| format_luau_error(&self.path, &self.source, e))?;
        }
        if let Some(ref gk) = self.global_overlay_key {
            let f: Function = self.lua.registry_value(gk)?;
            f.call::<()>((Value::UserData(ui_ud), beat))
                .map_err(|e| format_luau_error(&self.path, &self.source, e))?;
        }
        let doc = ui.take_doc();
        if doc.is_empty() {
            return Ok(None);
        }
        Ok(Some((doc, frac_frame / fps as f64)))
    }

    #[cfg(feature = "overlay-2d")]
    pub fn audit_overlay_for_frame(
        &self,
        shot: usize,
        frame: usize,
        width: u32,
        height: u32,
        camera: Option<CameraUniforms>,
    ) -> Result<Vec<crate::overlay::OverlayQaFinding>> {
        let Some((doc, _)) = self.eval_overlay_doc_at(frame, 0.0, width, height, camera)? else {
            return Ok(Vec::new());
        };
        let mut assets = self.overlay_assets.borrow_mut();
        crate::overlay::layout::audit_overlay_doc(
            &doc,
            shot,
            frame,
            width,
            height,
            &mut assets,
            &self.registry,
        )
    }

    #[cfg(feature = "overlay-2d")]
    pub fn render_overlay_for_frame_at(
        &self,
        frame: usize,
        time_offset_frames: f64,
        width: u32,
        height: u32,
        camera: Option<CameraUniforms>,
    ) -> Result<Option<tiny_skia::Pixmap>> {
        let Some((doc, time_sec)) =
            self.eval_overlay_doc_at(frame, time_offset_frames, width, height, camera)?
        else {
            return Ok(None);
        };
        let mut assets = self.overlay_assets.borrow_mut();
        let pm = render_overlay_doc(&doc, width, height, time_sec, &mut assets, &self.registry)?;
        Ok(Some(pm))
    }

    #[cfg(test)]
    pub fn registry(&self) -> Arc<AssetRegistry> {
        Arc::clone(&self.registry)
    }

    pub fn shot_info(&self, shot_num: usize) -> &ShotInfo {
        &self.info.shots[shot_num - 1]
    }

    pub fn shot_for_frame(&self, frame: usize) -> Result<(&ShotInfo, usize)> {
        if frame >= self.info.total_frames {
            bail!(
                "frame {frame} outside film range 0..{}",
                self.info.total_frames
            );
        }
        let idx = self
            .info
            .shots
            .partition_point(|s| s.end_exclusive <= frame);
        let shot = &self.info.shots[idx];
        Ok((shot, frame - shot.first))
    }

    /// Evaluate a single frame and return `(shot_num, lens_mm)` without cloning `ShotInfo`.
    pub fn evaluate_frame(&mut self, frame: usize, pass: RenderPass) -> Result<(usize, f32)> {
        self.evaluate_frame_at(frame, 0.0, pass)
    }

    /// Evaluate a frame at a sub-frame shutter offset (in frames), clamped within the shot.
    pub fn evaluate_frame_at(
        &mut self,
        frame: usize,
        time_offset_frames: f64,
        pass: RenderPass,
    ) -> Result<(usize, f32)> {
        let (shot_num, shot_first, length, local_frame) = {
            let (shot, local) = self.shot_for_frame(frame)?;
            (shot.shot, shot.first, shot.frames, local)
        };
        let shot_idx = shot_num - 1;
        self.scene_data.borrow_mut().reset(pass.is_clean());
        self.guard.arm();

        let beat = self.populate_beat_table_at(
            frame,
            (shot_num, shot_first, local_frame, length),
            time_offset_frames,
            pass.is_clean(),
        )?;

        let stage_fn: Function = self.lua.registry_value(&self.stage_keys[shot_idx])?;
        let scene_val: Value = self.lua.registry_value(&self.scene_key)?;
        stage_fn.call::<()>((scene_val, beat)).map_err(|e| {
            format_luau_error_at(&self.path, &self.source, e, Some(shot_num), Some(frame))
        })?;

        let lens = self.scene_data.borrow().lens_mm;
        Ok((shot_num, lens))
    }

    pub fn scene_data(&self) -> std::cell::Ref<'_, SceneData> {
        self.scene_data.borrow()
    }

    pub fn evaluate_frame_into(
        &mut self,
        cfg: &EvalFrameConfig,
        reused_tris: Vec<Triangle>,
        reused_instances: Vec<SceneInstance>,
    ) -> Result<PreparedFrame> {
        {
            let mut sd = self.scene_data.borrow_mut();
            sd.triangles = reused_tris;
            sd.instances = reused_instances;
        }
        let (shot_num, lens_mm) = self.evaluate_frame(cfg.frame, cfg.pass)?;
        let mut sd = self.scene_data.borrow_mut();
        let uniforms =
            sd.build_uniforms_ext(cfg.width, cfg.height, cfg.pass, cfg.guides, cfg.depth_range)?;
        let triangles = std::mem::take(&mut sd.triangles);
        let instances = std::mem::take(&mut sd.instances);
        Ok(PreparedFrame {
            frame_idx: cfg.frame,
            shot_num,
            lens_mm,
            uniforms,
            triangles,
            instances,
        })
    }
}
