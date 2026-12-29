use glam::{Mat3, Vec3};
use mlua::{UserData, UserDataMethods, Value};
use std::cell::RefCell;
use std::rc::Rc;

use crate::assets::{
    DEFAULT_SDF_RES, LocalAssetCache, MAX_SDF_NODES, ModelOpts, SdfNode, SdfOp, SdfShape,
};
use crate::scene::{
    AxialPrimSpec, BallSpec, BoxSpec, Frame, MannequinSpec, ParticleShape, ParticleSpec, SceneData,
    TubeSpec, ink,
};

use super::convert::{
    LuaFrame, is_frame_val, opt_basis, opt_f32, opt_i32, opt_size_vec3, parse_model_opts,
    parse_model_opts_with_extra, split_frame_pos_args, to_mlua_err, value_to_basis, value_to_f32,
    value_to_size_vec3, value_to_u32, value_to_vec3,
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

        // Switch guide shading model between classic "phong" (default) and procedural "pbr" (GGX + sky IBL).
        methods.add_method("shading", |_, this, mode: String| {
            match mode.trim().to_ascii_lowercase().as_str() {
                "phong" | "classic" => this.data.borrow_mut().pbr = false,
                "pbr" | "ibl" => this.data.borrow_mut().pbr = true,
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "invalid shading mode {other:?}; expected \"phong\" or \"pbr\""
                    )));
                }
            }
            Ok(())
        });

        // scene:lathe(profile_pts, frame_or_pos, color_or_opts?)
        // profile_pts = { {r0, y0}, {r1, y1}, ... }
        methods.add_method("lathe", |_, this, args: mlua::Variadic<Value>| {
            if args.len() < 2 {
                return Err(mlua::Error::runtime(
                    "scene:lathe(profile_pts, pos_or_frame, opts?) requires at least 2 arguments",
                ));
            }
            let tbl = match &args[0] {
                Value::Table(t) => t,
                _ => {
                    return Err(mlua::Error::runtime(
                        "scene:lathe first argument must be an array of {radius, y} points",
                    ));
                }
            };
            let mut profile = Vec::new();
            for pt_res in tbl.sequence_values::<mlua::Table>() {
                let pt = pt_res?;
                let r: f32 = pt.raw_get(1)?;
                let y: f32 = pt.raw_get(2)?;
                if !r.is_finite() || !y.is_finite() {
                    return Err(mlua::Error::runtime(
                        "scene:lathe profile coordinates must be finite",
                    ));
                }
                profile.push((r, y));
                if profile.len() > 256 {
                    return Err(mlua::Error::runtime(
                        "scene:lathe profile exceeds 256 points",
                    ));
                }
            }
            if profile.len() < 2 {
                return Err(mlua::Error::runtime(
                    "scene:lathe profile requires at least 2 points",
                ));
            }
            let (frame, pos, rest) = if is_frame_val(&args[1]) {
                let f = args[1].as_userdata().unwrap().borrow::<LuaFrame>()?.0;
                if let Some(a2) = args.get(2)
                    && !matches!(a2, Value::Nil | Value::Table(_))
                {
                    (f, value_to_vec3(a2)?, &args[3..])
                } else {
                    (f, Vec3::ZERO, &args[2..])
                }
            } else {
                (Frame::default(), value_to_vec3(&args[1])?, &args[2..])
            };
            let mut segments = 24usize;
            let mut close_caps = true;
            let mut opts = ModelOpts {
                color: Some(0x00d9_d9d9),
                anchor: crate::assets::ModelAnchor::Origin,
                ..ModelOpts::default()
            };
            if let Some(a) = rest.first() {
                match a {
                    Value::Table(t) => {
                        if let Some(v) = t.get::<Option<i64>>("segments")? {
                            segments = v.clamp(6, 64) as usize;
                        }
                        if let Some(v) = t.get::<Option<bool>>("caps")? {
                            close_caps = v;
                        }
                        opts = parse_model_opts_with_extra(t, &["segments", "caps"])?;
                        if opts.color.is_none() && opts.tint.is_none() {
                            opts.color = Some(0x00d9_d9d9);
                        }
                    }
                    Value::Integer(_) | Value::Number(_) => {
                        opts.color = Some(value_to_u32(a)?);
                    }
                    Value::Nil => {}
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:lathe opts must be a color or options table",
                        ));
                    }
                }
            }
            let mesh = this
                .assets
                .borrow_mut()
                .get_or_create_lathe(&profile, segments, close_caps)
                .map_err(to_mlua_err)?;
            this.data
                .borrow_mut()
                .push_mesh_instance(mesh, "lathe", frame, pos, &opts)
                .map_err(to_mlua_err)
        });

        // scene:extrude(poly_2d, depth, pos_or_frame, color_or_opts?)
        methods.add_method("extrude", |_, this, args: mlua::Variadic<Value>| {
            if args.len() < 3 {
                return Err(mlua::Error::runtime(
                    "scene:extrude(poly_2d, depth, pos_or_frame, opts?) requires at least 3 arguments",
                ));
            }
            let tbl = match &args[0] {
                Value::Table(t) => t,
                _ => {
                    return Err(mlua::Error::runtime(
                        "scene:extrude first argument must be an array of {x, y} points",
                    ));
                }
            };
            let mut poly = Vec::new();
            for pt_res in tbl.sequence_values::<mlua::Table>() {
                let pt = pt_res?;
                let x: f32 = pt.raw_get(1)?;
                let y: f32 = pt.raw_get(2)?;
                if !x.is_finite() || !y.is_finite() {
                    return Err(mlua::Error::runtime(
                        "scene:extrude polygon coordinates must be finite",
                    ));
                }
                poly.push((x, y));
                if poly.len() > 256 {
                    return Err(mlua::Error::runtime(
                        "scene:extrude polygon exceeds 256 vertices",
                    ));
                }
            }
            if poly.len() < 3 {
                return Err(mlua::Error::runtime(
                    "scene:extrude polygon requires at least 3 points",
                ));
            }
            let depth = value_to_f32(&args[1])?;
            let (frame, pos, rest) = if is_frame_val(&args[2]) {
                let f = args[2].as_userdata().unwrap().borrow::<LuaFrame>()?.0;
                if let Some(a3) = args.get(3)
                    && !matches!(a3, Value::Nil | Value::Table(_))
                {
                    (f, value_to_vec3(a3)?, &args[4..])
                } else {
                    (f, Vec3::ZERO, &args[3..])
                }
            } else {
                (Frame::default(), value_to_vec3(&args[2])?, &args[3..])
            };
            let mut bevel = 0.0f32;
            let mut opts = ModelOpts {
                color: Some(0x00d9_d9d9),
                anchor: crate::assets::ModelAnchor::Origin,
                ..ModelOpts::default()
            };
            if let Some(a) = rest.first() {
                match a {
                    Value::Table(t) => {
                        if let Some(v) = t.get::<Option<f32>>("bevel")? {
                            bevel = v;
                        }
                        opts = parse_model_opts_with_extra(t, &["bevel"])?;
                        if opts.color.is_none() && opts.tint.is_none() {
                            opts.color = Some(0x00d9_d9d9);
                        }
                    }
                    Value::Integer(_) | Value::Number(_) => {
                        opts.color = Some(value_to_u32(a)?);
                    }
                    Value::Nil => {}
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:extrude opts must be a color or options table",
                        ));
                    }
                }
            }
            let mesh = this
                .assets
                .borrow_mut()
                .get_or_create_extrude(&poly, depth, bevel)
                .map_err(to_mlua_err)?;
            this.data
                .borrow_mut()
                .push_mesh_instance(mesh, "extrude", frame, pos, &opts)
                .map_err(to_mlua_err)
        });

        // scene:sdf(nodes_array, pos_or_frame, opts?) — one-shot Surface Nets SDF -> Mesh bake.
        methods.add_method("sdf", |_, this, args: mlua::Variadic<Value>| {
            if args.len() < 2 {
                return Err(mlua::Error::runtime(
                    "scene:sdf(nodes, pos_or_frame, opts?) requires at least 2 arguments",
                ));
            }
            let tbl = match &args[0] {
                Value::Table(t) => t,
                _ => {
                    return Err(mlua::Error::runtime(
                        "scene:sdf first argument must be an array of SDF node tables",
                    ));
                }
            };
            let mut nodes = Vec::new();
            for item in tbl.sequence_values::<mlua::Table>() {
                let nt = item?;
                if nodes.len() >= MAX_SDF_NODES {
                    return Err(mlua::Error::runtime(format!(
                        "scene:sdf exceeds {MAX_SDF_NODES} nodes"
                    )));
                }
                let kind: String = nt.get("shape")?;
                let op_str: Option<String> = nt.get("op")?;
                let op = match op_str.as_deref() {
                    Some(s) => SdfOp::parse(s).map_err(to_mlua_err)?,
                    None => SdfOp::Union,
                };
                let k = nt.get::<Option<f32>>("k")?.unwrap_or(0.0);
                let shape = match kind.as_str() {
                    "sphere" | "ball" => {
                        let center = match nt.get::<Value>("center")? {
                            Value::Nil => Vec3::ZERO,
                            v => value_to_vec3(&v)?,
                        };
                        let radius = nt.get::<Option<f32>>("radius")?.unwrap_or(0.5);
                        SdfShape::Sphere { center, radius }
                    }
                    "box" | "round_box" => {
                        let center = match nt.get::<Value>("center")? {
                            Value::Nil => Vec3::ZERO,
                            v => value_to_vec3(&v)?,
                        };
                        let half = match nt.get::<Value>("size")? {
                            Value::Nil => match nt.get::<Value>("half")? {
                                Value::Nil => Vec3::splat(0.5),
                                v => value_to_size_vec3(&v)?,
                            },
                            v => value_to_size_vec3(&v)? * 0.5,
                        };
                        let radius = nt.get::<Option<f32>>("radius")?.unwrap_or(0.0);
                        SdfShape::Box {
                            center,
                            half,
                            radius,
                        }
                    }
                    "cylinder" => {
                        let center = match nt.get::<Value>("center")? {
                            Value::Nil => Vec3::ZERO,
                            v => value_to_vec3(&v)?,
                        };
                        let radius = nt.get::<Option<f32>>("radius")?.unwrap_or(0.4);
                        let half_height = nt.get::<Option<f32>>("height")?.unwrap_or(1.0) * 0.5;
                        SdfShape::Cylinder {
                            center,
                            radius,
                            half_height,
                        }
                    }
                    "torus" => {
                        let center = match nt.get::<Value>("center")? {
                            Value::Nil => Vec3::ZERO,
                            v => value_to_vec3(&v)?,
                        };
                        let major = nt.get::<Option<f32>>("major")?.unwrap_or(0.6);
                        let minor = nt.get::<Option<f32>>("minor")?.unwrap_or(0.2);
                        SdfShape::Torus {
                            center,
                            major,
                            minor,
                        }
                    }
                    "capsule" => {
                        let a = match nt.get::<Value>("a")? {
                            Value::Nil => Vec3::new(0.0, -0.4, 0.0),
                            v => value_to_vec3(&v)?,
                        };
                        let b = match nt.get::<Value>("b")? {
                            Value::Nil => Vec3::new(0.0, 0.4, 0.0),
                            v => value_to_vec3(&v)?,
                        };
                        let radius = nt.get::<Option<f32>>("radius")?.unwrap_or(0.25);
                        SdfShape::Capsule { a, b, radius }
                    }
                    other => {
                        return Err(mlua::Error::runtime(format!(
                            "scene:sdf unknown shape {other:?}; expected sphere, box, round_box, cylinder, torus, or capsule"
                        )));
                    }
                };
                nodes.push(SdfNode { shape, op, k });
            }
            if nodes.is_empty() {
                return Err(mlua::Error::runtime(
                    "scene:sdf requires at least 1 shape node",
                ));
            }
            let (frame, pos, rest) = split_frame_pos_args(
                &args[1..],
                0,
                "scene:sdf(nodes, pos, opts?)",
                "scene:sdf(nodes, frame, pos, opts?)",
            )?;
            let mut resolution = DEFAULT_SDF_RES;
            let mut opts = ModelOpts {
                color: Some(0x00d9_d9d9),
                ..ModelOpts::default()
            };
            if let Some(a) = rest.first() {
                match a {
                    Value::Table(t) => {
                        if let Some(r) = t.get::<Option<i32>>("resolution")? {
                            if r < 1 {
                                return Err(mlua::Error::runtime(
                                    "scene:sdf `resolution` must be >= 1",
                                ));
                            }
                            resolution = r as usize;
                        }
                        opts = parse_model_opts_with_extra(t, &["resolution"])?;
                        if opts.color.is_none() && opts.tint.is_none() {
                            opts.color = Some(0x00d9_d9d9);
                        }
                    }
                    Value::Integer(_) | Value::Number(_) => {
                        opts.color = Some(value_to_u32(a)?);
                    }
                    Value::Nil => {}
                    _ => {
                        return Err(mlua::Error::runtime(
                            "scene:sdf opts must be a color or options table",
                        ));
                    }
                }
            }
            let mesh = this
                .assets
                .borrow_mut()
                .get_or_create_sdf(&nodes, resolution, None)
                .map_err(to_mlua_err)?;
            this.data
                .borrow_mut()
                .push_mesh_instance(mesh, "sdf", frame, pos, &opts)
                .map_err(to_mlua_err)
        });

        // scene:particles(opts_table) — stateless analytical curl-noise particles (O(1) seek).
        methods.add_method("particles", |_, this, opts: mlua::Table| {
            let mut spec = ParticleSpec::default();
            if let Some(v) = opts.get::<Option<f32>>("time")? {
                spec.time = v;
            }
            if let Some(v) = opts.get::<Option<i64>>("count")? {
                spec.count = v.max(0) as usize;
            }
            if let Some(v) = opts.get::<Option<u32>>("seed")? {
                spec.seed = v;
            }
            if let Some(v) = opts.get::<Option<Value>>("origin")? {
                spec.origin = value_to_vec3(&v)?;
            }
            if let Some(v) = opts.get::<Option<Value>>("box")? {
                spec.box_extent = value_to_size_vec3(&v)?;
            }
            if let Some(v) = opts.get::<Option<Value>>("velocity")? {
                spec.velocity = value_to_vec3(&v)?;
            }
            if let Some(v) = opts.get::<Option<f32>>("spread")? {
                spec.spread = v;
            }
            if let Some(v) = opts.get::<Option<f32>>("gravity")? {
                spec.gravity = v;
            }
            if let Some(v) = opts.get::<Option<f32>>("drag")? {
                spec.drag = v;
            }
            if let Some(v) = opts.get::<Option<f32>>("curl")? {
                spec.curl = v;
            }
            if let Some(v) = opts.get::<Option<f32>>("life")? {
                spec.life = v;
            }
            if let Some(v) = opts.get::<Option<f32>>("size")? {
                spec.size = v;
            }
            if let Some(v) = opts.get::<Option<Value>>("color")? {
                spec.color = value_to_u32(&v)?;
            }
            if let Some(v) = opts.get::<Option<Value>>("color_end")? {
                spec.color_end = Some(value_to_u32(&v)?);
            }
            if let Some(s) = opts.get::<Option<String>>("shape")? {
                spec.shape = ParticleShape::parse(&s).map_err(to_mlua_err)?;
            }
            this.data
                .borrow_mut()
                .emit_particles(&spec)
                .map_err(to_mlua_err)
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
