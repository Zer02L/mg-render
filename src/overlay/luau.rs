//! Luau bindings for the `overlay-2d` layer (`ui:panel`, `ui:text`, `ui:svg`, `ui:image`,
//! `ui:subtitles`, `ui:progress`, `ui:bar_chart`, `ui:callout`, `ui:project`, and ready-made
//! helper components: `title_card`, `lower_third`, `caption_bar`, `counter`).

use glam::Vec3;
use mlua::{Function, Lua, Table, UserData, UserDataMethods, Value};
use std::cell::RefCell;
use std::rc::Rc;

use crate::scene::CameraUniforms;

use super::layout::{
    Align, BarChartItem, Justify, OverlayDoc, OverlayNode, PanelStyle, SubtitleStyleMode,
};
use super::parse_rgba_hex;
use super::text::{TextAlign, TextStyle};

#[derive(Clone)]
pub struct LuaUi {
    pub doc: Rc<RefCell<OverlayDoc>>,
    pub stack: Rc<RefCell<Vec<Vec<OverlayNode>>>>,
    pub camera: Option<CameraUniforms>,
    pub width: u32,
    pub height: u32,
}

impl LuaUi {
    pub fn new(width: u32, height: u32, camera: Option<CameraUniforms>) -> Self {
        Self {
            doc: Rc::new(RefCell::new(OverlayDoc::default())),
            stack: Rc::new(RefCell::new(Vec::new())),
            camera,
            width,
            height,
        }
    }

    fn push_node(&self, node: OverlayNode) {
        let mut st = self.stack.borrow_mut();
        if let Some(top) = st.last_mut() {
            top.push(node);
        } else {
            self.doc.borrow_mut().nodes.push(node);
        }
    }

    pub fn take_doc(&self) -> OverlayDoc {
        std::mem::take(&mut *self.doc.borrow_mut())
    }
}

fn parse_color_val(val: Value, default: [u8; 4]) -> mlua::Result<[u8; 4]> {
    match val {
        Value::Nil => Ok(default),
        Value::Integer(i) => Ok(parse_rgba_hex(i as u32, default[3])),
        Value::Number(n) => Ok(parse_rgba_hex(n as u32, default[3])),
        Value::String(s) => {
            let raw = s.to_str()?;
            let hex = raw.trim().trim_start_matches('#');
            let parsed = match hex.len() {
                6 => u32::from_str_radix(hex, 16)
                    .map(|v| parse_rgba_hex(v, default[3]))
                    .map_err(|_| mlua::Error::runtime(format!("invalid hex color {raw:?}")))?,
                8 => {
                    let r = u8::from_str_radix(&hex[0..2], 16)
                        .map_err(|_| mlua::Error::runtime(format!("invalid hex color {raw:?}")))?;
                    let g = u8::from_str_radix(&hex[2..4], 16)
                        .map_err(|_| mlua::Error::runtime(format!("invalid hex color {raw:?}")))?;
                    let b = u8::from_str_radix(&hex[4..6], 16)
                        .map_err(|_| mlua::Error::runtime(format!("invalid hex color {raw:?}")))?;
                    let a = u8::from_str_radix(&hex[6..8], 16)
                        .map_err(|_| mlua::Error::runtime(format!("invalid hex color {raw:?}")))?;
                    [r, g, b, a]
                }
                _ => {
                    return Err(mlua::Error::runtime(format!(
                        "invalid color string {raw:?}; expected #RRGGBB or #RRGGBBAA"
                    )));
                }
            };
            Ok(parsed)
        }
        _ => Err(mlua::Error::runtime(
            "color must be an integer 0xRRGGBB or #RRGGBB string",
        )),
    }
}

fn parse_opt_color(tbl: &Table, key: &str, default_alpha: u8) -> mlua::Result<Option<[u8; 4]>> {
    let v: Value = tbl.get(key)?;
    if matches!(v, Value::Nil) {
        return Ok(None);
    }
    Ok(Some(parse_color_val(v, [0, 0, 0, default_alpha])?))
}

fn parse_xy_table(val: Value) -> mlua::Result<[f32; 2]> {
    match val {
        Value::Table(t) => {
            let x: f32 = t.get::<Option<f32>>(1)?.or(t.get("x")?).unwrap_or(0.0);
            let y: f32 = t.get::<Option<f32>>(2)?.or(t.get("y")?).unwrap_or(0.0);
            Ok([x, y])
        }
        _ => Err(mlua::Error::runtime("expected {x, y} point table")),
    }
}

fn parse_world_vec3(val: Value) -> Option<Vec3> {
    match val {
        Value::Vector(v) => Some(Vec3::new(v.x(), v.y(), v.z())),
        Value::Table(t) => {
            let x: f32 = t.get::<Option<f32>>(1).ok()?.or(t.get("x").ok()?)?;
            let y: f32 = t.get::<Option<f32>>(2).ok()?.or(t.get("y").ok()?)?;
            let z: f32 = t.get::<Option<f32>>(3).ok()?.or(t.get("z").ok()?)?;
            Some(Vec3::new(x, y, z))
        }
        _ => None,
    }
}

fn project_world(u: &CameraUniforms, p: Vec3, width: u32, height: u32) -> Option<[f32; 2]> {
    let origin = Vec3::new(u.origin[0], u.origin[1], u.origin[2]);
    let fwd = Vec3::new(u.forward[0], u.forward[1], u.forward[2]);
    let right = Vec3::new(u.horizontal[0], u.horizontal[1], u.horizontal[2]);
    let up = Vec3::new(u.vertical[0], u.vertical[1], u.vertical[2]);
    let focal = u.horizontal[3];
    let rel = p - origin;
    let z = rel.dot(fwd);
    if z <= 0.05 {
        return None;
    }
    let sx = width as f32 * 0.5 + (rel.dot(right) / z) * focal;
    let sy = height as f32 * 0.5 - (rel.dot(up) / z) * focal;
    Some([sx, sy])
}

impl UserData for LuaUi {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("width", |_, this, ()| Ok(this.width));
        methods.add_method("height", |_, this, ()| Ok(this.height));
        methods.add_method("scale", |_, this, ()| Ok(this.height as f32 / 1080.0));

        // ui:project(vec(x, y, z)) -> { x, y } or nil if behind camera
        methods.add_method("project", |lua, this, pos: Value| {
            let Some(u) = this.camera else {
                return Ok(Value::Nil);
            };
            let Some(p) = parse_world_vec3(pos) else {
                return Err(mlua::Error::runtime("ui:project expects a vec(x, y, z)"));
            };
            let Some([sx, sy]) = project_world(&u, p, this.width, this.height) else {
                return Ok(Value::Nil);
            };
            let tbl = lua.create_table()?;
            tbl.set("x", sx)?;
            tbl.set("y", sy)?;
            tbl.set(1, sx)?;
            tbl.set(2, sy)?;
            Ok(Value::Table(tbl))
        });

        // ui:panel(opts, fn() ... end)
        methods.add_method(
            "panel",
            |_, this, (opts, build_fn): (Option<Table>, Option<Function>)| {
                let mut style = PanelStyle::default();
                if let Some(t) = opts {
                    style.x = t.get("x")?;
                    style.y = t.get("y")?;
                    style.w = t.get("w")?;
                    style.h = t.get("h")?;
                    if let Some(p) = t.get::<Option<f32>>("pad")? {
                        style.pad = p.max(0.0);
                    }
                    if let Some(g) = t.get::<Option<f32>>("gap")? {
                        style.gap = g.max(0.0);
                    }
                    if let Some(dir) = t.get::<Option<String>>("dir")? {
                        style.row = dir.eq_ignore_ascii_case("row");
                    }
                    if let Some(row) = t.get::<Option<bool>>("row")? {
                        style.row = row;
                    }
                    style.bg = parse_opt_color(&t, "bg", 220)?;
                    style.border = parse_opt_color(&t, "border", 255)?;
                    if let Some(bw) = t.get::<Option<f32>>("border_width")? {
                        style.border_width = bw.max(0.0);
                    }
                    if let Some(r) = t.get::<Option<f32>>("radius")? {
                        style.radius = r.max(0.0);
                    }
                    if let Some(a) = t.get::<Option<String>>("align")? {
                        style.align = match a.to_ascii_lowercase().as_str() {
                            "center" => Align::Center,
                            "end" | "flex-end" => Align::End,
                            "stretch" => Align::Stretch,
                            _ => Align::Start,
                        };
                    }
                    if let Some(j) = t.get::<Option<String>>("justify")? {
                        style.justify = match j.to_ascii_lowercase().as_str() {
                            "center" => Justify::Center,
                            "end" | "flex-end" => Justify::End,
                            "space-between" | "between" => Justify::SpaceBetween,
                            "space-around" | "around" => Justify::SpaceAround,
                            _ => Justify::Start,
                        };
                    }
                }
                let children = if let Some(f) = build_fn {
                    this.stack.borrow_mut().push(Vec::new());
                    let res = f.call::<()>(());
                    let kids = this.stack.borrow_mut().pop().unwrap_or_default();
                    res?;
                    kids
                } else {
                    Vec::new()
                };
                this.push_node(OverlayNode::Panel { style, children });
                Ok(())
            },
        );

        // ui:text(str, opts?)
        methods.add_method(
            "text",
            |_, this, (content, opts): (String, Option<Table>)| {
                let mut style = TextStyle::default();
                let mut font = None;
                let mut x = None;
                let mut y = None;
                let mut w = None;
                if let Some(t) = opts {
                    font = t.get("font")?;
                    x = t.get("x")?;
                    y = t.get("y")?;
                    w = t.get("w")?;
                    if let Some(s) = t.get::<Option<f32>>("size")? {
                        style.size = s.clamp(6.0, 512.0);
                    }
                    if let Some(lh) = t.get::<Option<f32>>("line_height")? {
                        style.line_height = lh.clamp(0.8, 4.0);
                    }
                    if let Some(mw) = t.get::<Option<f32>>("max_width")? {
                        style.max_width = Some(mw.max(1.0));
                    }
                    if let Some(c) = parse_opt_color(&t, "color", 255)? {
                        style.color = c;
                    }
                    if let Some(oc) = parse_opt_color(&t, "outline", 255)? {
                        style.outline_color = Some(oc);
                        style.outline_px = t.get::<Option<f32>>("outline_px")?.unwrap_or(2.0);
                    }
                    if let Some(sc) = parse_opt_color(&t, "shadow", 170)? {
                        style.shadow_color = Some(sc);
                    }
                    if let Some(b) = t.get::<Option<bool>>("bold")? {
                        style.bold = b;
                    }
                    if let Some(wt) = t.get::<Option<String>>("weight")? {
                        style.bold = wt.eq_ignore_ascii_case("bold");
                    }
                    if let Some(a) = t.get::<Option<String>>("align")? {
                        style.align = match a.to_ascii_lowercase().as_str() {
                            "center" => TextAlign::Center,
                            "right" | "end" => TextAlign::Right,
                            _ => TextAlign::Left,
                        };
                    }
                    if let Some(hw) = t.get::<Option<usize>>("highlight_word")? {
                        style.highlight_word = hw.checked_sub(1); // 1-based in Luau
                    }
                    if let Some(hc) = parse_opt_color(&t, "highlight_color", 255)? {
                        style.highlight_color = hc;
                    }
                }
                this.push_node(OverlayNode::Text {
                    content,
                    font,
                    style,
                    x,
                    y,
                    w,
                });
                Ok(())
            },
        );

        // ui:svg(path_or_markup, opts?)
        methods.add_method("svg", |_, this, (source, opts): (String, Option<Table>)| {
            let mut x = None;
            let mut y = None;
            let mut w = 128.0f32;
            let mut h = 128.0f32;
            let mut tint = None;
            if let Some(t) = opts {
                x = t.get("x")?;
                y = t.get("y")?;
                if let Some(v) = t.get::<Option<f32>>("w")? {
                    w = v.max(1.0);
                }
                if let Some(v) = t.get::<Option<f32>>("h")? {
                    h = v.max(1.0);
                }
                tint = parse_opt_color(&t, "tint", 255)?;
            }
            this.push_node(OverlayNode::Svg {
                source,
                x,
                y,
                w,
                h,
                tint,
            });
            Ok(())
        });

        // ui:image(path, opts?)
        methods.add_method("image", |_, this, (path, opts): (String, Option<Table>)| {
            let mut x = None;
            let mut y = None;
            let mut w = 160.0f32;
            let mut h = 90.0f32;
            let mut opacity = 1.0f32;
            if let Some(t) = opts {
                x = t.get("x")?;
                y = t.get("y")?;
                if let Some(v) = t.get::<Option<f32>>("w")? {
                    w = v.max(1.0);
                }
                if let Some(v) = t.get::<Option<f32>>("h")? {
                    h = v.max(1.0);
                }
                if let Some(v) = t.get::<Option<f32>>("opacity")? {
                    opacity = v.clamp(0.0, 1.0);
                }
            }
            this.push_node(OverlayNode::Image {
                path,
                x,
                y,
                w,
                h,
                opacity,
            });
            Ok(())
        });

        // ui:video(path, opts?) — sandboxed PiP / b-roll video layer (O(1) seek, zero FD leaks)
        methods.add_method("video", |_, this, (path, opts): (String, Option<Table>)| {
            let mut x = None;
            let mut y = None;
            let mut w = 320.0f32;
            let mut h = 180.0f32;
            let mut time_override = None;
            let mut trim_start_sec = 0.0f64;
            let mut duration_sec = None;
            let mut loop_clip = false;
            let mut playback_rate = 1.0f64;
            let mut fit_cover = true;
            let mut fit_stretch = false;
            let mut radius = 0.0f32;
            let mut opacity = 1.0f32;
            if let Some(t) = opts {
                x = t.get("x")?;
                y = t.get("y")?;
                if let Some(v) = t.get::<Option<f32>>("w")? {
                    w = v.max(2.0);
                }
                if let Some(v) = t.get::<Option<f32>>("h")? {
                    h = v.max(2.0);
                }
                time_override = t.get("time")?;
                if let Some(v) = t.get::<Option<f64>>("trim_start")? {
                    trim_start_sec = v.max(0.0);
                }
                duration_sec = t.get("duration")?;
                if let Some(v) = t.get::<Option<bool>>("loop")? {
                    loop_clip = v;
                }
                if let Some(v) = t.get::<Option<f64>>("playback_rate")? {
                    playback_rate = v.clamp(0.05, 16.0);
                }
                if let Some(fit) = t.get::<Option<String>>("fit")? {
                    match fit.trim().to_ascii_lowercase().as_str() {
                        "contain" => {
                            fit_cover = false;
                            fit_stretch = false;
                        }
                        "stretch" | "fill" => {
                            fit_cover = false;
                            fit_stretch = true;
                        }
                        _ => {
                            fit_cover = true;
                            fit_stretch = false;
                        }
                    }
                }
                if let Some(v) = t.get::<Option<f32>>("radius")? {
                    radius = v.max(0.0);
                }
                if let Some(v) = t.get::<Option<f32>>("opacity")? {
                    opacity = v.clamp(0.0, 1.0);
                }
            }
            this.push_node(OverlayNode::Video {
                path,
                x,
                y,
                w,
                h,
                time_override,
                trim_start_sec,
                duration_sec,
                loop_clip,
                playback_rate,
                fit_cover,
                fit_stretch,
                radius,
                opacity,
            });
            Ok(())
        });

        // ui:subtitles(path, opts?)
        methods.add_method(
            "subtitles",
            |_, this, (path, opts): (String, Option<Table>)| {
                let mut font = None;
                let mut size = (this.height as f32 * 0.044).clamp(18.0, 56.0);
                let mut y_ratio = 0.88f32;
                let mut color = [255, 255, 255, 255];
                let mut active_color = [255, 210, 64, 255];
                let mut bg_color = None;
                let mut mode = SubtitleStyleMode::Karaoke;
                if let Some(t) = opts {
                    font = t.get("font")?;
                    if let Some(s) = t.get::<Option<f32>>("size")? {
                        size = s.clamp(10.0, 200.0);
                    }
                    if let Some(yr) = t.get::<Option<f32>>("y")? {
                        y_ratio = if yr > 1.5 {
                            (yr / this.height.max(1) as f32).clamp(0.05, 0.95)
                        } else {
                            yr.clamp(0.05, 0.95)
                        };
                    }
                    if let Some(c) = parse_opt_color(&t, "color", 255)? {
                        color = c;
                    }
                    if let Some(ac) = parse_opt_color(&t, "active_color", 255)? {
                        active_color = ac;
                    }
                    bg_color = parse_opt_color(&t, "bg", 200)?;
                    if let Some(st) = t.get::<Option<String>>("style")? {
                        mode = match st.to_ascii_lowercase().as_str() {
                            "line" => SubtitleStyleMode::Line,
                            "box" => SubtitleStyleMode::Box,
                            _ => SubtitleStyleMode::Karaoke,
                        };
                    }
                }
                this.push_node(OverlayNode::Subtitles {
                    path,
                    font,
                    size,
                    y_ratio,
                    color,
                    active_color,
                    bg_color,
                    mode,
                });
                Ok(())
            },
        );

        // ui:progress(value, opts?)
        methods.add_method(
            "progress",
            |_, this, (value, opts): (f32, Option<Table>)| {
                let mut x = None;
                let mut y = None;
                let mut w = this.width as f32 * 0.4;
                let mut h = 10.0f32;
                let mut fg = [255, 110, 48, 255];
                let mut bg = [255, 255, 255, 70];
                let mut radius = 5.0f32;
                if let Some(t) = opts {
                    x = t.get("x")?;
                    y = t.get("y")?;
                    if let Some(v) = t.get::<Option<f32>>("w")? {
                        w = v.max(2.0);
                    }
                    if let Some(v) = t.get::<Option<f32>>("h")? {
                        h = v.max(2.0);
                    }
                    if let Some(v) = t.get::<Option<f32>>("radius")? {
                        radius = v.max(0.0);
                    }
                    if let Some(c) = parse_opt_color(&t, "fg", 255)? {
                        fg = c;
                    }
                    if let Some(c) = parse_opt_color(&t, "bg", 90)? {
                        bg = c;
                    }
                }
                this.push_node(OverlayNode::Progress {
                    value,
                    x,
                    y,
                    w,
                    h,
                    fg,
                    bg,
                    radius,
                });
                Ok(())
            },
        );

        // ui:bar_chart(items, opts?)
        methods.add_method(
            "bar_chart",
            |_, this, (items_tbl, opts): (Table, Option<Table>)| {
                let mut items = Vec::new();
                for entry in items_tbl.sequence_values::<Table>() {
                    let e = entry?;
                    let label: String = e.get::<Option<String>>("label")?.unwrap_or_default();
                    let value: f32 = e.get::<Option<f32>>("value")?.unwrap_or(0.0);
                    let color = parse_opt_color(&e, "color", 255)?.unwrap_or([88, 176, 255, 255]);
                    items.push(BarChartItem {
                        label,
                        value,
                        color,
                    });
                }
                let mut x = None;
                let mut y = None;
                let mut w = 420.0f32;
                let mut h = 220.0f32;
                let mut font = None;
                let mut label_color = [235, 240, 248, 255];
                if let Some(t) = opts {
                    x = t.get("x")?;
                    y = t.get("y")?;
                    font = t.get("font")?;
                    if let Some(v) = t.get::<Option<f32>>("w")? {
                        w = v.max(20.0);
                    }
                    if let Some(v) = t.get::<Option<f32>>("h")? {
                        h = v.max(20.0);
                    }
                    if let Some(c) = parse_opt_color(&t, "label_color", 255)? {
                        label_color = c;
                    }
                }
                this.push_node(OverlayNode::BarChart {
                    items,
                    x,
                    y,
                    w,
                    h,
                    font,
                    label_color,
                });
                Ok(())
            },
        );

        // ui:callout(label, target_vec3_or_xy, label_xy?, opts?)
        methods.add_method(
            "callout",
            |_,
             this,
             (label, target_val, label_val, opts): (
                String,
                Value,
                Option<Value>,
                Option<Table>,
            )| {
                let target = if let Some(wp) = parse_world_vec3(target_val.clone()) {
                    let Some(u) = this.camera else {
                        return Ok(());
                    };
                    let Some(pt) = project_world(&u, wp, this.width, this.height) else {
                        return Ok(());
                    };
                    pt
                } else {
                    parse_xy_table(target_val)?
                };
                let label_pos = match label_val {
                    Some(v) => parse_xy_table(v)?,
                    None => [target[0] + 110.0, target[1] - 70.0],
                };
                let mut color = [255, 110, 48, 255];
                let mut bg = [18, 22, 30, 220];
                let mut font = None;
                let mut size = 20.0f32;
                if let Some(t) = opts {
                    font = t.get("font")?;
                    if let Some(s) = t.get::<Option<f32>>("size")? {
                        size = s.clamp(10.0, 96.0);
                    }
                    if let Some(c) = parse_opt_color(&t, "color", 255)? {
                        color = c;
                    }
                    if let Some(b) = parse_opt_color(&t, "bg", 220)? {
                        bg = b;
                    }
                }
                this.push_node(OverlayNode::Callout {
                    label,
                    target,
                    label_pos,
                    color,
                    bg,
                    font,
                    size,
                });
                Ok(())
            },
        );
    }
}

/// Register ready-made Luau UI component helpers (`title_card`, `lower_third`, `caption_bar`, `counter`).
pub fn register_overlay_helpers(lua: &Lua) -> mlua::Result<()> {
    lua.load(
        r#"
function title_card(ui, title, subtitle, opts)
    opts = opts or {}
    local w = ui:width()
    local h = ui:height()
    ui:panel({
        x = 0, y = 0, w = w, h = h,
        align = "center", justify = "center", gap = 14,
        bg = opts.bg or 0xB80E1218,
    }, function()
        ui:text(title, {
            size = opts.size or math.floor(h * 0.085),
            color = opts.color or 0xFFFFFF,
            align = "center",
            bold = true,
            shadow = 0xAA000000,
        })
        if subtitle and subtitle ~= "" then
            ui:text(subtitle, {
                size = opts.subtitle_size or math.floor(h * 0.036),
                color = opts.subtitle_color or 0xCBD5E1,
                align = "center",
            })
        end
    end)
end

function lower_third(ui, name, role, opts)
    opts = opts or {}
    local h = ui:height()
    local x = opts.x or math.floor(ui:width() * 0.045)
    local y = opts.y or math.floor(h * 0.78)
    ui:panel({
        x = x, y = y, pad = 16, gap = 4, radius = 8,
        bg = opts.bg or 0xCC111827,
        border = opts.accent or 0xFFFF511B,
        border_width = 2,
    }, function()
        ui:text(name, {
            size = opts.size or math.floor(h * 0.036),
            color = 0xFFFFFF,
            bold = true,
        })
        if role and role ~= "" then
            ui:text(role, {
                size = opts.role_size or math.floor(h * 0.024),
                color = opts.accent or 0xFF9E64,
            })
        end
    end)
end

function caption_bar(ui, text, opts)
    opts = opts or {}
    local w = ui:width()
    local h = ui:height()
    ui:panel({
        x = math.floor(w * 0.08),
        y = opts.y or math.floor(h * 0.84),
        w = math.floor(w * 0.84),
        pad = 14, radius = 8,
        bg = opts.bg or 0xC80E1218,
        align = "center",
    }, function()
        ui:text(text, {
            size = opts.size or math.floor(h * 0.034),
            color = opts.color or 0xFFFFFF,
            align = "center",
            bold = true,
        })
    end)
end

function counter(from_val, to_val, u, decimals)
    local v = from_val + (to_val - from_val) * math.max(0, math.min(1, u))
    if decimals and decimals > 0 then
        return string.format("%." .. decimals .. "f", v)
    end
    return string.format("%d", math.floor(v + 0.5))
end
"#,
    )
    .set_name("overlay_helpers")
    .exec()
}
