//! Sandboxed Luau scene runtime, shot metadata, framing validation, and reusable frame evaluation.

mod bindings;
mod convert;
mod stdlib;
#[cfg(test)]
mod tests;
pub mod vars;

pub use vars::{SceneVar, SceneVars, parse_scene_vars, register_scene_vars, vars_sha256};

use anyhow::{Context, Result, anyhow, bail};
use mlua::{Function, Lua, RegistryKey, Table, Value, VmState};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::assets::{AssetRegistry, LocalAssetCache};
#[cfg(feature = "audio-mix")]
use crate::audio_mix::{AudioClipSpec, AudioRole, DuckConfig, DuckCurve, MasterConfig};
#[cfg(feature = "overlay-2d")]
use crate::overlay::{
    OverlayAssets, layout::render_overlay_doc, luau::LuaUi, luau::register_overlay_helpers,
};
use crate::scene::{
    CameraUniforms, RenderPass, SceneData, SceneInstance, TransitionKind, TransitionSpec, Triangle,
};
use crate::telemetry::{ShotFraming, analyze_frame_framing_with_depth};

use bindings::LuaScene;
use stdlib::register_globals;

const LUAU_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const FRAME_TIME_BUDGET_US: u64 = 500_000;
const FRAME_INTERRUPT_BUDGET: u64 = 500_000;
const MAX_INCLUDE_DEPTH: usize = 8;
const MAX_INCLUDE_FILE_BYTES: u64 = 1024 * 1024;

struct IncludeState {
    registry: Arc<AssetRegistry>,
    cache: HashMap<PathBuf, RegistryKey>,
    active_stack: Vec<PathBuf>,
}

struct IncludePopGuard {
    state: Rc<RefCell<IncludeState>>,
}

impl Drop for IncludePopGuard {
    fn drop(&mut self) {
        self.state.borrow_mut().active_stack.pop();
    }
}

fn freeze_value_tables(val: &Value, visited: &mut HashSet<usize>) -> mlua::Result<()> {
    if let Value::Table(tbl) = val {
        let ptr = tbl.to_pointer() as usize;
        if !visited.insert(ptr) {
            return Ok(());
        }
        for pair in tbl.pairs::<Value, Value>() {
            let (k, v) = pair?;
            freeze_value_tables(&k, visited)?;
            freeze_value_tables(&v, visited)?;
        }
        tbl.set_readonly(true);
    }
    Ok(())
}

fn register_include(lua: &Lua, registry: Arc<AssetRegistry>) -> Result<()> {
    let state = Rc::new(RefCell::new(IncludeState {
        registry,
        cache: HashMap::new(),
        active_stack: Vec::new(),
    }));
    let include_fn = lua.create_function(move |lua, rel_path: String| {
        let canon = {
            let st = state.borrow();
            let canon = st
                .registry
                .resolve_sandboxed_luau_path(&rel_path)
                .map_err(|e| mlua::Error::runtime(e.to_string()))?;
            if st.active_stack.contains(&canon) {
                return Err(mlua::Error::runtime(format!(
                    "include: cyclic include detected for {rel_path:?}"
                )));
            }
            if let Some(key) = st.cache.get(&canon) {
                let val: Value = lua.registry_value(key)?;
                return Ok(val);
            }
            if st.active_stack.len() >= MAX_INCLUDE_DEPTH {
                return Err(mlua::Error::runtime(format!(
                    "include: depth limit exceeded (MAX_INCLUDE_DEPTH={MAX_INCLUDE_DEPTH})"
                )));
            }
            canon
        };

        let meta = std::fs::metadata(&canon)
            .map_err(|e| mlua::Error::runtime(format!("include {rel_path:?}: {e}")))?;
        if meta.len() > MAX_INCLUDE_FILE_BYTES {
            return Err(mlua::Error::runtime(format!(
                "include {rel_path:?}: file size ({} B) exceeds MAX_INCLUDE_FILE_BYTES ({MAX_INCLUDE_FILE_BYTES})",
                meta.len()
            )));
        }
        let src = std::fs::read_to_string(&canon)
            .map_err(|e| mlua::Error::runtime(format!("include {rel_path:?}: {e}")))?;
        state
            .borrow()
            .registry
            .record_dependency_bytes(&canon, src.as_bytes());

        state.borrow_mut().active_stack.push(canon.clone());
        let _pop = IncludePopGuard {
            state: Rc::clone(&state),
        };

        let val: Value = lua
            .load(&src)
            .set_name(&rel_path)
            .eval()
            .map_err(|e| mlua::Error::runtime(format_luau_error(&rel_path, &src, e).to_string()))?;
        let mut visited = HashSet::new();
        freeze_value_tables(&val, &mut visited)?;
        let key = lua.create_registry_value(val.clone())?;
        state.borrow_mut().cache.insert(canon, key);
        Ok(val)
    })?;
    lua.globals().set("include", include_fn)?;
    Ok(())
}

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
    pub fn beat_at_frame(self, frame: usize, fps: u32) -> f64 {
        let t = frame as f64 / fps.max(1) as f64;
        (t - self.beat_offset_sec) * (self.bpm / 60.0)
    }

    #[inline]
    pub fn populate_table(self, beat_tbl: &Table, frame: usize, fps: u32) -> mlua::Result<()> {
        let b = self.beat_at_frame(frame, fps);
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
            vars: vars.clone(),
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

    #[cfg(feature = "overlay-2d")]
    pub fn render_overlay_for_frame(
        &self,
        frame: usize,
        width: u32,
        height: u32,
        camera: Option<CameraUniforms>,
    ) -> Result<Option<tiny_skia::Pixmap>> {
        let (shot, local_frame) = self.shot_for_frame(frame)?;
        let shot_idx = shot.shot - 1;
        let shot_fn_key = self
            .shot_overlay_keys
            .get(shot_idx)
            .and_then(|o| o.as_ref());
        if self.global_overlay_key.is_none() && shot_fn_key.is_none() {
            return Ok(None);
        }
        let fps = self.info.fps;
        let length = shot.frames;
        let u = if length <= 1 {
            0.0
        } else {
            local_frame as f64 / (length - 1) as f64
        };
        let beat: Table = self.lua.registry_value(&self.beat_key)?;
        beat.set("frame", frame)?;
        beat.set("shot", shot.shot)?;
        beat.set("local_frame", local_frame)?;
        beat.set("length", length)?;
        beat.set("fps", fps)?;
        beat.set("time", frame as f64 / fps as f64)?;
        beat.set("shot_time", local_frame as f64 / fps as f64)?;
        beat.set("u", u)?;
        beat.set("clean", false)?;
        if let Some(bg) = self.info.beat_grid {
            bg.populate_table(&beat, frame, fps)?;
        }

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
        let mut assets = self.overlay_assets.borrow_mut();
        let pm = render_overlay_doc(
            &doc,
            width,
            height,
            frame as f64 / fps as f64,
            &mut assets,
            &self.registry,
        )?;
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
        let (shot_num, length, local_frame) = {
            let (shot, local) = self.shot_for_frame(frame)?;
            (shot.shot, shot.frames, local)
        };
        let shot_idx = shot_num - 1;
        let fps = self.info.fps;
        let u = if length <= 1 {
            0.0
        } else {
            local_frame as f64 / (length - 1) as f64
        };

        self.scene_data.borrow_mut().reset(pass.is_clean());
        self.guard.arm();

        let beat: Table = self.lua.registry_value(&self.beat_key)?;
        beat.set("frame", frame)?;
        beat.set("shot", shot_num)?;
        beat.set("local_frame", local_frame)?;
        beat.set("length", length)?;
        beat.set("fps", fps)?;
        beat.set("time", frame as f64 / fps as f64)?;
        beat.set("shot_time", local_frame as f64 / fps as f64)?;
        beat.set("u", u)?;
        beat.set("clean", pass.is_clean())?;
        if let Some(bg) = self.info.beat_grid {
            bg.populate_table(&beat, frame, fps)?;
        }

        let stage_fn: Function = self.lua.registry_value(&self.stage_keys[shot_idx])?;
        let scene_val: Value = self.lua.registry_value(&self.scene_key)?;
        stage_fn.call::<()>((scene_val, beat)).map_err(|e| {
            let formatted = format_luau_error(
                &format!("{} (frame {frame}, shot {})", self.path, shot_num),
                &self.source,
                e,
            );
            anyhow!("{formatted}")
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

    pub fn validate(&mut self, cfg: ValidateConfig) -> Result<ValidationReport> {
        let width = cfg.width.or(self.info.width).unwrap_or(1920);
        let height = cfg.height.or(self.info.height).unwrap_or(1080);
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            bail!("invalid validation resolution {width}x{height} (expected 1..=4096)");
        }

        let effective_jobs = if cfg.all_frames {
            match cfg.jobs {
                Some(0) => bail!("--jobs must be >= 1"),
                Some(j) => j.clamp(1, 32).min(self.info.total_frames.max(1)),
                None if self.info.total_frames >= 30 => std::thread::available_parallelism()
                    .map(|v| v.get())
                    .unwrap_or(2)
                    .clamp(2, 4)
                    .min(self.info.total_frames),
                None => 1,
            }
        } else {
            1
        };

        if cfg.all_frames && effective_jobs > 1 {
            return self.validate_all_frames_parallel(width, height, effective_jobs, cfg);
        }

        let mut shot_reports = Vec::with_capacity(self.info.shots.len());
        let mut framing = Vec::with_capacity(self.info.shots.len());
        let mut warnings = Vec::new();
        let mut depth_min = f32::INFINITY;
        let mut depth_max = f32::NEG_INFINITY;
        let shots = self.info.shots.clone();

        for s in &shots {
            let mid_frame = s.first + s.frames / 2;
            let last_frame = s.end_exclusive - 1;
            let check_frames: Vec<usize> = if cfg.all_frames {
                (s.first..s.end_exclusive).collect()
            } else {
                let mut v = vec![s.first];
                if mid_frame != s.first && mid_frame != last_frame {
                    v.push(mid_frame);
                }
                if last_frame != s.first {
                    v.push(last_frame);
                }
                v
            };

            let mut first_tris = 0usize;
            let mut first_lens = 35.0_f32;
            let mut last_tris = 0usize;
            let mut last_lens = 35.0_f32;
            let mut warned_no_cam = false;
            let mut warned_empty = false;
            let mut mid_framing: Option<ShotFraming> = None;
            let mut extra_notes: Vec<String> = Vec::new();

            for &f in &check_frames {
                self.evaluate_frame(f, RenderPass::Guide)?;
                let sd = self.scene_data.borrow();
                let u = sd
                    .build_uniforms(width, height, RenderPass::Guide)
                    .with_context(|| {
                        format!("{}: shot {} ({}) frame {f}", self.path, s.shot, s.name)
                    })?;
                let tris_len = sd.total_triangles();
                let lens_mm = sd.lens_mm;
                let cam_set = sd.camera_set;
                if f == s.first {
                    first_tris = tris_len;
                    first_lens = lens_mm;
                }
                if f == last_frame {
                    last_tris = tris_len;
                    last_lens = lens_mm;
                }
                if !cam_set && !warned_no_cam {
                    warnings.push(format!(
                        "shot {} ({}) did not call scene:camera(...) on frame {f}",
                        s.shot, s.name
                    ));
                    warned_no_cam = true;
                }
                if tris_len == 0 && !warned_empty {
                    warnings.push(format!(
                        "shot {} ({}) emitted 0 triangles on frame {f}",
                        s.shot, s.name
                    ));
                    warned_empty = true;
                }
                if f == mid_frame || f == s.first || f == last_frame {
                    let (fr, db) = analyze_frame_framing_with_depth(
                        s.shot,
                        &s.name,
                        f,
                        &u,
                        &sd.triangles,
                        &sd.instances,
                        &self.registry,
                    );
                    if let Some((mn, mx)) = db {
                        depth_min = depth_min.min(mn);
                        depth_max = depth_max.max(mx);
                    }
                    if f == mid_frame {
                        mid_framing = Some(fr);
                    } else {
                        let edge_label = if f == s.first { "first" } else { "last" };
                        if let Some(ref b) = fr.lead {
                            if !b.visible {
                                extra_notes.push(format!(
                                    "LEAD not visible on {edge_label} frame (F{f:04})"
                                ));
                            } else if b.clipped {
                                extra_notes.push(format!(
                                    "LEAD clipped at frame edge on {edge_label} frame (F{f:04})"
                                ));
                            }
                        }
                    }
                }
            }

            if let Some(mut fr) = mid_framing {
                fr.notes.extend(extra_notes);
                framing.push(fr);
            }

            shot_reports.push(ShotValidation {
                shot: s.shot,
                name: s.name.clone(),
                frames: s.frames,
                first_triangles: first_tris,
                last_triangles: last_tris,
                first_lens_mm: first_lens,
                last_lens_mm: last_lens,
            });
        }

        // Early CPU QA: BeatGrid shot boundary alignment warnings.
        if let Some(bg) = self.info.beat_grid {
            for s in shots {
                if !s.cut_in {
                    continue;
                }
                let b = bg.beat_at_frame(s.first, self.info.fps);
                let dist_beats = (b - b.round()).abs();
                let dist_frames = dist_beats * (60.0 / bg.bpm) * self.info.fps as f64;
                if dist_frames > 1.0 {
                    warnings.push(format!(
                        "beat_align: shot {} ({}) cut at F{:04} is {dist_frames:.1} frames off nearest beat (beat={b:.2}, bpm={})",
                        s.shot, s.name, s.first, bg.bpm
                    ));
                }
            }
        }

        // Early CPU QA: audio timeline sanity checks (missing files, extreme gain).
        #[cfg(feature = "audio-mix")]
        for (idx, clip) in self.audio_clips.iter().enumerate() {
            if !clip.gain_db.is_finite() || clip.gain_db > 24.0 || clip.gain_db < -96.0 {
                warnings.push(format!(
                    "audio_sanity: audio[{}] ({}) has unusual gain_db={}",
                    idx + 1,
                    clip.src,
                    clip.gain_db
                ));
            }
            if let Err(e) =
                crate::audio_mix::resolve_sandboxed_audio_path(&self.registry, &clip.src)
            {
                warnings.push(format!("audio_missing: audio[{}]: {e}", idx + 1));
            }
        }

        let suggested_depth_range =
            (depth_min.is_finite() && depth_max.is_finite() && depth_max >= depth_min).then(|| {
                let near = ((depth_min * 0.85).max(0.1) * 10.0).floor() / 10.0;
                let far = ((depth_max * 1.15).max(depth_min + 1.0) * 10.0).ceil() / 10.0;
                [near, far]
            });

        let (retained_meshes, models_loaded) = self.registry.retained_summary();
        Ok(ValidationReport {
            schema_version: crate::cli::SCHEMA_VERSION,
            ok: true,
            scene: self.path.clone(),
            fps: self.info.fps,
            width,
            height,
            total_frames: self.info.total_frames,
            duration_seconds: self.info.duration_seconds,
            wgsl_ok: cfg.wgsl_ok,
            suggested_depth_range,
            shots: shot_reports,
            framing,
            models_loaded,
            retained_meshes,
            warnings,
            elapsed_ms: cfg.elapsed_start.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn validate_all_frames_parallel(
        &self,
        width: u32,
        height: u32,
        jobs: usize,
        cfg: ValidateConfig,
    ) -> Result<ValidationReport> {
        type FramingHit = (usize, usize, ShotFraming, Option<(f32, f32)>);
        #[derive(Default)]
        struct WorkerResult {
            frame_stats: Vec<(usize, usize, usize, f32, bool)>,
            framing_hits: Vec<FramingHit>,
        }
        let shots = &self.info.shots;
        let total = self.info.total_frames;
        let scene_name = &self.path;
        let scene_source = &self.source;
        let reg = &self.registry;
        let vars = &self.vars;

        let worker_results: Vec<WorkerResult> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..jobs)
                .map(|worker_id| {
                    let reg_c = Arc::clone(reg);
                    scope.spawn(move || -> Result<WorkerResult> {
                        let mut wrt = SceneRuntime::load_source_with_registry_and_vars(
                            scene_name,
                            scene_source,
                            reg_c,
                            vars,
                        )?;
                        let mut res = WorkerResult::default();
                        let mut f = worker_id;
                        while f < total {
                            let (shot_num, lens_mm) = wrt.evaluate_frame(f, RenderPass::Guide)?;
                            let s = &shots[shot_num - 1];
                            let mid_frame = s.first + s.frames / 2;
                            let last_frame = s.end_exclusive - 1;
                            let sd = wrt.scene_data.borrow();
                            let u = sd
                                .build_uniforms(width, height, RenderPass::Guide)
                                .with_context(|| {
                                    format!("{scene_name}: shot {} ({}) frame {f}", s.shot, s.name)
                                })?;
                            let tris_len = sd.total_triangles();
                            let cam_set = sd.camera_set;
                            res.frame_stats
                                .push((f, shot_num, tris_len, lens_mm, cam_set));
                            if f == mid_frame || f == s.first || f == last_frame {
                                let (fr, db) = analyze_frame_framing_with_depth(
                                    s.shot,
                                    &s.name,
                                    f,
                                    &u,
                                    &sd.triangles,
                                    &sd.instances,
                                    &wrt.registry,
                                );
                                res.framing_hits.push((shot_num, f, fr, db));
                            }
                            f += jobs;
                        }
                        Ok(res)
                    })
                })
                .collect();
            let mut out = Vec::with_capacity(handles.len());
            for h in handles {
                out.push(
                    h.join()
                        .map_err(|_| anyhow!("validation worker thread panicked"))??,
                );
            }
            Ok::<_, anyhow::Error>(out)
        })?;

        let mut all_stats = Vec::with_capacity(total);
        let mut all_framing = Vec::with_capacity(shots.len() * 3);
        for wr in worker_results {
            all_stats.extend(wr.frame_stats);
            all_framing.extend(wr.framing_hits);
        }
        all_stats.sort_by_key(|x| x.0);
        all_framing.sort_by_key(|x| (x.0, x.1));

        let mut warnings = Vec::new();
        let mut shot_reports = Vec::with_capacity(shots.len());
        let mut depth_min = f32::INFINITY;
        let mut depth_max = f32::NEG_INFINITY;
        let mut framing = Vec::with_capacity(shots.len());

        for s in shots {
            let last_frame = s.end_exclusive - 1;
            let mid_frame = s.first + s.frames / 2;
            let mut first_tris = 0usize;
            let mut first_lens = 35.0_f32;
            let mut last_tris = 0usize;
            let mut last_lens = 35.0_f32;
            let mut warned_no_cam = false;
            let mut warned_empty = false;

            for &(f, _, tris_len, lens_mm, cam_set) in &all_stats[s.first..s.end_exclusive] {
                if f == s.first {
                    first_tris = tris_len;
                    first_lens = lens_mm;
                }
                if f == last_frame {
                    last_tris = tris_len;
                    last_lens = lens_mm;
                }
                if !cam_set && !warned_no_cam {
                    warnings.push(format!(
                        "shot {} ({}) did not call scene:camera(...) on frame {f}",
                        s.shot, s.name
                    ));
                    warned_no_cam = true;
                }
                if tris_len == 0 && !warned_empty {
                    warnings.push(format!(
                        "shot {} ({}) emitted 0 triangles on frame {f}",
                        s.shot, s.name
                    ));
                    warned_empty = true;
                }
            }

            let mut mid_framing: Option<ShotFraming> = None;
            let mut extra_notes = Vec::new();
            for (sn, f, fr, db) in all_framing.iter().filter(|x| x.0 == s.shot) {
                let _ = sn;
                if let Some((mn, mx)) = *db {
                    depth_min = depth_min.min(mn);
                    depth_max = depth_max.max(mx);
                }
                if *f == mid_frame {
                    mid_framing = Some(fr.clone());
                } else {
                    let edge_label = if *f == s.first { "first" } else { "last" };
                    if let Some(ref b) = fr.lead {
                        if !b.visible {
                            extra_notes
                                .push(format!("LEAD not visible on {edge_label} frame (F{f:04})"));
                        } else if b.clipped {
                            extra_notes.push(format!(
                                "LEAD clipped at frame edge on {edge_label} frame (F{f:04})"
                            ));
                        }
                    }
                }
            }
            if let Some(mut fr) = mid_framing {
                fr.notes.extend(extra_notes);
                framing.push(fr);
            }
            shot_reports.push(ShotValidation {
                shot: s.shot,
                name: s.name.clone(),
                frames: s.frames,
                first_triangles: first_tris,
                last_triangles: last_tris,
                first_lens_mm: first_lens,
                last_lens_mm: last_lens,
            });
        }

        // Early CPU QA: BeatGrid shot boundary alignment warnings.
        if let Some(bg) = self.info.beat_grid {
            for s in shots {
                if !s.cut_in {
                    continue;
                }
                let b = bg.beat_at_frame(s.first, self.info.fps);
                let dist_beats = (b - b.round()).abs();
                let dist_frames = dist_beats * (60.0 / bg.bpm) * self.info.fps as f64;
                if dist_frames > 1.0 {
                    warnings.push(format!(
                        "beat_align: shot {} ({}) cut at F{:04} is {dist_frames:.1} frames off nearest beat (beat={b:.2}, bpm={})",
                        s.shot, s.name, s.first, bg.bpm
                    ));
                }
            }
        }

        // Early CPU QA: audio timeline sanity checks (missing files, extreme gain).
        #[cfg(feature = "audio-mix")]
        for (idx, clip) in self.audio_clips.iter().enumerate() {
            if !clip.gain_db.is_finite() || clip.gain_db > 24.0 || clip.gain_db < -96.0 {
                warnings.push(format!(
                    "audio_sanity: audio[{}] ({}) has unusual gain_db={}",
                    idx + 1,
                    clip.src,
                    clip.gain_db
                ));
            }
            if let Err(e) =
                crate::audio_mix::resolve_sandboxed_audio_path(&self.registry, &clip.src)
            {
                warnings.push(format!("audio_missing: audio[{}]: {e}", idx + 1));
            }
        }

        let suggested_depth_range =
            (depth_min.is_finite() && depth_max.is_finite() && depth_max >= depth_min).then(|| {
                let near = ((depth_min * 0.85).max(0.1) * 10.0).floor() / 10.0;
                let far = ((depth_max * 1.15).max(depth_min + 1.0) * 10.0).ceil() / 10.0;
                [near, far]
            });

        let (retained_meshes, models_loaded) = self.registry.retained_summary();
        Ok(ValidationReport {
            schema_version: crate::cli::SCHEMA_VERSION,
            ok: true,
            scene: self.path.clone(),
            fps: self.info.fps,
            width,
            height,
            total_frames: self.info.total_frames,
            duration_seconds: self.info.duration_seconds,
            wgsl_ok: cfg.wgsl_ok,
            suggested_depth_range,
            shots: shot_reports,
            framing,
            models_loaded,
            retained_meshes,
            warnings,
            elapsed_ms: cfg.elapsed_start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

fn format_luau_error(name: &str, source: &str, err: mlua::Error) -> anyhow::Error {
    let raw = err.to_string();
    let mut hint = String::new();
    if raw.contains("Expected") && source.contains("!=") {
        hint.push_str("\nhint: Luau uses `~=` instead of `!=` for inequality.");
    }
    if raw.contains("Expected") && source.contains("//") {
        hint.push_str("\nhint: Luau uses `--` for line comments (not `//`).");
    }
    if raw.contains("attempt to modify a readonly table") {
        hint.push_str(
            "\nhint: Globals are read-only in the Luau sandbox; declare variables with `local`.",
        );
    }
    if raw.contains("bad argument `self`")
        || raw.contains("expected userdata of type 'LuaScene'")
        || raw.contains("expected vector")
        || raw.contains("invalid argument")
        || raw.contains("nil")
    {
        let uses_dot_call = [
            "scene.box(",
            "scene.ball(",
            "scene.sky(",
            "scene.ground(",
            "scene.camera(",
            "scene.group(",
            "scene.model(",
            "scene.cylinder(",
            "scene.cone(",
            "scene.capsule(",
            "scene.mannequin(",
            "scene.tri(",
            "scene.quad(",
            "scene.tube(",
            "scene.arrow(",
        ]
        .iter()
        .any(|pat| source.contains(pat));
        if uses_dot_call {
            hint.push_str(
                "\nhint: Call scene methods with a colon (`scene:box(...)`, `scene:camera(...)`), not a dot.",
            );
        }
    }
    anyhow!("{name}: {raw}{hint}")
}

fn parse_shot_transition(
    shot_tbl: &Table,
    scene_name: &str,
    shot_num: usize,
    shot_frames: usize,
) -> Result<Option<TransitionSpec>> {
    let Some(tr_tbl) = shot_tbl.get::<Option<Table>>("transition")? else {
        return Ok(None);
    };
    let kind_raw: String = tr_tbl
        .get::<Option<String>>("type")?
        .unwrap_or_else(|| "crossfade".to_string());
    let kind = TransitionKind::parse(&kind_raw)
        .with_context(|| format!("{scene_name}: shot #{shot_num} transition"))?;
    let frames_raw: i64 = tr_tbl.get::<Option<i64>>("frames")?.unwrap_or(12);
    if frames_raw < 1 || frames_raw as usize > shot_frames {
        bail!(
            "{scene_name}: shot #{shot_num} transition `frames` must be in 1..={shot_frames} (got {frames_raw})"
        );
    }
    let shader: Option<String> = tr_tbl.get("shader")?;
    if kind == TransitionKind::Wgsl && shader.as_deref().is_none_or(|s| s.trim().is_empty()) {
        bail!(
            "{scene_name}: shot #{shot_num} transition type \"wgsl\" requires a relative `shader = \"path.wgsl\"` field"
        );
    }
    Ok(Some(TransitionSpec {
        kind,
        frames: frames_raw as usize,
        shader,
    }))
}

fn parse_beat_grid(root: &Table, fps: u32, scene_name: &str) -> Result<Option<BeatGrid>> {
    let Some(bpm) = root.get::<Option<f64>>("bpm")? else {
        return Ok(None);
    };
    if !bpm.is_finite() || !(1.0..=600.0).contains(&bpm) {
        bail!("{scene_name}: `bpm` must be finite and in 1..=600 (got {bpm})");
    }
    let beat_offset_sec = if let Some(f) = root.get::<Option<f64>>("beat_offset_frame")? {
        f / fps.max(1) as f64
    } else {
        root.get::<Option<f64>>("beat_offset")?.unwrap_or(0.0)
    };
    if !beat_offset_sec.is_finite() {
        bail!("{scene_name}: `beat_offset` must be finite");
    }
    let bpb_raw = root.get::<Option<i64>>("beats_per_bar")?.unwrap_or(4);
    if !(1..=32).contains(&bpb_raw) {
        bail!("{scene_name}: `beats_per_bar` must be in 1..=32 (got {bpb_raw})");
    }
    Ok(Some(BeatGrid {
        bpm,
        beat_offset_sec,
        beats_per_bar: bpb_raw as u32,
    }))
}

#[cfg(feature = "audio-mix")]
fn parse_audio_master(root: &Table, scene_name: &str) -> Result<Option<MasterConfig>> {
    let Some(mt) = root.get::<Option<Table>>("master")? else {
        return Ok(None);
    };
    let target_lufs = mt.get::<Option<f32>>("lufs")?;
    if let Some(v) = target_lufs
        && (!v.is_finite() || !(-60.0..=0.0).contains(&v))
    {
        bail!("{scene_name}: `master.lufs` must be in -60..=0 (got {v})");
    }
    let max_true_peak_db = mt.get::<Option<f32>>("true_peak_db")?.or(Some(-1.0));
    if let Some(v) = max_true_peak_db
        && (!v.is_finite() || !(-24.0..=0.0).contains(&v))
    {
        bail!("{scene_name}: `master.true_peak_db` must be in -24..=0 (got {v})");
    }
    Ok(Some(MasterConfig {
        target_lufs,
        max_true_peak_db,
    }))
}

#[cfg(feature = "audio-mix")]
fn parse_audio_clips(
    root: &Table,
    fps: u32,
    beat_grid: Option<BeatGrid>,
    scene_name: &str,
) -> Result<Vec<AudioClipSpec>> {
    let Some(tbl) = root.get::<Option<Table>>("audio")? else {
        return Ok(Vec::new());
    };
    let mut clips = Vec::new();
    for (idx, item) in tbl.sequence_values::<Table>().enumerate() {
        let t = item?;
        let src: String = t.get("src").with_context(|| {
            format!("{scene_name}: audio[{}] must contain string `src`", idx + 1)
        })?;
        let at_beat = t.get::<Option<f64>>("at_beat")?;
        let at_frame = t.get::<Option<f64>>("at_frame")?;
        let at_raw = t.get::<Option<f64>>("at")?;
        let at_sec = if let Some(b) = at_beat {
            if at_frame.is_some() || at_raw.is_some() {
                bail!(
                    "{scene_name}: audio[{}] cannot combine `at_beat` with `at` or `at_frame`",
                    idx + 1
                );
            }
            let Some(bg) = beat_grid else {
                bail!(
                    "{scene_name}: audio[{}] uses `at_beat`, but scene does not define `bpm`",
                    idx + 1
                );
            };
            (bg.beat_offset_sec + b * 60.0 / bg.bpm).max(0.0)
        } else if let Some(f) = at_frame {
            f.max(0.0) / fps.max(1) as f64
        } else {
            at_raw.unwrap_or(0.0).max(0.0)
        };
        let trim_start_sec = t.get::<Option<f64>>("trim_start")?.unwrap_or(0.0).max(0.0);
        let duration_sec = t.get::<Option<f64>>("duration")?.filter(|d| *d > 0.0);
        let loop_clip = t.get::<Option<bool>>("loop")?.unwrap_or(false);
        let gain_db = t.get::<Option<f32>>("gain_db")?.unwrap_or(0.0);
        let pan = t.get::<Option<f32>>("pan")?.unwrap_or(0.0).clamp(-1.0, 1.0);
        let fade_in_sec = t.get::<Option<f32>>("fade_in")?.unwrap_or(0.0).max(0.0);
        let fade_out_sec = t.get::<Option<f32>>("fade_out")?.unwrap_or(0.0).max(0.0);
        let role = match t.get::<Option<String>>("role")? {
            Some(r) => AudioRole::parse(&r)
                .with_context(|| format!("{scene_name}: audio[{}] role", idx + 1))?,
            None => AudioRole::Sfx,
        };
        let duck = match t.get::<Option<Table>>("duck")? {
            Some(dt) => {
                let mut d = DuckConfig::default();
                if let Some(v) = dt.get::<Option<f32>>("depth_db")? {
                    d.depth_db = v;
                }
                if let Some(v) = dt.get::<Option<f32>>("attack_ms")? {
                    d.attack_ms = v.max(0.0);
                }
                if let Some(v) = dt.get::<Option<f32>>("hold_ms")? {
                    d.hold_ms = v.max(0.0);
                }
                if let Some(v) = dt.get::<Option<f32>>("release_ms")? {
                    d.release_ms = v.max(0.0);
                }
                if let Some(v) = dt.get::<Option<f32>>("merge_gap_ms")? {
                    d.merge_gap_ms = v.max(0.0);
                }
                if let Some(c) = dt.get::<Option<String>>("curve")? {
                    d.curve = DuckCurve::parse(&c)
                        .with_context(|| format!("{scene_name}: audio[{}] duck.curve", idx + 1))?;
                }
                Some(d)
            }
            None => None,
        };
        clips.push(AudioClipSpec {
            src,
            at_sec,
            trim_start_sec,
            duration_sec,
            loop_clip,
            gain_db,
            pan,
            fade_in_sec,
            fade_out_sec,
            role,
            duck,
        });
    }
    Ok(clips)
}

/// Standalone sandboxed Luau overlay runner for `postprod --overlay script.luau`.
#[cfg(feature = "overlay-2d")]
pub struct OverlayScriptRuntime {
    lua: Lua,
    guard: Arc<GuardState>,
    registry: Arc<AssetRegistry>,
    assets: RefCell<OverlayAssets>,
    overlay_key: RegistryKey,
    beat_key: RegistryKey,
    source: String,
    path: String,
}

#[cfg(feature = "overlay-2d")]
impl OverlayScriptRuntime {
    pub fn load_file(path: &Path) -> Result<Self> {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read overlay script {}", path.display()))?;
        let root = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        };
        let registry = Arc::new(AssetRegistry::new(root, None));
        let lua = Lua::new();
        register_globals(&lua)?;
        register_overlay_helpers(&lua)?;
        register_include(&lua, Arc::clone(&registry))?;
        lua.sandbox(true).context("failed to enable Luau sandbox")?;
        lua.set_memory_limit(LUAU_MEMORY_LIMIT_BYTES)?;
        let guard = Arc::new(GuardState::new());
        {
            let g = Arc::clone(&guard);
            lua.set_interrupt(move |_| g.check());
        }
        guard.arm();

        let name = path.display().to_string();
        let val: Value = lua
            .load(&source)
            .set_name(&name)
            .eval()
            .map_err(|e| format_luau_error(&name, &source, e))?;
        let overlay_fn: Function = match val {
            Value::Function(f) => f,
            Value::Table(t) => t.get("overlay").with_context(|| {
                format!("{name}: overlay script table must contain function `overlay`")
            })?,
            _ => bail!(
                "{name}: overlay script must return `function(ui, beat)` or `{{ overlay = function(ui, beat) }}`"
            ),
        };
        let overlay_key = lua.create_registry_value(overlay_fn)?;
        let beat_key = lua.create_registry_value(lua.create_table()?)?;
        Ok(Self {
            lua,
            guard,
            registry,
            assets: RefCell::new(OverlayAssets::default()),
            overlay_key,
            beat_key,
            source,
            path: name,
        })
    }

    pub fn render_frame(
        &self,
        frame: usize,
        frame_count: usize,
        fps: f64,
        width: u32,
        height: u32,
    ) -> Result<Option<tiny_skia::Pixmap>> {
        let u = if frame_count <= 1 {
            0.0
        } else {
            frame as f64 / (frame_count - 1) as f64
        };
        let beat: Table = self.lua.registry_value(&self.beat_key)?;
        beat.set("frame", frame)?;
        beat.set("shot", 1usize)?;
        beat.set("local_frame", frame)?;
        beat.set("length", frame_count)?;
        beat.set("fps", fps)?;
        beat.set("time", frame as f64 / fps.max(1e-6))?;
        beat.set("shot_time", frame as f64 / fps.max(1e-6))?;
        beat.set("u", u)?;
        beat.set("clean", false)?;

        let ui = LuaUi::new(width, height, None);
        let ui_ud = self.lua.create_userdata(ui.clone())?;
        self.guard.arm();
        let f: Function = self.lua.registry_value(&self.overlay_key)?;
        f.call::<()>((Value::UserData(ui_ud), beat))
            .map_err(|e| format_luau_error(&self.path, &self.source, e))?;
        let doc = ui.take_doc();
        if doc.is_empty() {
            return Ok(None);
        }
        let mut assets = self.assets.borrow_mut();
        Ok(Some(render_overlay_doc(
            &doc,
            width,
            height,
            frame as f64 / fps.max(1e-6),
            &mut assets,
            &self.registry,
        )?))
    }
}
