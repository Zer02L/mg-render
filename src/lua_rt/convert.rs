use glam::{Mat3, Vec3};
use mlua::{MetaMethod, Table, UserData, UserDataMethods, Value};

use crate::assets::{ModelAnchor, ModelOpts};
use crate::scene::Frame;

#[derive(Clone, Copy, Debug)]
pub(crate) struct LuaBasis(pub(crate) Mat3);

impl UserData for LuaBasis {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Mul, |lua, this, rhs: Value| match rhs {
            Value::Vector(v) => Ok(Value::Vector(vec3_to_lua(
                this.0 * Vec3::new(v.x(), v.y(), v.z()),
            ))),
            Value::UserData(ud) if ud.is::<LuaBasis>() => {
                let other = ud.borrow::<LuaBasis>()?.0;
                Ok(Value::UserData(
                    lua.create_userdata(LuaBasis(this.0 * other))?,
                ))
            }
            _ => Err(mlua::Error::runtime("Basis * expects Basis or Vector")),
        });
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LuaFrame(pub(crate) Frame);

impl LuaFrame {
    pub(crate) fn from_value(v: &Value) -> mlua::Result<Self> {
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

pub(crate) fn value_to_vec3(v: &Value) -> mlua::Result<Vec3> {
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

pub(crate) fn value_to_size_vec3(v: &Value) -> mlua::Result<Vec3> {
    match v {
        Value::Number(n) => Ok(Vec3::splat(*n as f32)),
        Value::Integer(i) => Ok(Vec3::splat(*i as f32)),
        _ => value_to_vec3(v),
    }
}

pub(crate) fn value_to_basis(v: &Value) -> mlua::Result<Mat3> {
    match v {
        Value::UserData(ud) => Ok(ud.borrow::<LuaBasis>()?.0),
        _ => Err(mlua::Error::runtime("expected Basis (rx/ry/rz)")),
    }
}

pub(crate) fn value_to_u32(v: &Value) -> mlua::Result<u32> {
    match v {
        Value::Integer(i) => Ok((*i).max(0) as u32),
        Value::Number(n) => {
            if !n.is_finite() {
                return Err(mlua::Error::runtime("expected finite integer/color value"));
            }
            Ok(n.round().clamp(0.0, u32::MAX as f64) as u32)
        }
        _ => Err(mlua::Error::runtime(
            "expected color integer (e.g. 0xff511b)",
        )),
    }
}

pub(crate) fn value_to_f32(v: &Value) -> mlua::Result<f32> {
    match v {
        Value::Number(n) => Ok(*n as f32),
        Value::Integer(i) => Ok(*i as f32),
        _ => Err(mlua::Error::runtime("expected number")),
    }
}

pub(crate) fn value_to_i32(v: &Value) -> mlua::Result<i32> {
    match v {
        Value::Integer(i) => Ok(*i as i32),
        Value::Number(n) => Ok(*n as i32),
        _ => Err(mlua::Error::runtime("expected integer")),
    }
}

#[inline]
pub(crate) fn vec3_to_lua(v: Vec3) -> mlua::Vector {
    mlua::Vector::new(v.x, v.y, v.z)
}

pub(crate) fn to_mlua_err(e: anyhow::Error) -> mlua::Error {
    mlua::Error::runtime(e.to_string())
}

pub(crate) fn is_frame_val(v: &Value) -> bool {
    matches!(v, Value::UserData(ud) if ud.is::<LuaFrame>())
}

/// Split dual-arity `scene:<prim>` arguments into `(frame, pos, rest)` where the first
/// element of `rest` follows `pos`.
pub(crate) fn split_frame_pos_args<'a>(
    args: &'a [Value],
    min_plain: usize,
    plain_sig: &str,
    frame_sig: &str,
) -> mlua::Result<(Frame, Vec3, &'a [Value])> {
    if args.is_empty() {
        return Err(mlua::Error::runtime(format!(
            "{plain_sig} requires at least {min_plain} arguments"
        )));
    }
    if is_frame_val(&args[0]) {
        if args.len() < min_plain + 1 {
            return Err(mlua::Error::runtime(format!(
                "{frame_sig} requires at least {} args",
                min_plain + 1
            )));
        }
        Ok((
            LuaFrame::from_value(&args[0])?.0,
            value_to_vec3(&args[1])?,
            &args[2..],
        ))
    } else {
        if args.len() < min_plain {
            return Err(mlua::Error::runtime(format!(
                "{plain_sig} requires at least {min_plain} args"
            )));
        }
        Ok((Frame::default(), value_to_vec3(&args[0])?, &args[1..]))
    }
}

pub(crate) fn opt_basis(args: &[Value], idx: usize) -> mlua::Result<Mat3> {
    match args.get(idx) {
        Some(v) if !matches!(v, Value::Nil) => value_to_basis(v),
        _ => Ok(Mat3::IDENTITY),
    }
}

pub(crate) fn opt_size_vec3(args: &[Value], idx: usize) -> mlua::Result<Vec3> {
    match args.get(idx) {
        Some(v) if !matches!(v, Value::Nil) => value_to_size_vec3(v),
        _ => Ok(Vec3::ONE),
    }
}

pub(crate) fn opt_f32(args: &[Value], idx: usize, default: f32) -> mlua::Result<f32> {
    match args.get(idx) {
        Some(v) if !matches!(v, Value::Nil) => value_to_f32(v),
        _ => Ok(default),
    }
}

pub(crate) fn opt_i32(args: &[Value], idx: usize, default: i32) -> mlua::Result<i32> {
    match args.get(idx) {
        Some(v) if !matches!(v, Value::Nil) => value_to_i32(v),
        _ => Ok(default),
    }
}

pub(crate) fn parse_model_opts(tbl: &Table) -> mlua::Result<ModelOpts> {
    parse_model_opts_with_extra(tbl, &[])
}

pub(crate) fn parse_model_opts_with_extra(
    tbl: &Table,
    extra_ignored: &[&str],
) -> mlua::Result<ModelOpts> {
    let mut opts = ModelOpts::default();
    for pair in tbl.pairs::<Value, Value>() {
        let (k, v) = pair?;
        if matches!(v, Value::Nil) {
            continue;
        }
        let key = match k {
            Value::String(s) => s.to_str()?.to_string(),
            _ => {
                return Err(mlua::Error::runtime(
                    "scene:model options keys must be strings",
                ));
            }
        };
        match key.as_str() {
            "height" => opts.height = Some(value_to_f32(&v)?),
            "width" => opts.width = Some(value_to_f32(&v)?),
            "depth" => opts.depth = Some(value_to_f32(&v)?),
            "scale" => opts.scale = value_to_size_vec3(&v)?,
            "anchor" => {
                let s = match v {
                    Value::String(s) => s.to_str()?.to_string(),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:model `anchor` must be a string",
                        ));
                    }
                };
                opts.anchor = ModelAnchor::parse(&s).map_err(to_mlua_err)?;
            }
            "rot" => opts.rot = value_to_basis(&v)?,
            "group" => opts.group = Some(value_to_u32(&v)?),
            "tint" => opts.tint = Some(value_to_u32(&v)?),
            "color" => opts.color = Some(value_to_u32(&v)?),
            "shadows" => {
                opts.shadows = match v {
                    Value::Boolean(b) => Some(b),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:model `shadows` must be a boolean",
                        ));
                    }
                };
            }
            "material" => {
                let mt = match v {
                    Value::Table(t) => t,
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:model `material` must be a table { roughness, metallic, ao, emissive }",
                        ));
                    }
                };
                let mut mat = crate::scene::PbrMaterial::default();
                if let Some(r) = mt.get::<Option<f32>>("roughness")? {
                    mat.roughness = r;
                }
                if let Some(m) = mt.get::<Option<f32>>("metallic")? {
                    mat.metallic = m;
                }
                if let Some(a) = mt.get::<Option<f32>>("ao")? {
                    mat.ao = a;
                }
                if let Some(e) = mt.get::<Option<f32>>("emissive")? {
                    mat.emissive = e;
                }
                if let Some(cc) = mt.get::<Option<f32>>("clearcoat")? {
                    mat.clearcoat = cc;
                }
                opts.material = Some(mat);
            }
            "anim" => {
                opts.anim = match v {
                    Value::String(s) => Some(s.to_str()?.to_string()),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:model `anim` must be an animation clip name string",
                        ));
                    }
                };
            }
            "time" => {
                opts.time = match v {
                    Value::Number(n) if n.is_finite() => Some(n),
                    Value::Integer(i) => Some(i as f64),
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:model `time` must be a finite number (seconds)",
                        ));
                    }
                };
            }
            other if extra_ignored.contains(&other) => {}
            other => {
                return Err(mlua::Error::runtime(format!(
                    "unknown scene:model option {other:?}; allowed keys: height, width, depth, scale, anchor, rot, group, tint, color, shadows"
                )));
            }
        }
    }
    Ok(opts)
}
