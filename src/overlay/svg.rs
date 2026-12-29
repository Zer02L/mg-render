//! Lightweight pure-Rust SVG subset renderer built on `roxmltree` + `tiny-skia`.
//! Supports `<svg>`, `<g>`, `<rect>`, `<circle>`, `<ellipse>`, `<line>`, `<polyline>`,
//! `<polygon>`, `<path>` (M/L/H/V/C/S/Q/T/Z), transforms, fills, strokes, and opacity.

use anyhow::{Context, Result, bail};
use roxmltree::{Document, Node};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut, Stroke, Transform,
};

#[derive(Clone, Debug)]
struct SvgStyle {
    fill: Option<[u8; 4]>,
    stroke: Option<[u8; 4]>,
    stroke_width: f32,
    opacity: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
    fill_rule: FillRule,
    line_cap: LineCap,
    line_join: LineJoin,
}

impl Default for SvgStyle {
    fn default() -> Self {
        Self {
            fill: Some([0, 0, 0, 255]),
            stroke: None,
            stroke_width: 1.0,
            opacity: 1.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            fill_rule: FillRule::Winding,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
        }
    }
}

pub fn render_svg_to_pixmap(
    svg: &str,
    width: u32,
    height: u32,
    tint: Option<[u8; 4]>,
) -> Result<Pixmap> {
    let w = width.clamp(1, 4096);
    let h = height.clamp(1, 4096);
    let doc = Document::parse(svg).with_context(|| "failed to parse SVG XML")?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        bail!(
            "SVG root element must be <svg>, got <{}>",
            root.tag_name().name()
        );
    }

    let (vx, vy, vw, vh) = parse_view_box(root, w as f32, h as f32);
    let scale = (w as f32 / vw.max(1e-3)).min(h as f32 / vh.max(1e-3));
    let ox = (w as f32 - vw * scale) * 0.5 - vx * scale;
    let oy = (h as f32 - vh * scale) * 0.5 - vy * scale;
    let base_tx = Transform::from_row(scale, 0.0, 0.0, scale, ox, oy);

    let mut pixmap =
        Pixmap::new(w, h).ok_or_else(|| anyhow::anyhow!("failed to allocate SVG pixmap"))?;
    let mut pm = pixmap.as_mut();
    let style = apply_style(&SvgStyle::default(), root, tint);
    render_children(&mut pm, root, base_tx, &style, tint, 0);
    Ok(pixmap)
}

fn parse_view_box(root: Node<'_, '_>, def_w: f32, def_h: f32) -> (f32, f32, f32, f32) {
    if let Some(vb) = root.attribute("viewBox") {
        let nums = parse_numbers(vb);
        if nums.len() >= 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            return (nums[0], nums[1], nums[2], nums[3]);
        }
    }
    let w = root
        .attribute("width")
        .and_then(parse_len)
        .filter(|v| *v > 0.0)
        .unwrap_or(def_w);
    let h = root
        .attribute("height")
        .and_then(parse_len)
        .filter(|v| *v > 0.0)
        .unwrap_or(def_h);
    (0.0, 0.0, w, h)
}

fn parse_len(s: &str) -> Option<f32> {
    let trimmed = s
        .trim()
        .trim_end_matches("px")
        .trim_end_matches("pt")
        .trim();
    trimmed.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_color(s: &str) -> Option<Option<[u8; 4]>> {
    let t = s.trim().to_ascii_lowercase();
    if t == "none" || t == "transparent" {
        return Some(None);
    }
    if t == "currentcolor" {
        return Some(Some([255, 255, 255, 255]));
    }
    if let Some(hex) = t.strip_prefix('#') {
        let rgba = match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                [r, g, b, 255]
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                [r, g, b, 255]
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                [r, g, b, a]
            }
            _ => return None,
        };
        return Some(Some(rgba));
    }
    if let Some(inner) = t.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')) {
        let n = parse_numbers(inner);
        if n.len() >= 3 {
            return Some(Some([
                n[0].clamp(0.0, 255.0) as u8,
                n[1].clamp(0.0, 255.0) as u8,
                n[2].clamp(0.0, 255.0) as u8,
                255,
            ]));
        }
    }
    let named = match t.as_str() {
        "black" => [0, 0, 0, 255],
        "white" => [255, 255, 255, 255],
        "red" => [255, 0, 0, 255],
        "green" => [0, 128, 0, 255],
        "blue" => [0, 0, 255, 255],
        "yellow" => [255, 255, 0, 255],
        "orange" => [255, 165, 0, 255],
        "cyan" | "aqua" => [0, 255, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255, 255],
        "gray" | "grey" => [128, 128, 128, 255],
        _ => return None,
    };
    Some(Some(named))
}

fn apply_style(parent: &SvgStyle, node: Node<'_, '_>, tint: Option<[u8; 4]>) -> SvgStyle {
    let mut s = parent.clone();
    let mut apply_kv = |k: &str, v: &str| match k.trim() {
        "fill" => {
            if let Some(c) = parse_color(v) {
                s.fill = c.map(|col| tint.unwrap_or(col));
            }
        }
        "stroke" => {
            if let Some(c) = parse_color(v) {
                s.stroke = c.map(|col| tint.unwrap_or(col));
            }
        }
        "stroke-width" => {
            if let Some(n) = parse_len(v) {
                s.stroke_width = n.max(0.0);
            }
        }
        "opacity" => {
            if let Ok(n) = v.trim().parse::<f32>() {
                s.opacity *= n.clamp(0.0, 1.0);
            }
        }
        "fill-opacity" => {
            if let Ok(n) = v.trim().parse::<f32>() {
                s.fill_opacity *= n.clamp(0.0, 1.0);
            }
        }
        "stroke-opacity" => {
            if let Ok(n) = v.trim().parse::<f32>() {
                s.stroke_opacity *= n.clamp(0.0, 1.0);
            }
        }
        "fill-rule" => {
            if v.trim().eq_ignore_ascii_case("evenodd") {
                s.fill_rule = FillRule::EvenOdd;
            } else {
                s.fill_rule = FillRule::Winding;
            }
        }
        "stroke-linecap" => {
            s.line_cap = match v.trim() {
                "round" => LineCap::Round,
                "square" => LineCap::Square,
                _ => LineCap::Butt,
            };
        }
        "stroke-linejoin" => {
            s.line_join = match v.trim() {
                "round" => LineJoin::Round,
                "bevel" => LineJoin::Bevel,
                _ => LineJoin::Miter,
            };
        }
        _ => {}
    };

    for attr in node.attributes() {
        if attr.name() == "style" {
            for decl in attr.value().split(';') {
                if let Some((k, v)) = decl.split_once(':') {
                    apply_kv(k, v);
                }
            }
        } else {
            apply_kv(attr.name(), attr.value());
        }
    }
    s
}

fn parse_transform(s: &str) -> Transform {
    let mut tx = Transform::identity();
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open + 1..].find(')') else {
            break;
        };
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let args = parse_numbers(&rest[open + 1..open + 1 + close]);
        let step = match name {
            "translate" => {
                let dx = args.first().copied().unwrap_or(0.0);
                let dy = args.get(1).copied().unwrap_or(0.0);
                Transform::from_translate(dx, dy)
            }
            "scale" => {
                let sx = args.first().copied().unwrap_or(1.0);
                let sy = args.get(1).copied().unwrap_or(sx);
                Transform::from_scale(sx, sy)
            }
            "rotate" => {
                let deg = args.first().copied().unwrap_or(0.0);
                if args.len() >= 3 {
                    Transform::from_rotate_at(deg, args[1], args[2])
                } else {
                    Transform::from_rotate(deg)
                }
            }
            "matrix" if args.len() >= 6 => {
                Transform::from_row(args[0], args[1], args[2], args[3], args[4], args[5])
            }
            _ => Transform::identity(),
        };
        tx = tx.pre_concat(step);
        rest = &rest[open + 1 + close + 1..];
    }
    tx
}

fn paint_path(pm: &mut PixmapMut<'_>, path: &Path, tx: Transform, style: &SvgStyle) {
    if let Some(col) = style.fill {
        let a = ((col[3] as f32 / 255.0) * style.opacity * style.fill_opacity).clamp(0.0, 1.0);
        if a > 0.001 {
            let mut paint = Paint::default();
            paint.set_color_rgba8(col[0], col[1], col[2], (a * 255.0 + 0.5) as u8);
            paint.anti_alias = true;
            pm.fill_path(path, &paint, style.fill_rule, tx, None);
        }
    }
    if let Some(col) = style.stroke
        && style.stroke_width > 0.0
    {
        let a = ((col[3] as f32 / 255.0) * style.opacity * style.stroke_opacity).clamp(0.0, 1.0);
        if a > 0.001 {
            let mut paint = Paint::default();
            paint.set_color_rgba8(col[0], col[1], col[2], (a * 255.0 + 0.5) as u8);
            paint.anti_alias = true;
            let stroke = Stroke {
                width: style.stroke_width,
                line_cap: style.line_cap,
                line_join: style.line_join,
                ..Stroke::default()
            };
            pm.stroke_path(path, &paint, &stroke, tx, None);
        }
    }
}

fn render_children(
    pm: &mut PixmapMut<'_>,
    parent: Node<'_, '_>,
    parent_tx: Transform,
    parent_style: &SvgStyle,
    tint: Option<[u8; 4]>,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    for node in parent.children().filter(Node::is_element) {
        let tag = node.tag_name().name();
        if matches!(
            tag,
            "defs" | "metadata" | "title" | "desc" | "clipPath" | "style"
        ) {
            continue;
        }
        let tx = node
            .attribute("transform")
            .map(|t| parent_tx.pre_concat(parse_transform(t)))
            .unwrap_or(parent_tx);
        let style = apply_style(parent_style, node, tint);
        match tag {
            "g" | "svg" => render_children(pm, node, tx, &style, tint, depth + 1),
            "rect" => {
                let x = attr_f32(node, "x", 0.0);
                let y = attr_f32(node, "y", 0.0);
                let w = attr_f32(node, "width", 0.0);
                let h = attr_f32(node, "height", 0.0);
                let rx = attr_f32(node, "rx", 0.0);
                let ry = attr_f32(node, "ry", rx);
                if let Some(p) = build_rounded_rect(x, y, w, h, rx.max(ry)) {
                    paint_path(pm, &p, tx, &style);
                }
            }
            "circle" => {
                let cx = attr_f32(node, "cx", 0.0);
                let cy = attr_f32(node, "cy", 0.0);
                let r = attr_f32(node, "r", 0.0);
                if r > 0.0
                    && let Some(p) = PathBuilder::from_circle(cx, cy, r)
                {
                    paint_path(pm, &p, tx, &style);
                }
            }
            "ellipse" => {
                let cx = attr_f32(node, "cx", 0.0);
                let cy = attr_f32(node, "cy", 0.0);
                let rx = attr_f32(node, "rx", 0.0);
                let ry = attr_f32(node, "ry", 0.0);
                if rx > 0.0
                    && ry > 0.0
                    && let Some(rect) =
                        tiny_skia::Rect::from_ltrb(cx - rx, cy - ry, cx + rx, cy + ry)
                    && let Some(p) = PathBuilder::from_oval(rect)
                {
                    paint_path(pm, &p, tx, &style);
                }
            }
            "line" => {
                let mut pb = PathBuilder::new();
                pb.move_to(attr_f32(node, "x1", 0.0), attr_f32(node, "y1", 0.0));
                pb.line_to(attr_f32(node, "x2", 0.0), attr_f32(node, "y2", 0.0));
                if let Some(p) = pb.finish() {
                    paint_path(pm, &p, tx, &style);
                }
            }
            "polyline" | "polygon" => {
                if let Some(pts) = node.attribute("points") {
                    let nums = parse_numbers(pts);
                    if nums.len() >= 4 {
                        let mut pb = PathBuilder::new();
                        pb.move_to(nums[0], nums[1]);
                        for pair in nums[2..].as_chunks::<2>().0 {
                            pb.line_to(pair[0], pair[1]);
                        }
                        if tag == "polygon" {
                            pb.close();
                        }
                        if let Some(p) = pb.finish() {
                            paint_path(pm, &p, tx, &style);
                        }
                    }
                }
            }
            "path" => {
                if let Some(d) = node.attribute("d")
                    && let Some(p) = parse_svg_path(d)
                {
                    paint_path(pm, &p, tx, &style);
                }
            }
            _ => {}
        }
    }
}

fn attr_f32(node: Node<'_, '_>, name: &str, default: f32) -> f32 {
    node.attribute(name).and_then(parse_len).unwrap_or(default)
}

pub fn build_rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = r.max(0.0).min(w * 0.5).min(h * 0.5);
    if r <= 0.01 {
        let rect = tiny_skia::Rect::from_xywh(x, y, w, h)?;
        return Some(PathBuilder::from_rect(rect));
    }
    const K: f32 = 0.552_284_8;
    let c = r * K;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + c, y, x + w, y + r - c, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + c, x + w - r + c, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - c, y + h, x, y + h - r + c, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - c, x + r - c, y, x + r, y);
    pb.close();
    pb.finish()
}

fn parse_numbers(s: &str) -> Vec<f32> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        if bytes[i] == b'-' || bytes[i] == b'+' {
            i += 1;
        }
        let mut saw_dot = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                i += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                i += 1;
            } else if (b == b'e' || b == b'E') && i > start {
                i += 1;
                if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
                    i += 1;
                }
            } else {
                break;
            }
        }
        if i > start
            && let Ok(n) = s[start..i].parse::<f32>()
            && n.is_finite()
        {
            out.push(n);
        } else if i == start {
            i += 1;
        }
    }
    out
}

fn next_num(bytes: &[u8], i: &mut usize, s: &str) -> Option<f32> {
    while *i < bytes.len() && (bytes[*i].is_ascii_whitespace() || bytes[*i] == b',') {
        *i += 1;
    }
    if *i >= bytes.len() {
        return None;
    }
    let b0 = bytes[*i];
    if b0.is_ascii_alphabetic() {
        return None;
    }
    let start = *i;
    if b0 == b'-' || b0 == b'+' {
        *i += 1;
    }
    let mut saw_dot = false;
    while *i < bytes.len() {
        let b = bytes[*i];
        if b.is_ascii_digit() {
            *i += 1;
        } else if b == b'.' && !saw_dot {
            saw_dot = true;
            *i += 1;
        } else if (b == b'e' || b == b'E') && *i > start {
            *i += 1;
            if *i < bytes.len() && (bytes[*i] == b'-' || bytes[*i] == b'+') {
                *i += 1;
            }
        } else {
            break;
        }
    }
    s[start..*i].parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_svg_path(d: &str) -> Option<Path> {
    let bytes = d.as_bytes();
    let mut i = 0;
    let mut pb = PathBuilder::new();
    let mut cmd = 0u8;
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    let mut sx = 0.0f32;
    let mut sy = 0.0f32;
    let mut last_ctrl = (0.0f32, 0.0f32);
    let mut last_cmd = 0u8;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            cmd = bytes[i];
            i += 1;
        }
        match cmd {
            b'M' | b'm' => {
                let Some(x) = next_num(bytes, &mut i, d) else {
                    break;
                };
                let Some(y) = next_num(bytes, &mut i, d) else {
                    break;
                };
                if cmd == b'm' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                pb.move_to(cx, cy);
                sx = cx;
                sy = cy;
                last_cmd = cmd;
                cmd = if cmd == b'm' { b'l' } else { b'L' };
            }
            b'L' | b'l' => {
                let Some(x) = next_num(bytes, &mut i, d) else {
                    break;
                };
                let Some(y) = next_num(bytes, &mut i, d) else {
                    break;
                };
                if cmd == b'l' {
                    cx += x;
                    cy += y;
                } else {
                    cx = x;
                    cy = y;
                }
                pb.line_to(cx, cy);
                last_cmd = cmd;
            }
            b'H' | b'h' => {
                let Some(x) = next_num(bytes, &mut i, d) else {
                    break;
                };
                cx = if cmd == b'h' { cx + x } else { x };
                pb.line_to(cx, cy);
                last_cmd = cmd;
            }
            b'V' | b'v' => {
                let Some(y) = next_num(bytes, &mut i, d) else {
                    break;
                };
                cy = if cmd == b'v' { cy + y } else { y };
                pb.line_to(cx, cy);
                last_cmd = cmd;
            }
            b'C' | b'c' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                ) else {
                    break;
                };
                let (bx, by) = if cmd == b'c' { (cx, cy) } else { (0.0, 0.0) };
                pb.cubic_to(bx + x1, by + y1, bx + x2, by + y2, bx + x, by + y);
                last_ctrl = (bx + x2, by + y2);
                cx = bx + x;
                cy = by + y;
                last_cmd = cmd;
            }
            b'S' | b's' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) = (
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                ) else {
                    break;
                };
                let (x1, y1) = if matches!(last_cmd, b'C' | b'c' | b'S' | b's') {
                    (2.0 * cx - last_ctrl.0, 2.0 * cy - last_ctrl.1)
                } else {
                    (cx, cy)
                };
                let (bx, by) = if cmd == b's' { (cx, cy) } else { (0.0, 0.0) };
                pb.cubic_to(x1, y1, bx + x2, by + y2, bx + x, by + y);
                last_ctrl = (bx + x2, by + y2);
                cx = bx + x;
                cy = by + y;
                last_cmd = cmd;
            }
            b'Q' | b'q' => {
                let (Some(x1), Some(y1), Some(x), Some(y)) = (
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                ) else {
                    break;
                };
                let (bx, by) = if cmd == b'q' { (cx, cy) } else { (0.0, 0.0) };
                pb.quad_to(bx + x1, by + y1, bx + x, by + y);
                last_ctrl = (bx + x1, by + y1);
                cx = bx + x;
                cy = by + y;
                last_cmd = cmd;
            }
            b'T' | b't' => {
                let (Some(x), Some(y)) = (next_num(bytes, &mut i, d), next_num(bytes, &mut i, d))
                else {
                    break;
                };
                let (x1, y1) = if matches!(last_cmd, b'Q' | b'q' | b'T' | b't') {
                    (2.0 * cx - last_ctrl.0, 2.0 * cy - last_ctrl.1)
                } else {
                    (cx, cy)
                };
                let (bx, by) = if cmd == b't' { (cx, cy) } else { (0.0, 0.0) };
                pb.quad_to(x1, y1, bx + x, by + y);
                last_ctrl = (x1, y1);
                cx = bx + x;
                cy = by + y;
                last_cmd = cmd;
            }
            b'Z' | b'z' => {
                pb.close();
                cx = sx;
                cy = sy;
                last_cmd = cmd;
                cmd = 0;
            }
            _ => break,
        }
    }
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_basic_svg_with_path_and_rect() {
        let svg = r##"<svg viewBox="0 0 100 100">
            <rect x="10" y="10" width="80" height="80" rx="12" fill="#224488"/>
            <path d="M25 50 L45 70 L75 30" fill="none" stroke="#ffffff" stroke-width="8" stroke-linecap="round"/>
        </svg>"##;
        let pm = render_svg_to_pixmap(svg, 64, 64, None).unwrap();
        let nonzero = pm
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .count();
        assert!(nonzero > 1000, "SVG should paint pixels (got {nonzero})");
    }
}
