//! Sandboxed Luau scene runtime, shot metadata, framing validation, and reusable frame evaluation.

mod bindings;
mod convert;
mod stdlib;
#[cfg(test)]
mod tests;

use anyhow::{Context, Result, anyhow, bail};
use mlua::{Function, Lua, RegistryKey, Table, Value, VmState};
use serde::Serialize;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::assets::{AssetRegistry, LocalAssetCache};
use crate::scene::{CameraUniforms, RenderPass, SceneData, SceneInstance, Triangle};
use crate::telemetry::{ShotFraming, analyze_frame_framing};

use bindings::LuaScene;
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
}

#[derive(Clone, Debug, Serialize)]
pub struct FilmInfo {
    pub fps: u32,
    pub total_frames: usize,
    pub duration_seconds: f64,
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
    pub ok: bool,
    pub scene: String,
    pub fps: u32,
    pub total_frames: usize,
    pub duration_seconds: f64,
    pub wgsl_ok: bool,
    pub shots: Vec<ShotValidation>,
    pub framing: Vec<ShotFraming>,
    pub models_loaded: Vec<String>,
    pub retained_meshes: usize,
    pub warnings: Vec<String>,
    pub elapsed_ms: f64,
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
    source: String,
    pub info: FilmInfo,
    pub path: String,
}

impl SceneRuntime {
    pub fn load_file(path: &Path) -> Result<Self> {
        Self::load_file_with_assets(path, None)
    }

    pub fn load_file_with_assets(path: &Path, assets_dir: Option<&Path>) -> Result<Self> {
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
        Self::load_source_with_registry(&path.display().to_string(), &source, registry)
    }

    #[cfg(test)]
    pub fn load_source(name: &str, source: &str) -> Result<Self> {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let registry = Arc::new(AssetRegistry::new(root, None));
        Self::load_source_with_registry(name, source, registry)
    }

    pub fn load_source_with_registry(
        name: &str,
        source: &str,
        registry: Arc<AssetRegistry>,
    ) -> Result<Self> {
        let lua = Lua::new();
        register_globals(&lua)?;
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

        let shots_tbl: Table = root
            .get("shots")
            .with_context(|| format!("{name}: scene table must contain array field `shots`"))?;

        let mut shots = Vec::new();
        let mut stage_keys = Vec::new();
        let mut cursor = 0usize;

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
            shots.push(ShotInfo {
                shot: shot_num,
                name: shot_name,
                first: cursor,
                frames,
                end_exclusive: cursor + frames,
                start_seconds: cursor as f64 / fps as f64,
                duration_seconds: frames as f64 / fps as f64,
                cut_in: idx > 0,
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
            source: source.to_string(),
            info,
            path: name.to_string(),
        })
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

    pub fn validate(
        &mut self,
        wgsl_ok: bool,
        all_frames: bool,
        elapsed_start: Instant,
    ) -> Result<ValidationReport> {
        let mut shot_reports = Vec::with_capacity(self.info.shots.len());
        let mut framing = Vec::with_capacity(self.info.shots.len());
        let mut warnings = Vec::new();
        let shots = self.info.shots.clone();

        for s in &shots {
            let mid_frame = s.first + s.frames / 2;
            let last_frame = s.end_exclusive - 1;
            let check_frames: Vec<usize> = if all_frames {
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

            for &f in &check_frames {
                self.evaluate_frame(f, RenderPass::Guide)?;
                let sd = self.scene_data.borrow();
                let u = sd
                    .build_uniforms(1920, 1080, RenderPass::Guide)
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
                if f == mid_frame {
                    framing.push(analyze_frame_framing(
                        s.shot,
                        &s.name,
                        f,
                        &u,
                        &sd.triangles,
                        &sd.instances,
                        &self.registry,
                    ));
                }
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

        let (retained_meshes, models_loaded) = self.registry.retained_summary();
        Ok(ValidationReport {
            ok: true,
            scene: self.path.clone(),
            fps: self.info.fps,
            total_frames: self.info.total_frames,
            duration_seconds: self.info.duration_seconds,
            wgsl_ok,
            shots: shot_reports,
            framing,
            models_loaded,
            retained_meshes,
            warnings,
            elapsed_ms: elapsed_start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

fn format_luau_error(name: &str, source: &str, err: mlua::Error) -> anyhow::Error {
    let raw = err.to_string();
    let mut hint = String::new();
    if raw.contains("Expected") && source.contains("!=") {
        hint.push_str("\nhint: Luau uses `~=` instead of `!=` for inequality.");
    }
    if raw.contains("attempt to modify a readonly table") {
        hint.push_str(
            "\nhint: Globals are read-only in the Luau sandbox; declare variables with `local`.",
        );
    }
    anyhow!("{name}: {raw}{hint}")
}
