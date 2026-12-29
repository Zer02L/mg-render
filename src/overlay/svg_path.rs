//! SVG numeric list tokenizer, path `d` command parser, and elliptical arc converter.

use tiny_skia::{Path, PathBuilder};

pub(super) fn parse_numbers(s: &str) -> Vec<f32> {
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

pub(super) fn parse_svg_path(d: &str) -> Option<Path> {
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
            b'A' | b'a' => {
                let (
                    Some(rx),
                    Some(ry),
                    Some(x_rot),
                    Some(large_arc),
                    Some(sweep),
                    Some(x),
                    Some(y),
                ) = (
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                    next_num(bytes, &mut i, d),
                )
                else {
                    break;
                };
                let (ex, ey) = if cmd == b'a' {
                    (cx + x, cy + y)
                } else {
                    (x, y)
                };
                append_svg_arc(
                    &mut pb,
                    cx,
                    cy,
                    rx,
                    ry,
                    x_rot,
                    large_arc != 0.0,
                    sweep != 0.0,
                    ex,
                    ey,
                );
                cx = ex;
                cy = ey;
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

/// Convert an SVG elliptical arc `(x1,y1) -> (x2,y2)` into cubic Bézier segments per SVG spec F.6.5.
#[allow(
    clippy::too_many_arguments,
    reason = "SVG arc parametrization follows W3C spec F.6.5 signature"
)]
fn append_svg_arc(
    pb: &mut PathBuilder,
    x1: f32,
    y1: f32,
    rx_in: f32,
    ry_in: f32,
    x_rot_deg: f32,
    large_arc: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
) {
    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx < 1e-5 || ry < 1e-5 || ((x1 - x2).abs() < 1e-5 && (y1 - y2).abs() < 1e-5) {
        pb.line_to(x2, y2);
        return;
    }
    let phi = x_rot_deg.to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx = (x1 - x2) * 0.5;
    let dy = (y1 - y2) * 0.5;
    let x1p = cos_p * dx + sin_p * dy;
    let y1p = -sin_p * dx + cos_p * dy;

    let lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lam > 1.0 {
        let s = lam.sqrt();
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-8);
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * (num / den).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);
    let cx = cos_p * cxp - sin_p * cyp + (x1 + x2) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (y1 + y2) * 0.5;

    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let cross = ux * vy - uy * vx;
        let dot = ux * vx + uy * vy;
        cross.atan2(dot)
    };
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = angle(1.0, 0.0, ux, uy);
    let mut dtheta = angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f32::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f32::consts::TAU;
    }
    let segs = (dtheta.abs() / std::f32::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let step = dtheta / segs as f32;
    let alpha = (4.0 / 3.0) * (step * 0.25).tan();
    let map_pt = |t: f32| -> (f32, f32) {
        let (st, ct) = t.sin_cos();
        (
            cx + cos_p * rx * ct - sin_p * ry * st,
            cy + sin_p * rx * ct + cos_p * ry * st,
        )
    };
    let map_dir = |t: f32| -> (f32, f32) {
        let (st, ct) = t.sin_cos();
        (
            -cos_p * rx * st - sin_p * ry * ct,
            -sin_p * rx * st + cos_p * ry * ct,
        )
    };
    let mut t0 = theta1;
    let mut p0 = (x1, y1);
    for _ in 0..segs {
        let t1 = t0 + step;
        let p1 = map_pt(t1);
        let d0 = map_dir(t0);
        let d1 = map_dir(t1);
        pb.cubic_to(
            p0.0 + alpha * d0.0,
            p0.1 + alpha * d0.1,
            p1.0 - alpha * d1.0,
            p1.1 - alpha * d1.1,
            p1.0,
            p1.1,
        );
        t0 = t1;
        p0 = p1;
    }
}
