use anyhow::{Context, Result, anyhow, bail};
use glam::{Mat3, Vec3};
use mlua::{
    Function, Lua, MetaMethod, RegistryKey, Table, UserData, UserDataMethods, Value, VmState,
};
use serde::Serialize;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::scene::{
    CameraUniforms, Frame, RenderPass, SceneData, Triangle, group, ink, noise_u32, pack_rgb, rx,
    ry, rz,
};

const LUAU_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const FRAME_TIME_BUDGET: Duration = Duration::from_millis(500);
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
    pub warnings: Vec<String>,
    pub elapsed_ms: f64,
}

pub struct PreparedFrame {
    pub frame_idx: usize,
    pub shot_num: usize,
    pub lens_mm: f32,
    pub uniforms: CameraUniforms,
    pub triangles: Vec<Triangle>,
}

#[derive(Clone, Copy, Debug)]
struct LuaBasis(Mat3);

impl UserData for LuaBasis {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Mul, |lua, this, rhs: Value| match rhs {
            Value::Vector(v) => Ok(Value::Vector(vec3_to_lua(
                this.0 * Vec3::new(v.x(), v.y(), v.z()),
            ))),
            Value::UserData(ud) if ud.is::<LuaBasis>() => {
                let other = ud.borrow::<LuaBasis>()?.0;
                Ok(Value::UserData(lua.create_userdata(LuaBasis(this.0 * other))?))
            }
            _ => Err(mlua::Error::runtime("Basis * expects Basis or Vector")),
        });
    }
}

#[derive(Clone, Copy, Debug)]
struct LuaFrame(Frame);

impl LuaFrame {
    fn from_value(v: &Value) -> mlua::Result<Self> {
        match v {
            Value::UserData(ud) => Ok(*ud.borrow::<LuaFrame>()?),
            _ => Err(mlua::Error::runtime("expected Frame")),
        }
    }
}

impl UserData for LuaFrame {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("at", |_, this, (offset, rot): (Value, Option<Value>)| {
            let off = value_to_vec3(&offset)?;
            let r = match rot {
                Some(ref rv) if !matches!(rv, Value::Nil) => value_to_basis(rv)?,
                _ => Mat3::IDENTITY,
            };
            Ok(LuaFrame(this.0.at(off, r)))
        });
        methods.add_method("pt", |_, this, p: Value| {
            let v = value_to_vec3(&p)?;
            Ok(vec3_to_lua(this.0.transform_point(v)))
        });
        methods.add_meta_method(MetaMethod::Call, |_, this, p: Value| {
            let v = value_to_vec3(&p)?;
            Ok(vec3_to_lua(this.0.transform_point(v)))
        });
    }
}

fn value_to_vec3(v: &Value) -> mlua::Result<Vec3> {
    match v {
        Value::Vector(vec) => Ok(Vec3::new(vec.x(), vec.y(), vec.z())),
        Value::Table(t) => {
            let x: f32 = t.get(1)?;
            let y: f32 = t.get(2)?;
            let z: f32 = t.get(3)?;
            Ok(Vec3::new(x, y, z))
        }
        _ => Err(mlua::Error::runtime(
            "expected vector (use vec(x, y, z), vector.create(x, y, z), or {x, y, z})",
        )),
    }
}

fn value_to_size_vec3(v: &Value) -> mlua::Result<Vec3> {
    match v {
        Value::Number(n) => Ok(Vec3::splat(*n as f32)),
        Value::Integer(i) => Ok(Vec3::splat(*i as f32)),
        _ => value_to_vec3(v),
    }
}

fn value_to_basis(v: &Value) -> mlua::Result<Mat3> {
    match v {
        Value::UserData(ud) => Ok(ud.borrow::<LuaBasis>()?.0),
        _ => Err(mlua::Error::runtime("expected Basis (rx/ry/rz)")),
    }
}

fn value_to_u32(v: &Value) -> mlua::Result<u32> {
    match v {
        Value::Integer(i) => Ok(*i as u32),
        Value::Number(n) => Ok(*n as u32),
        _ => Err(mlua::Error::runtime("expected color integer (e.g. 0xff511b)")),
    }
}

fn value_to_f32(v: &Value) -> mlua::Result<f32> {
    match v {
        Value::Number(n) => Ok(*n as f32),
        Value::Integer(i) => Ok(*i as f32),
        _ => Err(mlua::Error::runtime("expected number")),
    }
}

fn value_to_i32(v: &Value) -> mlua::Result<i32> {
    match v {
        Value::Integer(i) => Ok(*i as i32),
        Value::Number(n) => Ok(*n as i32),
        _ => Err(mlua::Error::runtime("expected integer")),
    }
}

fn vec3_to_lua(v: Vec3) -> mlua::Vector {
    mlua::Vector::new(v.x, v.y, v.z)
}

fn to_mlua_err(e: anyhow::Error) -> mlua::Error {
    mlua::Error::runtime(e.to_string())
}

struct LuaScene {
    data: Rc<RefCell<SceneData>>,
}

impl UserData for LuaScene {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "camera",
            |_, this, (pos, look, lens_mm, roll): (Value, Value, Option<f32>, Option<f32>)| {
                let p = value_to_vec3(&pos)?;
                let l = value_to_vec3(&look)?;
                this.data
                    .borrow_mut()
                    .set_camera(p, l, lens_mm.unwrap_or(35.0), roll.unwrap_or(0.0));
                Ok(())
            },
        );

        methods.add_method(
            "sky",
            |_, this, (low, high, sun, far_fog): (u32, u32, Option<Value>, Option<f32>)| {
                let sun_v = match sun {
                    Some(ref s) if !matches!(s, Value::Nil) => Some(value_to_vec3(s)?),
                    _ => None,
                };
                this.data.borrow_mut().set_sky(low, high, sun_v, far_fog);
                Ok(())
            },
        );

        methods.add_method("group", |_, this, g: u32| {
            this.data.borrow_mut().group = g;
            Ok(())
        });

        methods.add_method("shadows", |_, this, enabled: bool| {
            this.data.borrow_mut().shadows = enabled;
            Ok(())
        });

        methods.add_method("tri", |_, this, (a, b, c, color): (Value, Value, Value, u32)| {
            this.data
                .borrow_mut()
                .tri(value_to_vec3(&a)?, value_to_vec3(&b)?, value_to_vec3(&c)?, color)
                .map_err(to_mlua_err)
        });

        methods.add_method(
            "quad",
            |_, this, (a, b, c, d, color): (Value, Value, Value, Value, u32)| {
                this.data
                    .borrow_mut()
                    .quad(
                        value_to_vec3(&a)?,
                        value_to_vec3(&b)?,
                        value_to_vec3(&c)?,
                        value_to_vec3(&d)?,
                        color,
                    )
                    .map_err(to_mlua_err)
            },
        );

        // Dual calling styles:
        // 1) scene:box(pos, size, color, rot?)
        // 2) scene:box(frame, local_pos, size, color, rot?, top_scale?, shear?)
        methods.add_method("box", |_, this, args: mlua::Variadic<Value>| {
            if args.is_empty() {
                return Err(mlua::Error::runtime("scene:box requires at least 3 arguments"));
            }
            if matches!(&args[0], Value::UserData(ud) if ud.is::<LuaFrame>()) {
                if args.len() < 4 {
                    return Err(mlua::Error::runtime(
                        "scene:box(frame, pos, size, color, rot?, top_scale?, shear?) requires at least 4 args",
                    ));
                }
                let frame = LuaFrame::from_value(&args[0])?.0;
                let pos = value_to_vec3(&args[1])?;
                let size = value_to_size_vec3(&args[2])?;
                let color = value_to_u32(&args[3])?;
                let rot = match args.get(4) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                    _ => Mat3::IDENTITY,
                };
                let top_scale = match args.get(5) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_size_vec3(v)?,
                    _ => Vec3::ONE,
                };
                let shear = match args.get(6) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_f32(v)?,
                    _ => 0.0,
                };
                this.data
                    .borrow_mut()
                    .box_prim(frame, pos, size, color, rot, top_scale, shear)
                    .map_err(to_mlua_err)
            } else {
                if args.len() < 3 {
                    return Err(mlua::Error::runtime(
                        "scene:box(pos, size, color, rot?) requires at least 3 args",
                    ));
                }
                let pos = value_to_vec3(&args[0])?;
                let size = value_to_size_vec3(&args[1])?;
                let color = value_to_u32(&args[2])?;
                let rot = match args.get(3) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                    _ => Mat3::IDENTITY,
                };
                this.data
                    .borrow_mut()
                    .box_prim(Frame::default(), pos, size, color, rot, Vec3::ONE, 0.0)
                    .map_err(to_mlua_err)
            }
        });

        // Dual calling styles:
        // 1) scene:ball(pos, radius_or_size, color, segs?)
        // 2) scene:ball(frame, local_pos, radius_or_size, color, rot?, segs?)
        methods.add_method("ball", |_, this, args: mlua::Variadic<Value>| {
            if args.is_empty() {
                return Err(mlua::Error::runtime("scene:ball requires at least 3 arguments"));
            }
            if matches!(&args[0], Value::UserData(ud) if ud.is::<LuaFrame>()) {
                if args.len() < 4 {
                    return Err(mlua::Error::runtime(
                        "scene:ball(frame, pos, radius_or_size, color, rot?, segs?) requires at least 4 args",
                    ));
                }
                let frame = LuaFrame::from_value(&args[0])?.0;
                let pos = value_to_vec3(&args[1])?;
                let size = value_to_size_vec3(&args[2])?;
                let color = value_to_u32(&args[3])?;
                let rot = match args.get(4) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                    _ => Mat3::IDENTITY,
                };
                let segs = match args.get(5) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_i32(v)?,
                    _ => 12,
                };
                this.data
                    .borrow_mut()
                    .ball(frame, pos, size, color, rot, segs)
                    .map_err(to_mlua_err)
            } else {
                if args.len() < 3 {
                    return Err(mlua::Error::runtime(
                        "scene:ball(pos, radius_or_size, color, segs?) requires at least 3 args",
                    ));
                }
                let pos = value_to_vec3(&args[0])?;
                let size = value_to_size_vec3(&args[1])?;
                let color = value_to_u32(&args[2])?;
                let segs = match args.get(3) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_i32(v)?,
                    _ => 12,
                };
                this.data
                    .borrow_mut()
                    .ball(Frame::default(), pos, size, color, Mat3::IDENTITY, segs)
                    .map_err(to_mlua_err)
            }
        });

        methods.add_method(
            "tube",
            |_,
             this,
             (a, b, r1, r2, color, segs, flat): (
                Value,
                Value,
                f32,
                f32,
                u32,
                Option<i32>,
                Option<f32>,
            )| {
                this.data
                    .borrow_mut()
                    .tube(
                        value_to_vec3(&a)?,
                        value_to_vec3(&b)?,
                        r1,
                        r2,
                        color,
                        segs.unwrap_or(8),
                        flat.unwrap_or(1.0),
                    )
                    .map_err(to_mlua_err)
            },
        );

        methods.add_method(
            "beam",
            |_,
             this,
             (frame_v, a, b, r1, r2, color, segs, flat): (
                Value,
                Value,
                Value,
                f32,
                f32,
                u32,
                Option<i32>,
                Option<f32>,
            )| {
                let frame = LuaFrame::from_value(&frame_v)?.0;
                this.data
                    .borrow_mut()
                    .beam(
                        frame,
                        value_to_vec3(&a)?,
                        value_to_vec3(&b)?,
                        r1,
                        r2,
                        color,
                        segs.unwrap_or(8),
                        flat.unwrap_or(1.0),
                    )
                    .map_err(to_mlua_err)
            },
        );

        // Dual calling styles matching box/ball:
        // 1) scene:cylinder(pos, radius, height, color, rot?, segs?)
        // 2) scene:cylinder(frame, local_pos, radius, height, color, rot?, segs?)
        methods.add_method("cylinder", |_, this, args: mlua::Variadic<Value>| {
            if args.is_empty() {
                return Err(mlua::Error::runtime(
                    "scene:cylinder requires at least 4 arguments",
                ));
            }
            if matches!(&args[0], Value::UserData(ud) if ud.is::<LuaFrame>()) {
                if args.len() < 5 {
                    return Err(mlua::Error::runtime(
                        "scene:cylinder(frame, pos, radius, height, color, rot?, segs?) requires at least 5 args",
                    ));
                }
                let frame = LuaFrame::from_value(&args[0])?.0;
                let pos = value_to_vec3(&args[1])?;
                let radius = value_to_f32(&args[2])?;
                let height = value_to_f32(&args[3])?;
                let color = value_to_u32(&args[4])?;
                let rot = match args.get(5) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                    _ => Mat3::IDENTITY,
                };
                let segs = match args.get(6) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_i32(v)?,
                    _ => 12,
                };
                this.data
                    .borrow_mut()
                    .cylinder(frame, pos, radius, height, color, rot, segs)
                    .map_err(to_mlua_err)
            } else {
                if args.len() < 4 {
                    return Err(mlua::Error::runtime(
                        "scene:cylinder(pos, radius, height, color, rot?, segs?) requires at least 4 args",
                    ));
                }
                let pos = value_to_vec3(&args[0])?;
                let radius = value_to_f32(&args[1])?;
                let height = value_to_f32(&args[2])?;
                let color = value_to_u32(&args[3])?;
                let rot = match args.get(4) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                    _ => Mat3::IDENTITY,
                };
                let segs = match args.get(5) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_i32(v)?,
                    _ => 12,
                };
                this.data
                    .borrow_mut()
                    .cylinder(Frame::default(), pos, radius, height, color, rot, segs)
                    .map_err(to_mlua_err)
            }
        });

        // Dual calling styles matching box/ball:
        // 1) scene:cone(pos, radius, height, color, rot?, segs?)
        // 2) scene:cone(frame, local_pos, radius, height, color, rot?, segs?)
        methods.add_method("cone", |_, this, args: mlua::Variadic<Value>| {
            if args.is_empty() {
                return Err(mlua::Error::runtime(
                    "scene:cone requires at least 4 arguments",
                ));
            }
            if matches!(&args[0], Value::UserData(ud) if ud.is::<LuaFrame>()) {
                if args.len() < 5 {
                    return Err(mlua::Error::runtime(
                        "scene:cone(frame, pos, radius, height, color, rot?, segs?) requires at least 5 args",
                    ));
                }
                let frame = LuaFrame::from_value(&args[0])?.0;
                let pos = value_to_vec3(&args[1])?;
                let radius = value_to_f32(&args[2])?;
                let height = value_to_f32(&args[3])?;
                let color = value_to_u32(&args[4])?;
                let rot = match args.get(5) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                    _ => Mat3::IDENTITY,
                };
                let segs = match args.get(6) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_i32(v)?,
                    _ => 12,
                };
                this.data
                    .borrow_mut()
                    .cone(frame, pos, radius, height, color, rot, segs)
                    .map_err(to_mlua_err)
            } else {
                if args.len() < 4 {
                    return Err(mlua::Error::runtime(
                        "scene:cone(pos, radius, height, color, rot?, segs?) requires at least 4 args",
                    ));
                }
                let pos = value_to_vec3(&args[0])?;
                let radius = value_to_f32(&args[1])?;
                let height = value_to_f32(&args[2])?;
                let color = value_to_u32(&args[3])?;
                let rot = match args.get(4) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                    _ => Mat3::IDENTITY,
                };
                let segs = match args.get(5) {
                    Some(v) if !matches!(v, Value::Nil) => value_to_i32(v)?,
                    _ => 12,
                };
                this.data
                    .borrow_mut()
                    .cone(Frame::default(), pos, radius, height, color, rot, segs)
                    .map_err(to_mlua_err)
            }
        });

        methods.add_method(
            "arrow",
            |_, this, (from, to, color, radius, segs): (Value, Value, Option<u32>, Option<f32>, Option<i32>)| {
                this.data
                    .borrow_mut()
                    .arrow(
                        value_to_vec3(&from)?,
                        value_to_vec3(&to)?,
                        color.unwrap_or_else(|| ink(0xe63946)),
                        radius,
                        segs.unwrap_or(8),
                    )
                    .map_err(to_mlua_err)
            },
        );

        methods.add_method(
            "ground",
            |_, this, (half_size, color, y): (Option<f32>, Option<u32>, Option<f32>)| {
                this.data
                    .borrow_mut()
                    .ground(
                        half_size.unwrap_or(120.0),
                        color.unwrap_or(0x889098),
                        y.unwrap_or(0.0),
                    )
                    .map_err(to_mlua_err)
            },
        );
    }
}

struct GuardState {
    deadline: Mutex<Instant>,
    counter: AtomicU64,
}

impl GuardState {
    fn new() -> Self {
        Self {
            deadline: Mutex::new(Instant::now() + FRAME_TIME_BUDGET),
            counter: AtomicU64::new(0),
        }
    }

    fn arm(&self) {
        self.counter.store(0, Ordering::Relaxed);
        if let Ok(mut d) = self.deadline.lock() {
            *d = Instant::now() + FRAME_TIME_BUDGET;
        }
    }

    fn check(&self) -> mlua::Result<VmState> {
        let count = self.counter.fetch_add(1, Ordering::Relaxed);
        if count > FRAME_INTERRUPT_BUDGET {
            return Err(mlua::Error::runtime(
                "Luau execution exceeded step budget (possible infinite loop)",
            ));
        }
        if count & 0x3ff == 0
            && let Ok(d) = self.deadline.lock()
            && Instant::now() > *d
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
    scene_key: RegistryKey,
    stage_keys: Vec<RegistryKey>,
    pub info: FilmInfo,
    pub path: String,
}

impl SceneRuntime {
    pub fn load_file(path: &Path) -> Result<Self> {
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read scene file {}", path.display()))?;
        Self::load_source(&path.display().to_string(), &source)
    }

    pub fn load_source(name: &str, source: &str) -> Result<Self> {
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
            if frames_raw < 1 || frames_raw > 1_000_000 {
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

        Ok(Self {
            lua,
            guard,
            scene_data,
            scene_key,
            stage_keys,
            info,
            path: name.to_string(),
        })
    }

    pub fn shot_for_frame(&self, frame: usize) -> Result<(&ShotInfo, usize)> {
        if frame >= self.info.total_frames {
            bail!(
                "frame {frame} outside film range 0..{}",
                self.info.total_frames
            );
        }
        for s in &self.info.shots {
            if frame < s.end_exclusive {
                return Ok((s, frame - s.first));
            }
        }
        unreachable!("frame range checked above")
    }

    pub fn evaluate_frame(&mut self, frame: usize, pass: RenderPass) -> Result<(ShotInfo, f32)> {
        let (shot_info, local_frame) = self.shot_for_frame(frame)?;
        let shot_clone = shot_info.clone();
        let shot_idx = shot_clone.shot - 1;
        let fps = self.info.fps;
        let length = shot_clone.frames;
        let u = if length <= 1 {
            0.0
        } else {
            local_frame as f64 / (length - 1) as f64
        };

        self.scene_data.borrow_mut().reset(pass.is_clean());
        self.guard.arm();

        let beat = self.lua.create_table()?;
        beat.set("frame", frame)?;
        beat.set("shot", shot_clone.shot)?;
        beat.set("local_frame", local_frame)?;
        beat.set("length", length)?;
        beat.set("fps", fps)?;
        beat.set("time", frame as f64 / fps as f64)?;
        beat.set("shot_time", local_frame as f64 / fps as f64)?;
        beat.set("u", u)?;
        beat.set("clean", pass.is_clean())?;

        let stage_fn: Function = self.lua.registry_value(&self.stage_keys[shot_idx])?;
        let scene_val: Value = self.lua.registry_value(&self.scene_key)?;
        stage_fn
            .call::<()>((scene_val, beat))
            .map_err(|e| anyhow!("{}: frame {frame} (shot {}): {e}", self.path, shot_clone.shot))?;

        let lens = self.scene_data.borrow().lens_mm;
        Ok((shot_clone, lens))
    }

    pub fn scene_data(&self) -> std::cell::Ref<'_, SceneData> {
        self.scene_data.borrow()
    }

    pub fn evaluate_frame_into(
        &mut self,
        frame: usize,
        pass: RenderPass,
        width: u32,
        height: u32,
        guides: bool,
        reused_tris: Vec<Triangle>,
    ) -> Result<PreparedFrame> {
        self.scene_data.borrow_mut().triangles = reused_tris;
        let (shot_info, lens_mm) = self.evaluate_frame(frame, pass)?;
        let mut sd = self.scene_data.borrow_mut();
        let uniforms = sd.build_uniforms_with_flags(width, height, pass, guides)?;
        let triangles = std::mem::take(&mut sd.triangles);
        Ok(PreparedFrame {
            frame_idx: frame,
            shot_num: shot_info.shot,
            lens_mm,
            uniforms,
            triangles,
        })
    }

    pub fn validate(&mut self, wgsl_ok: bool, elapsed_start: Instant) -> Result<ValidationReport> {
        let mut shot_reports = Vec::with_capacity(self.info.shots.len());
        let mut warnings = Vec::new();
        let shots = self.info.shots.clone();

        for s in &shots {
            self.evaluate_frame(s.first, RenderPass::Guide)?;
            let (first_tris, first_lens, first_cam_set) = {
                let sd = self.scene_data.borrow();
                sd.build_uniforms(1920, 1080, RenderPass::Guide)
                    .with_context(|| format!("{}: shot {} ({}) first frame {}", self.path, s.shot, s.name, s.first))?;
                (sd.triangles.len(), sd.lens_mm, sd.camera_set)
            };
            if !first_cam_set {
                warnings.push(format!(
                    "shot {} ({}) did not call scene:camera(...) on frame {}",
                    s.shot, s.name, s.first
                ));
            }
            if first_tris == 0 {
                warnings.push(format!(
                    "shot {} ({}) emitted 0 triangles on frame {}",
                    s.shot, s.name, s.first
                ));
            }

            let last_frame = s.end_exclusive - 1;
            self.evaluate_frame(last_frame, RenderPass::Guide)?;
            let (last_tris, last_lens) = {
                let sd = self.scene_data.borrow();
                sd.build_uniforms(1920, 1080, RenderPass::Guide)
                    .with_context(|| format!("{}: shot {} ({}) last frame {}", self.path, s.shot, s.name, last_frame))?;
                (sd.triangles.len(), sd.lens_mm)
            };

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

        Ok(ValidationReport {
            ok: true,
            scene: self.path.clone(),
            fps: self.info.fps,
            total_frames: self.info.total_frames,
            duration_seconds: self.info.duration_seconds,
            wgsl_ok,
            shots: shot_reports,
            warnings,
            elapsed_ms: elapsed_start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

fn register_globals(lua: &Lua) -> Result<()> {
    let g = lua.globals();

    // Semantic group constants.
    g.set("GROUND", group::GROUND)?;
    g.set("SET", group::SET)?;
    g.set("PROP", group::PROP)?;
    g.set("LEAD", group::LEAD)?;
    g.set("SECOND", group::SECOND)?;
    g.set("CROWD", group::CROWD)?;
    g.set("FX", group::FX)?;
    g.set("BACKDROP", group::BACKDROP)?;

    // Basis and Frame constructors.
    g.set("vec", lua.create_function(|_, (x, y, z): (f32, f32, f32)| Ok(mlua::Vector::new(x, y, z)))?)?;
    g.set("rx", lua.create_function(|_, a: f32| Ok(LuaBasis(rx(a))))?)?;
    g.set("ry", lua.create_function(|_, a: f32| Ok(LuaBasis(ry(a))))?)?;
    g.set("rz", lua.create_function(|_, a: f32| Ok(LuaBasis(rz(a))))?)?;

    g.set(
        "frame",
        lua.create_function(|_, (origin, rot): (Option<Value>, Option<Value>)| {
            let o = match origin {
                Some(ref v) if !matches!(v, Value::Nil) => value_to_vec3(v)?,
                _ => Vec3::ZERO,
            };
            let b = match rot {
                Some(ref v) if !matches!(v, Value::Nil) => value_to_basis(v)?,
                _ => Mat3::IDENTITY,
            };
            Ok(LuaFrame(Frame::new(o, b)))
        })?,
    )?;

    g.set("clamp", lua.create_function(|_, (x, lo, hi): (f32, f32, f32)| Ok(x.clamp(lo, hi)))?)?;
    g.set("sat", lua.create_function(|_, x: f32| Ok(x.clamp(0.0, 1.0)))?)?;
    g.set(
        "mix",
        lua.create_function(|_, (a, b, t): (Value, Value, f32)| match (&a, &b) {
            (Value::Vector(va), Value::Vector(vb)) => {
                let va = Vec3::new(va.x(), va.y(), va.z());
                let vb = Vec3::new(vb.x(), vb.y(), vb.z());
                Ok(Value::Vector(vec3_to_lua(va.lerp(vb, t))))
            }
            _ => {
                let fa = value_to_f32(&a)?;
                let fb = value_to_f32(&b)?;
                Ok(Value::Number((fa + (fb - fa) * t) as f64))
            }
        })?,
    )?;
    g.set(
        "smoothstep",
        lua.create_function(|_, (a, b, x): (f32, f32, f32)| {
            let denom = (b - a).max(1e-6);
            let t = ((x - a) / denom).clamp(0.0, 1.0);
            Ok(t * t * (3.0 - 2.0 * t))
        })?,
    )?;
    g.set(
        "ease_in_out",
        lua.create_function(|_, t: f32| {
            let t = t.clamp(0.0, 1.0);
            Ok(if t < 0.5 {
                2.0 * t * t
            } else {
                1.0 - (-2.0 * t + 2.0).powi(2) * 0.5
            })
        })?,
    )?;
    g.set("noise", lua.create_function(|_, seed: u32| Ok(noise_u32(seed)))?)?;
    g.set("ink", lua.create_function(|_, color: u32| Ok(ink(color)))?)?;
    g.set("rgb", lua.create_function(|_, (r, g, b): (u32, u32, u32)| Ok(pack_rgb(r, g, b)))?)?;

    // Trajectory & camera helpers.
    g.set(
        "catmull_rom",
        lua.create_function(|_, (p0, p1, p2, p3, t): (Value, Value, Value, Value, f32)| {
            let t2 = t * t;
            let t3 = t2 * t;
            let eval_f = |a: f32, b: f32, c: f32, d: f32| {
                0.5 * ((2.0 * b)
                    + (-a + c) * t
                    + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                    + (-a + 3.0 * b - 3.0 * c + d) * t3)
            };
            if matches!((&p0, &p1, &p2, &p3), (Value::Vector(_), _, _, _)) {
                let v0 = value_to_vec3(&p0)?;
                let v1 = value_to_vec3(&p1)?;
                let v2 = value_to_vec3(&p2)?;
                let v3 = value_to_vec3(&p3)?;
                Ok(Value::Vector(vec3_to_lua(Vec3::new(
                    eval_f(v0.x, v1.x, v2.x, v3.x),
                    eval_f(v0.y, v1.y, v2.y, v3.y),
                    eval_f(v0.z, v1.z, v2.z, v3.z),
                ))))
            } else {
                let a = value_to_f32(&p0)?;
                let b = value_to_f32(&p1)?;
                let c = value_to_f32(&p2)?;
                let d = value_to_f32(&p3)?;
                Ok(Value::Number(eval_f(a, b, c, d) as f64))
            }
        })?,
    )?;
    g.set(
        "cam_orbit",
        lua.create_function(|_, (target, radius, height, angle_rad): (Value, f32, f32, f32)| {
            let tgt = value_to_vec3(&target)?;
            let (s, c) = angle_rad.sin_cos();
            Ok(vec3_to_lua(Vec3::new(
                tgt.x + s * radius,
                tgt.y + height,
                tgt.z + c * radius,
            )))
        })?,
    )?;
    g.set(
        "cam_dolly",
        lua.create_function(|_, (from, to, t, ease): (Value, Value, f32, Option<bool>)| {
            let a = value_to_vec3(&from)?;
            let b = value_to_vec3(&to)?;
            let u = if ease.unwrap_or(true) {
                let tc = t.clamp(0.0, 1.0);
                if tc < 0.5 {
                    2.0 * tc * tc
                } else {
                    1.0 - (-2.0 * tc + 2.0).powi(2) * 0.5
                }
            } else {
                t
            };
            Ok(vec3_to_lua(a.lerp(b, u)))
        })?,
    )?;
    g.set(
        "cam_handheld",
        lua.create_function(|_, (base_pos, time, amp, freq): (Value, f32, Option<f32>, Option<f32>)| {
            let base = value_to_vec3(&base_pos)?;
            let a = amp.unwrap_or(0.05);
            let f = freq.unwrap_or(1.6);
            let offset = Vec3::new(
                (time * f * 1.9).sin() * a + (time * f * 0.7 + 0.5).sin() * a * 0.35,
                (time * f * 2.7 + 1.1).sin() * a * 0.65,
                (time * f * 1.4 + 0.4).cos() * a * 0.4,
            );
            Ok(vec3_to_lua(base + offset))
        })?,
    )?;

    Ok(())
}

fn format_luau_error(name: &str, source: &str, err: mlua::Error) -> anyhow::Error {
    let raw = err.to_string();
    let mut hint = String::new();
    if raw.contains("Expected") && source.contains("!=") {
        hint.push_str("\nhint: Luau uses `~=` instead of `!=` for inequality.");
    }
    if raw.contains("attempt to modify a readonly table") {
        hint.push_str("\nhint: Globals are read-only in the Luau sandbox; declare variables with `local`.");
    }
    anyhow!("{name}: {raw}{hint}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_blocks_infinite_loop() {
        let res = SceneRuntime::load_source(
            "loop.luau",
            "while true do end return { fps = 24, shots = {} }",
        );
        let msg = res.err().expect("expected timeout/step error").to_string();
        assert!(
            msg.contains("step budget") || msg.contains("timeout"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn sandbox_blocks_memory_bomb() {
        let res = SceneRuntime::load_source(
            "oom.luau",
            "local t = {} for i = 1, 10000000 do t[i] = string.rep('x', 1024) end return { fps = 24, shots = {} }",
        );
        let msg = res.err().expect("expected memory error").to_string();
        assert!(
            msg.to_lowercase().contains("memory") || msg.contains("step budget"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn rejects_invalid_camera_on_validate() {
        let mut rt = SceneRuntime::load_source(
            "badcam.luau",
            r#"
return {
    fps = 24,
    shots = {
        {
            name = "bad",
            frames = 10,
            stage = function(scene, beat)
                scene:camera(vec(0, 5, 0), vec(0, 0, 0), 35)
                scene:ground(20, 0x888888)
            end,
        },
    },
}
"#,
        )
        .unwrap();
        let err = rt.validate(true, Instant::now()).unwrap_err();
        let full = format!("{err:#}");
        assert!(full.contains("straight up or down"), "got: {full}");
    }

    #[test]
    fn wave3_primitives_and_camera_helpers() {
        let mut rt = SceneRuntime::load_source(
            "wave3.luau",
            r#"
return {
    fps = 24,
    shots = {
        {
            name = "helpers",
            frames = 24,
            stage = function(scene, beat)
                scene:group(SET)
                scene:cylinder(vec(0, 1, 0), 0.5, 2.0, 0x445566, nil, 8)
                local f = frame(vec(2, 0, 0), ry(0.3))
                scene:cylinder(f, vec(0, 1, 0), 0.3, 1.5, 0x556677, nil, 8)
                scene:cone(vec(-2, 0.5, 0), 0.5, 1.0, 0xff511b, nil, 8)
                scene:cone(f, vec(0, 2.1, 0), 0.3, 0.6, 0xffcc44, nil, 6)
                scene:arrow(vec(0, 1.2, 0), vec(1.5, 1.5, 0), ink(0xe63946), 0.04, 8)

                local p_num = catmull_rom(0, 1, 2, 3, 0.5)
                assert(math.abs(p_num - 1.5) < 1e-4, "catmull_rom number mismatch")
                local p_vec = catmull_rom(vec(0, 0, 0), vec(1, 0, 0), vec(2, 0, 0), vec(3, 0, 0), 0.5)
                assert(math.abs(p_vec.x - 1.5) < 1e-4, "catmull_rom vec mismatch")

                local orb = cam_orbit(vec(0, 1, 0), 5.0, 2.0, 0.0)
                assert(math.abs(orb.z - 5.0) < 1e-4 and math.abs(orb.y - 3.0) < 1e-4, "cam_orbit mismatch")

                local dol = cam_dolly(vec(0, 0, 0), vec(10, 0, 0), 0.5, false)
                assert(math.abs(dol.x - 5.0) < 1e-4, "cam_dolly mismatch")

                local hh = cam_handheld(dol, beat.time, 0.05, 1.6)
                scene:camera(hh, vec(0, 1, 0), 35)
            end,
        },
    },
}
"#,
        )
        .expect("load wave3.luau");
        let rep = rt.validate(true, Instant::now()).expect("validate wave3.luau");
        assert!(rep.ok);
        // Check no degenerate zero-area triangles were emitted by cone() / arrow().
        rt.evaluate_frame(0, RenderPass::Guide).unwrap();
        let sd = rt.scene_data();
        assert!(!sd.triangles.is_empty());
        for tri in &sd.triangles {
            let a = Vec3::from_array(tri.a);
            let b = Vec3::from_array(tri.b);
            let c = Vec3::from_array(tri.c);
            let area2 = (b - a).cross(c - a).length();
            assert!(area2 > 1e-6, "found degenerate triangle in wave3 primitives: {tri:?}");
        }
    }
}
