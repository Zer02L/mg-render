use glam::{Mat3, Vec3};
use mlua::{UserData, UserDataMethods, Value};
use std::cell::RefCell;
use std::rc::Rc;

use crate::assets::{LocalAssetCache, ModelOpts};
use crate::scene::{
    AxialPrimSpec, BallSpec, BoxSpec, Frame, MannequinSpec, SceneData, TubeSpec, ink,
};

use super::convert::{
    LuaFrame, is_frame_val, opt_basis, opt_f32, opt_i32, opt_size_vec3, parse_model_opts,
    split_frame_pos_args, to_mlua_err, value_to_basis, value_to_f32, value_to_size_vec3,
    value_to_u32, value_to_vec3,
};

pub(crate) struct LuaScene {
    pub(crate) data: Rc<RefCell<SceneData>>,
    pub(crate) assets: RefCell<LocalAssetCache>,
}

fn parse_axial_args(
    args: &[Value],
    plain_sig: &str,
    frame_sig: &str,
) -> mlua::Result<AxialPrimSpec> {
    let (frame, pos, rest) = split_frame_pos_args(args, 4, plain_sig, frame_sig)?;
    let radius = value_to_f32(&rest[0])?;
    let height = value_to_f32(&rest[1])?;
    let color = value_to_u32(&rest[2])?;
    let rot = opt_basis(rest, 3)?;
    let segments = opt_i32(rest, 4, 12)?;
    Ok(AxialPrimSpec {
        frame,
        pos,
        radius,
        height,
        color,
        rot,
        segments,
    })
}

impl UserData for LuaScene {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "camera",
            |_, this, (pos, look, lens_mm, roll): (Value, Value, Option<f32>, Option<f32>)| {
                let p = value_to_vec3(&pos)?;
                let l = value_to_vec3(&look)?;
                this.data.borrow_mut().set_camera(
                    p,
                    l,
                    lens_mm.unwrap_or(35.0),
                    roll.unwrap_or(0.0),
                );
                Ok(())
            },
        );

        methods.add_method(
            "sky",
            |_, this, (low, high, sun, far_fog): (Value, Value, Option<Value>, Option<f32>)| {
                let sun_v = match sun {
                    Some(ref s) if !matches!(s, Value::Nil) => Some(value_to_vec3(s)?),
                    _ => None,
                };
                this.data.borrow_mut().set_sky(
                    value_to_u32(&low)?,
                    value_to_u32(&high)?,
                    sun_v,
                    far_fog,
                );
                Ok(())
            },
        );

        methods.add_method("group", |_, this, g: Value| {
            this.data.borrow_mut().group = value_to_u32(&g)?;
            Ok(())
        });

        methods.add_method("shadows", |_, this, enabled: bool| {
            this.data.borrow_mut().shadows = enabled;
            Ok(())
        });

        methods.add_method(
            "tri",
            |_, this, (a, b, c, color): (Value, Value, Value, Value)| {
                this.data
                    .borrow_mut()
                    .tri(
                        value_to_vec3(&a)?,
                        value_to_vec3(&b)?,
                        value_to_vec3(&c)?,
                        value_to_u32(&color)?,
                    )
                    .map_err(to_mlua_err)
            },
        );

        methods.add_method(
            "quad",
            |_, this, (a, b, c, d, color): (Value, Value, Value, Value, Value)| {
                this.data
                    .borrow_mut()
                    .quad(
                        value_to_vec3(&a)?,
                        value_to_vec3(&b)?,
                        value_to_vec3(&c)?,
                        value_to_vec3(&d)?,
                        value_to_u32(&color)?,
                    )
                    .map_err(to_mlua_err)
            },
        );

        // 1) scene:box(pos, size, color, rot?)
        // 2) scene:box(frame, local_pos, size, color, rot?, top_scale?, shear?)
        methods.add_method("box", |_, this, args: mlua::Variadic<Value>| {
            let has_frame = args.first().is_some_and(is_frame_val);
            let (frame, pos, rest) = split_frame_pos_args(
                &args,
                3,
                "scene:box(pos, size, color, rot?)",
                "scene:box(frame, pos, size, color, rot?, top_scale?, shear?)",
            )?;
            let size = value_to_size_vec3(&rest[0])?;
            let color = value_to_u32(&rest[1])?;
            let rot = opt_basis(rest, 2)?;
            let (top_scale, shear) = if has_frame {
                (opt_size_vec3(rest, 3)?, opt_f32(rest, 4, 0.0)?)
            } else {
                (Vec3::ONE, 0.0)
            };
            this.data
                .borrow_mut()
                .box_prim(
                    &mut this.assets.borrow_mut(),
                    BoxSpec {
                        frame,
                        pos,
                        size,
                        color,
                        rot,
                        top_scale,
                        shear,
                    },
                )
                .map_err(to_mlua_err)
        });

        // 1) scene:ball(pos, radius_or_size, color, segs?)
        // 2) scene:ball(frame, local_pos, radius_or_size, color, rot?, segs?)
        methods.add_method("ball", |_, this, args: mlua::Variadic<Value>| {
            let has_frame = args.first().is_some_and(is_frame_val);
            let (frame, pos, rest) = split_frame_pos_args(
                &args,
                3,
                "scene:ball(pos, radius_or_size, color, segs?)",
                "scene:ball(frame, pos, radius_or_size, color, rot?, segs?)",
            )?;
            let size = value_to_size_vec3(&rest[0])?;
            let color = value_to_u32(&rest[1])?;
            let (rot, segments) = if has_frame {
                (opt_basis(rest, 2)?, opt_i32(rest, 3, 12)?)
            } else {
                (Mat3::IDENTITY, opt_i32(rest, 2, 12)?)
            };
            this.data
                .borrow_mut()
                .ball(
                    &mut this.assets.borrow_mut(),
                    BallSpec {
                        frame,
                        pos,
                        size,
                        color,
                        rot,
                        segments,
                    },
                )
                .map_err(to_mlua_err)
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
                Value,
                Option<i32>,
                Option<f32>,
            )| {
                this.data
                    .borrow_mut()
                    .tube(TubeSpec {
                        a: value_to_vec3(&a)?,
                        b: value_to_vec3(&b)?,
                        r1,
                        r2,
                        color: value_to_u32(&color)?,
                        segments: segs.unwrap_or(8),
                        flat: flat.unwrap_or(1.0),
                    })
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
                Value,
                Option<i32>,
                Option<f32>,
            )| {
                let frame = LuaFrame::from_value(&frame_v)?.0;
                this.data
                    .borrow_mut()
                    .beam(
                        frame,
                        TubeSpec {
                            a: value_to_vec3(&a)?,
                            b: value_to_vec3(&b)?,
                            r1,
                            r2,
                            color: value_to_u32(&color)?,
                            segments: segs.unwrap_or(8),
                            flat: flat.unwrap_or(1.0),
                        },
                    )
                    .map_err(to_mlua_err)
            },
        );

        // 1) scene:cylinder(pos, radius, height, color, rot?, segs?)
        // 2) scene:cylinder(frame, local_pos, radius, height, color, rot?, segs?)
        methods.add_method("cylinder", |_, this, args: mlua::Variadic<Value>| {
            let spec = parse_axial_args(
                &args,
                "scene:cylinder(pos, radius, height, color, rot?, segs?)",
                "scene:cylinder(frame, pos, radius, height, color, rot?, segs?)",
            )?;
            this.data
                .borrow_mut()
                .cylinder(&mut this.assets.borrow_mut(), spec)
                .map_err(to_mlua_err)
        });

        // 1) scene:cone(pos, radius, height, color, rot?, segs?)
        // 2) scene:cone(frame, local_pos, radius, height, color, rot?, segs?)
        methods.add_method("cone", |_, this, args: mlua::Variadic<Value>| {
            let spec = parse_axial_args(
                &args,
                "scene:cone(pos, radius, height, color, rot?, segs?)",
                "scene:cone(frame, pos, radius, height, color, rot?, segs?)",
            )?;
            this.data
                .borrow_mut()
                .cone(&mut this.assets.borrow_mut(), spec)
                .map_err(to_mlua_err)
        });

        // 1) scene:capsule(pos, radius, height, color, rot?, segs?)
        // 2) scene:capsule(frame, local_pos, radius, height, color, rot?, segs?)
        methods.add_method("capsule", |_, this, args: mlua::Variadic<Value>| {
            let spec = parse_axial_args(
                &args,
                "scene:capsule(pos, radius, height, color, rot?, segs?)",
                "scene:capsule(frame, pos, radius, height, color, rot?, segs?)",
            )?;
            this.data
                .borrow_mut()
                .capsule(&mut this.assets.borrow_mut(), spec)
                .map_err(to_mlua_err)
        });

        // 1) scene:mannequin(pos, opts?)
        // 2) scene:mannequin(frame, local_pos, opts?)
        methods.add_method("mannequin", |_, this, args: mlua::Variadic<Value>| {
            let (frame, pos, rest) = split_frame_pos_args(
                &args,
                1,
                "scene:mannequin(pos, opts?)",
                "scene:mannequin(frame, pos, opts?)",
            )?;
            let mut spec = MannequinSpec {
                frame,
                pos,
                height: 1.80,
                stride_phase: 0.0,
                lean: 0.0,
                color: 0xff511b,
                rot: Mat3::IDENTITY,
                show_gaze: false,
            };
            if let Some(Value::Table(opts)) = rest.first() {
                if let Some(v) = opts.get::<Option<f32>>("height")? {
                    spec.height = v;
                }
                if let Some(v) = opts.get::<Option<f32>>("stride")? {
                    spec.stride_phase = v;
                }
                if let Some(v) = opts.get::<Option<f32>>("lean")? {
                    spec.lean = v;
                }
                if let Some(v) = opts.get::<Option<Value>>("color")? {
                    spec.color = value_to_u32(&v)?;
                }
                if let Some(v) = opts.get::<Option<Value>>("rot")? {
                    spec.rot = value_to_basis(&v)?;
                }
                if let Some(v) = opts.get::<Option<bool>>("gaze")? {
                    spec.show_gaze = v;
                }
            }
            this.data
                .borrow_mut()
                .mannequin(&mut this.assets.borrow_mut(), spec)
                .map_err(to_mlua_err)
        });

        // 1) scene:model(path, opts?)
        // 2) scene:model(path, pos, opts?)
        // 3) scene:model(path, frame, opts?)
        // 4) scene:model(path, frame, local_pos, opts?)
        methods.add_method("model", |_, this, args: mlua::Variadic<Value>| {
            if args.is_empty() {
                return Err(mlua::Error::runtime(
                    "scene:model requires a relative .glb path as the first argument",
                ));
            }
            let rel_path = match &args[0] {
                Value::String(s) => s.to_str()?.to_string(),
                _ => {
                    return Err(mlua::Error::runtime(
                        "scene:model first argument must be a string path to a .glb file",
                    ));
                }
            };
            let (frame, pos, opts_val) = if args.len() == 1 {
                (Frame::default(), Vec3::ZERO, None)
            } else {
                match &args[1] {
                    Value::UserData(ud) if ud.is::<LuaFrame>() => {
                        let f = ud.borrow::<LuaFrame>()?.0;
                        if args.len() >= 4 {
                            (f, value_to_vec3(&args[2])?, args.get(3))
                        } else if let Some(a2) = args.get(2) {
                            match a2 {
                                Value::Nil => (f, Vec3::ZERO, None),
                                Value::Vector(_) => (f, value_to_vec3(a2)?, None),
                                Value::Table(t) => {
                                    if matches!(t.raw_get::<Value>(1)?, Value::Nil) {
                                        (f, Vec3::ZERO, Some(a2))
                                    } else {
                                        (f, value_to_vec3(a2)?, None)
                                    }
                                }
                                _ => {
                                    return Err(mlua::Error::runtime(
                                        "scene:model(path, frame, ...) expected local_pos vector or options table",
                                    ));
                                }
                            }
                        } else {
                            (f, Vec3::ZERO, None)
                        }
                    }
                    Value::Table(t) => {
                        if args.len() == 2 && matches!(t.raw_get::<Value>(1)?, Value::Nil) {
                            (Frame::default(), Vec3::ZERO, Some(&args[1]))
                        } else {
                            (Frame::default(), value_to_vec3(&args[1])?, args.get(2))
                        }
                    }
                    Value::Nil => (Frame::default(), Vec3::ZERO, args.get(2)),
                    _ => (Frame::default(), value_to_vec3(&args[1])?, args.get(2)),
                }
            };

            let opts = match opts_val {
                Some(Value::Table(t)) => parse_model_opts(t)?,
                Some(Value::Nil) | None => ModelOpts::default(),
                Some(_) => {
                    return Err(mlua::Error::runtime(
                        "scene:model options argument must be a table",
                    ));
                }
            };
            this.data
                .borrow_mut()
                .model(&mut this.assets.borrow_mut(), &rel_path, frame, pos, &opts)
                .map_err(to_mlua_err)
        });

        methods.add_method(
            "arrow",
            |_,
             this,
             (from, to, color, radius, segs): (
                Value,
                Value,
                Option<Value>,
                Option<f32>,
                Option<i32>,
            )| {
                let col = match color {
                    Some(ref v) if !matches!(v, Value::Nil) => value_to_u32(v)?,
                    _ => ink(0xe63946),
                };
                this.data
                    .borrow_mut()
                    .arrow(
                        value_to_vec3(&from)?,
                        value_to_vec3(&to)?,
                        col,
                        radius,
                        segs.unwrap_or(8),
                    )
                    .map_err(to_mlua_err)
            },
        );

        methods.add_method(
            "ground",
            |_,
             this,
             (half_size, color, y, grid_m): (
                Option<f32>,
                Option<Value>,
                Option<f32>,
                Option<f32>,
            )| {
                let col = match color {
                    Some(ref v) if !matches!(v, Value::Nil) => value_to_u32(v)?,
                    _ => 0x889098,
                };
                this.data
                    .borrow_mut()
                    .ground(half_size.unwrap_or(120.0), col, y.unwrap_or(0.0), grid_m)
                    .map_err(to_mlua_err)
            },
        );
    }
}
