use anyhow::Result;
use glam::{Mat3, Vec3};
use mlua::{Lua, Value};

use crate::scene::{
    Frame, ease_in_out, ease_spring, group, ink, look_at_basis, noise_u32, pack_rgb, rx, ry, rz,
    smoothstep,
};

use super::convert::{
    LuaBasis, LuaFrame, to_mlua_err, value_to_basis, value_to_f32, value_to_u32, value_to_vec3,
    vec3_to_lua,
};

pub(crate) fn register_globals(lua: &Lua) -> Result<()> {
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
    g.set(
        "vec",
        lua.create_function(|_, (x, y, z): (f32, f32, f32)| Ok(mlua::Vector::new(x, y, z)))?,
    )?;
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

    g.set(
        "clamp",
        lua.create_function(|_, (x, lo, hi): (f32, f32, f32)| Ok(x.clamp(lo, hi)))?,
    )?;
    g.set(
        "sat",
        lua.create_function(|_, x: f32| Ok(x.clamp(0.0, 1.0)))?,
    )?;
    g.set(
        "mix",
        lua.create_function(|_, (a, b, t): (Value, Value, f32)| {
            if matches!(
                (&a, &b),
                (
                    Value::Vector(_) | Value::Table(_),
                    Value::Vector(_) | Value::Table(_)
                )
            ) {
                let va = value_to_vec3(&a)?;
                let vb = value_to_vec3(&b)?;
                Ok(Value::Vector(vec3_to_lua(va.lerp(vb, t))))
            } else {
                let fa = value_to_f32(&a)?;
                let fb = value_to_f32(&b)?;
                Ok(Value::Number((fa + (fb - fa) * t) as f64))
            }
        })?,
    )?;
    g.set(
        "smoothstep",
        lua.create_function(|_, (a, b, x): (f32, f32, f32)| Ok(smoothstep(a, b, x)))?,
    )?;
    g.set(
        "ease_in_out",
        lua.create_function(|_, t: f32| Ok(ease_in_out(t)))?,
    )?;
    g.set(
        "ease_spring",
        lua.create_function(
            |_, (t, stiffness, damping): (f32, Option<f32>, Option<f32>)| {
                Ok(ease_spring(
                    t,
                    stiffness.unwrap_or(180.0),
                    damping.unwrap_or(18.0),
                ))
            },
        )?,
    )?;
    g.set(
        "look_at",
        lua.create_function(|_, (from, to, up): (Value, Value, Option<Value>)| {
            let f = value_to_vec3(&from)?;
            let t = value_to_vec3(&to)?;
            let u = match up {
                Some(ref uv) if !matches!(uv, Value::Nil) => value_to_vec3(uv)?,
                _ => Vec3::Y,
            };
            let b = look_at_basis(f, t, u).map_err(to_mlua_err)?;
            Ok(LuaBasis(b))
        })?,
    )?;
    g.set(
        "noise",
        lua.create_function(|_, seed: Value| Ok(noise_u32(value_to_u32(&seed)?)))?,
    )?;
    g.set(
        "ink",
        lua.create_function(|_, color: Value| Ok(ink(value_to_u32(&color)?)))?,
    )?;
    g.set(
        "rgb",
        lua.create_function(|_, (r, g, b): (f32, f32, f32)| {
            Ok(pack_rgb(
                r.round().clamp(0.0, 255.0) as u32,
                g.round().clamp(0.0, 255.0) as u32,
                b.round().clamp(0.0, 255.0) as u32,
            ))
        })?,
    )?;

    // Trajectory & camera helpers.
    g.set(
        "catmull_rom",
        lua.create_function(
            |_, (p0, p1, p2, p3, t): (Value, Value, Value, Value, f32)| {
                let t2 = t * t;
                let t3 = t2 * t;
                let eval_f = |a: f32, b: f32, c: f32, d: f32| {
                    0.5 * ((2.0 * b)
                        + (-a + c) * t
                        + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
                        + (-a + 3.0 * b - 3.0 * c + d) * t3)
                };
                if matches!(
                    (&p0, &p1, &p2, &p3),
                    (
                        Value::Vector(_) | Value::Table(_),
                        Value::Vector(_) | Value::Table(_),
                        Value::Vector(_) | Value::Table(_),
                        Value::Vector(_) | Value::Table(_),
                    )
                ) {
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
            },
        )?,
    )?;
    g.set(
        "cam_orbit",
        lua.create_function(
            |_, (target, radius, height, angle_rad): (Value, f32, f32, f32)| {
                let tgt = value_to_vec3(&target)?;
                let (s, c) = angle_rad.sin_cos();
                Ok(vec3_to_lua(Vec3::new(
                    tgt.x + s * radius,
                    tgt.y + height,
                    tgt.z + c * radius,
                )))
            },
        )?,
    )?;
    g.set(
        "cam_dolly",
        lua.create_function(
            |_, (from, to, t, ease): (Value, Value, f32, Option<bool>)| {
                let a = value_to_vec3(&from)?;
                let b = value_to_vec3(&to)?;
                let u = if ease.unwrap_or(true) {
                    ease_in_out(t)
                } else {
                    t
                };
                Ok(vec3_to_lua(a.lerp(b, u)))
            },
        )?,
    )?;
    g.set(
        "cam_handheld",
        lua.create_function(
            |_, (base_pos, time, amp, freq): (Value, f32, Option<f32>, Option<f32>)| {
                let base = value_to_vec3(&base_pos)?;
                let a = amp.unwrap_or(0.05);
                let f = freq.unwrap_or(1.6);
                let offset = Vec3::new(
                    (time * f * 1.9).sin() * a + (time * f * 0.7 + 0.5).sin() * a * 0.35,
                    (time * f * 2.7 + 1.1).sin() * a * 0.65,
                    (time * f * 1.4 + 0.4).cos() * a * 0.4,
                );
                Ok(vec3_to_lua(base + offset))
            },
        )?,
    )?;

    Ok(())
}
