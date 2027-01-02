use glam::Vec3;

use crate::scene::{hex_to_rgb255, smoothstep};

#[inline]
pub(crate) fn cast_shadow(p: Vec3, light: Vec3, ground_y: f32) -> Vec3 {
    let ly = light.y.max(0.001);
    let h = (p.y - ground_y).max(0.0);
    Vec3::new(
        p.x - light.x * (h / ly),
        ground_y + 0.004,
        p.z - light.z * (h / ly),
    )
}

#[inline]
fn fract(x: f32) -> f32 {
    x - x.floor()
}

#[inline]
pub(crate) fn ground_grid_factor(wp_x: f32, wp_z: f32, fw_x: f32, fw_z: f32, spacing: f32) -> f32 {
    let s1 = spacing.max(0.01);
    let dx = fw_x.max(1e-5);
    let dz = fw_z.max(1e-5);
    let g1x = (fract(wp_x / s1 - 0.5) - 0.5).abs() * s1 / dx;
    let g1z = (fract(wp_z / s1 - 0.5) - 0.5).abs() * s1 / dz;
    let l1 = 1.0 - g1x.min(g1z).min(1.0);
    let fade1 = 1.0 - smoothstep(0.15, 0.6, fw_x.max(fw_z) / s1);

    let s5 = s1 * 5.0;
    let g5x = (fract(wp_x / s5 - 0.5) - 0.5).abs() * s5 / dx;
    let g5z = (fract(wp_z / s5 - 0.5) - 0.5).abs() * s5 / dz;
    let l5 = 1.0 - g5x.min(g5z).min(1.0);
    let fade5 = 1.0 - smoothstep(0.15, 0.6, fw_x.max(fw_z) / s5);

    (l1 * fade1 * 0.22).max(l5 * fade5 * 0.38).clamp(0.0, 1.0)
}

#[inline]
pub(crate) fn matte_color(g: u32) -> [f32; 3] {
    match g {
        0 | 11 => [0.0, 0.0, 0.0],
        1 => [0.10, 0.15, 0.20],
        2 | 3 => [0.86, 0.28, 0.17],
        4..=7 => [1.0, 0.795, 0.425],
        8 => [0.16, 0.85, 0.83],
        9 => [0.18, 0.47, 0.74],
        10 | 14 => [0.51, 0.30, 0.64],
        12 => [0.32, 0.58, 0.67],
        _ => [0.94, 0.46, 0.13],
    }
}

#[inline]
pub(crate) fn matte_color_u8(g: u32) -> [u8; 4] {
    let m = matte_color(g);
    [
        (m[0] * 255.0).round() as u8,
        (m[1] * 255.0).round() as u8,
        (m[2] * 255.0).round() as u8,
        255,
    ]
}

#[inline]
pub(crate) fn shade_vertex_rgb_lit(
    base_rgb: [f32; 3],
    n: Vec3,
    sun: Vec3,
    is_ink: bool,
    sun_vis: f32,
) -> [f32; 3] {
    if is_ink {
        base_rgb
    } else {
        let s = 0.52 + 0.14 * n.y + 0.47 * n.dot(sun).max(0.0) * sun_vis;
        [
            base_rgb[0] * s + 3.0,
            base_rgb[1] * s + 5.0,
            base_rgb[2] * s + 8.0,
        ]
    }
}

/// Procedural GGX + Fresnel + analytical sky IBL matching `apply_pbr_lighting` in `preview.wgsl`.
#[inline]
#[allow(
    clippy::too_many_arguments,
    reason = "hot fragment shading helper mirrors preview.wgsl inputs"
)]
pub(crate) fn shade_pbr_rgb(
    base_rgb: [f32; 3],
    n: Vec3,
    world_pos: Vec3,
    cam_origin: Vec3,
    sun: Vec3,
    horizon: [f32; 3],
    zenith: [f32; 3],
    is_ink: bool,
    sun_vis: f32,
    pbr_flags: u32,
) -> [f32; 3] {
    if is_ink {
        return base_rgb;
    }
    let to_lin = |c: f32| (c / 255.0).clamp(0.0, 1.0).powf(2.2);
    let albedo = [
        to_lin(base_rgb[0]),
        to_lin(base_rgb[1]),
        to_lin(base_rgb[2]),
    ];
    let v = (cam_origin - world_pos).normalize_or_zero();
    let l = sun.normalize_or_zero();
    let h = (v + l).normalize_or_zero();
    let ndl = n.dot(l).max(0.0);
    let ndv = n.dot(v).max(0.001);
    let ndh = n.dot(h).max(0.0);
    let vdh = v.dot(h).max(0.0);

    let mat = crate::scene::PbrMaterial::unpack_instance_flags(pbr_flags);
    let rough = mat.roughness;
    let metallic = mat.metallic;
    let ao = mat.ao;
    let emissive = mat.emissive;
    let clearcoat = mat.clearcoat;
    let a = rough * rough;
    let a2 = a * a;
    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
    let d_ggx = a2 / (std::f32::consts::PI * denom * denom).max(1e-5);
    let k = ((rough + 1.0) * (rough + 1.0)) * 0.125;
    let g_v = ndv / (ndv * (1.0 - k) + k);
    let g_l = ndl / (ndl * (1.0 - k) + k);
    let f_pow = (1.0 - vdh).powi(5);
    let f_env_pow = (1.0 - ndv).powi(5);
    let cc_spec = if clearcoat > 0.0 {
        let cc_a2 = 0.08_f32.powi(4);
        let cc_den = ndh * ndh * (cc_a2 - 1.0) + 1.0;
        let cc_d = cc_a2 / (std::f32::consts::PI * cc_den * cc_den).max(1e-5);
        let cc_f = 0.04 + 0.96 * f_pow;
        cc_d * cc_f * clearcoat * 0.25 * ndl * sun_vis
    } else {
        0.0
    };
    let cc_env = clearcoat * (0.04 + 0.96 * f_env_pow) * 0.35 * ao;
    let sky_low = [to_lin(horizon[0]), to_lin(horizon[1]), to_lin(horizon[2])];
    let sky_high = [to_lin(zenith[0]), to_lin(zenith[1]), to_lin(zenith[2])];
    let r_vec = -v - n * (2.0 * (-v).dot(n));
    let env_t = (r_vec.y * 0.8 + 0.35).clamp(0.0, 1.0);
    let amb_t = (n.y * 0.5 + 0.5).clamp(0.0, 1.0);
    let sun_col = [1.18 * sun_vis, 1.12 * sun_vis, 1.02 * sun_vis];

    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let f0 = 0.04 + (albedo[c] - 0.04) * metallic;
        let fres = f0 + (1.0 - f0) * f_pow;
        let spec = (d_ggx * g_v * g_l * fres) / (4.0 * ndv * ndl.max(0.001)).max(0.001);
        let kd = (1.0 - fres) * (1.0 - metallic);
        let direct = (kd * albedo[c] / std::f32::consts::PI + spec) * sun_col[c] * ndl;
        let env_col = sky_low[c] * 0.85 + (sky_high[c] * 1.15 - sky_low[c] * 0.85) * env_t;
        let amb_sky = sky_low[c] * 0.38
            + (sky_high[c] * 0.58 + sky_low[c] * 0.28 - sky_low[c] * 0.38) * amb_t;
        let fres_env = f0 + ((1.0_f32 - rough).max(f0) - f0) * f_env_pow;
        let lin = (direct
            + amb_sky * albedo[c] * ao
            + env_col * (fres_env * 0.42 * ao + cc_env)
            + cc_spec
            + albedo[c] * emissive * 1.5)
            .clamp(0.0, 1.0);
        out[c] = (lin.powf(1.0 / 2.2) * 255.0).clamp(0.0, 255.0);
    }
    out
}

#[inline]
pub(crate) fn shade_vertex_rgb(base_rgb: [f32; 3], n: Vec3, sun: Vec3, is_ink: bool) -> [f32; 3] {
    shade_vertex_rgb_lit(base_rgb, n, sun, is_ink, 1.0)
}

#[inline]
pub(crate) fn shade_shadow_rgb(ground_rgb: [f32; 3], sun: Vec3, is_ink: bool) -> [f32; 3] {
    let lit = shade_vertex_rgb(ground_rgb, Vec3::Y, sun, is_ink);
    [lit[0] * 0.42, lit[1] * 0.42, lit[2] * 0.42]
}

#[inline]
fn sample_rgb_f32(buf: &[u8], w: usize, h: usize, x: isize, y: isize) -> [f32; 3] {
    let cx = x.clamp(0, w.saturating_sub(1) as isize) as usize;
    let cy = y.clamp(0, h.saturating_sub(1) as isize) as usize;
    let i = (cy * w + cx) * 4;
    [
        buf[i] as f32 / 255.0,
        buf[i + 1] as f32 / 255.0,
        buf[i + 2] as f32 / 255.0,
    ]
}

/// Compose silhouette + crease lineart matching `src/shader/edge.wgsl` byte-for-byte.
pub(crate) fn compose_edge(
    depth_rgba: &[u8],
    normal_rgba: &[u8],
    matte_rgba: &[u8],
    width: u32,
    height: u32,
    out: &mut [u8],
) {
    let w = width as usize;
    let h = height as usize;
    for y in 0..h {
        let yi = y as isize;
        for x in 0..w {
            let xi = x as isize;
            let mc = sample_rgb_f32(matte_rgba, w, h, xi, yi);
            let mut m_max = 0.0_f32;
            for (ox, oy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                let mn = sample_rgb_f32(matte_rgba, w, h, xi + ox, yi + oy);
                m_max = m_max
                    .max((mc[0] - mn[0]).abs())
                    .max((mc[1] - mn[1]).abs())
                    .max((mc[2] - mn[2]).abs());
            }
            let e_matte = if m_max > 0.02 { 1.0_f32 } else { 0.0_f32 };

            let d00 = sample_rgb_f32(depth_rgba, w, h, xi - 1, yi - 1)[0];
            let d10 = sample_rgb_f32(depth_rgba, w, h, xi, yi - 1)[0];
            let d20 = sample_rgb_f32(depth_rgba, w, h, xi + 1, yi - 1)[0];
            let d01 = sample_rgb_f32(depth_rgba, w, h, xi - 1, yi)[0];
            let d21 = sample_rgb_f32(depth_rgba, w, h, xi + 1, yi)[0];
            let d02 = sample_rgb_f32(depth_rgba, w, h, xi - 1, yi + 1)[0];
            let d12 = sample_rgb_f32(depth_rgba, w, h, xi, yi + 1)[0];
            let d22 = sample_rgb_f32(depth_rgba, w, h, xi + 1, yi + 1)[0];
            let dg_x = -d00 + d20 - 2.0 * d01 + 2.0 * d21 - d02 + d22;
            let dg_y = -d00 - 2.0 * d10 - d20 + d02 + 2.0 * d12 + d22;
            let e_depth = smoothstep(0.03, 0.12, (dg_x * dg_x + dg_y * dg_y).sqrt());

            let n00 = sample_rgb_f32(normal_rgba, w, h, xi - 1, yi - 1);
            let n10 = sample_rgb_f32(normal_rgba, w, h, xi, yi - 1);
            let n20 = sample_rgb_f32(normal_rgba, w, h, xi + 1, yi - 1);
            let n01 = sample_rgb_f32(normal_rgba, w, h, xi - 1, yi);
            let n21 = sample_rgb_f32(normal_rgba, w, h, xi + 1, yi);
            let n02 = sample_rgb_f32(normal_rgba, w, h, xi - 1, yi + 1);
            let n12 = sample_rgb_f32(normal_rgba, w, h, xi, yi + 1);
            let n22 = sample_rgb_f32(normal_rgba, w, h, xi + 1, yi + 1);
            let mut n_grad_sq = 0.0_f32;
            for c in 0..3 {
                let gx = -n00[c] + n20[c] - 2.0 * n01[c] + 2.0 * n21[c] - n02[c] + n22[c];
                let gy = -n00[c] - 2.0 * n10[c] - n20[c] + n02[c] + 2.0 * n12[c] + n22[c];
                n_grad_sq += gx * gx + gy * gy;
            }
            let e_norm = smoothstep(0.28, 0.70, n_grad_sq.sqrt());

            let edge = e_matte.max(e_depth).max(e_norm).clamp(0.0, 1.0);
            let v = (edge * 255.0).round() as u8;
            let idx = (y * w + x) * 4;
            out[idx] = v;
            out[idx + 1] = v;
            out[idx + 2] = v;
            out[idx + 3] = 255;
        }
    }
}

#[inline]
pub(crate) fn unpack_rgb(hex: u32) -> [f32; 3] {
    hex_to_rgb255(hex)
}

#[inline]
pub(crate) fn wire_ink_from_red(red: f32) -> [f32; 3] {
    let t = (red / 235.0).clamp(0.0, 1.0);
    [
        0.025 + (0.063 - 0.025) * t,
        0.049 + (0.109 - 0.049) * t,
        0.059 + (0.125 - 0.059) * t,
    ]
}

#[inline]
pub(crate) fn wire_line_color(is_actor: bool, matte: [f32; 3]) -> [f32; 3] {
    if is_actor {
        [
            matte[0] + (0.93 - matte[0]) * 0.47,
            matte[1] + (0.96 - matte[1]) * 0.47,
            matte[2] + (1.0 - matte[2]) * 0.47,
        ]
    } else {
        [0.28, 0.46, 0.53]
    }
}

#[inline]
pub(crate) fn normal_to_u8(vn: Vec3, right: Vec3, up: Vec3, forward: Vec3) -> [u8; 4] {
    [
        ((vn.dot(right) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((vn.dot(up) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((-vn.dot(forward) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
        255,
    ]
}

#[inline]
fn blend_px(out: &mut [u8], w: usize, x: i32, y: i32, col: [f32; 3], alpha: f32) {
    let idx = ((y as usize) * w + (x as usize)) * 4;
    for c in 0..3 {
        let base = out[idx + c] as f32 / 255.0;
        let v = base + (col[c] - base) * alpha;
        out[idx + c] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

/// Apply composition guides in O(W + H) matching `apply_guides()` in `src/shader/preview.wgsl`
/// byte-for-byte. Each guide layer blends every pixel it touches at most once.
pub(crate) fn apply_guides(out: &mut [u8], w: usize, h: usize) {
    if w == 0 || h == 0 {
        return;
    }
    let wf = w as f32;
    let hf = h as f32;
    let wi = w as i32;
    let hi = h as i32;

    let x1 = (wf / 3.0).round() as i32;
    let x2 = (2.0 * wf / 3.0).round() as i32;
    let y1 = (hf / 3.0).round() as i32;
    let y2 = (2.0 * hf / 3.0).round() as i32;
    let sx0 = (wf * 0.05).round() as i32;
    let sx1 = (wf * 0.95).round() as i32;
    let sy0 = (hf * 0.05).round() as i32;
    let sy1 = (hf * 0.95).round() as i32;
    let cx = (wf * 0.5).round() as i32;
    let cy = (hf * 0.5).round() as i32;

    // Layer 1: 90% safe frame (blend corners once).
    let safe_col = [0.95, 0.96, 0.98];
    let hx0 = sx0.max(0);
    let hx1 = sx1.min(wi - 1);
    if hx0 <= hx1 {
        for (idx, &y) in [sy0, sy1].iter().enumerate() {
            if idx == 1 && sy1 == sy0 {
                continue;
            }
            if y < 0 || y >= hi {
                continue;
            }
            for x in hx0..=hx1 {
                blend_px(out, w, x, y, safe_col, 0.35);
            }
        }
    }
    let vy0 = sy0.max(0);
    let vy1 = sy1.min(hi - 1);
    for (idx, &x) in [sx0, sx1].iter().enumerate() {
        if idx == 1 && sx1 == sx0 {
            continue;
        }
        if x < 0 || x >= wi {
            continue;
        }
        for y in vy0..=vy1 {
            if y == sy0 || y == sy1 {
                continue;
            }
            blend_px(out, w, x, y, safe_col, 0.35);
        }
    }

    // Layer 2: rule of thirds (blend intersections once).
    let third_col = [0.95, 0.96, 0.98];
    for (idx, &y) in [y1, y2].iter().enumerate() {
        if idx == 1 && y2 == y1 {
            continue;
        }
        if y < 0 || y >= hi {
            continue;
        }
        for x in 0..wi {
            blend_px(out, w, x, y, third_col, 0.45);
        }
    }
    for (idx, &x) in [x1, x2].iter().enumerate() {
        if idx == 1 && x2 == x1 {
            continue;
        }
        if x < 0 || x >= wi {
            continue;
        }
        for y in 0..hi {
            if y == y1 || y == y2 {
                continue;
            }
            blend_px(out, w, x, y, third_col, 0.45);
        }
    }

    // Layer 3: center crosshair (blend center pixel once).
    let cross_col = [1.0, 0.45, 0.16];
    if cy >= 0 && cy < hi {
        let lo = (cx - 12).max(0);
        let hi_x = (cx + 12).min(wi - 1);
        for x in lo..=hi_x {
            blend_px(out, w, x, cy, cross_col, 0.85);
        }
    }
    if cx >= 0 && cx < wi {
        let lo = (cy - 12).max(0);
        let hi_y = (cy + 12).min(hi - 1);
        for y in lo..=hi_y {
            if y == cy {
                continue;
            }
            blend_px(out, w, cx, y, cross_col, 0.85);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_guides_naive(out: &mut [u8], w: usize, h: usize) {
        let wf = w as f32;
        let hf = h as f32;
        let x1 = (wf / 3.0).round() as i32;
        let x2 = (2.0 * wf / 3.0).round() as i32;
        let y1 = (hf / 3.0).round() as i32;
        let y2 = (2.0 * hf / 3.0).round() as i32;
        let sx0 = (wf * 0.05).round() as i32;
        let sx1 = (wf * 0.95).round() as i32;
        let sy0 = (hf * 0.05).round() as i32;
        let sy1 = (hf * 0.95).round() as i32;
        let cx = (wf * 0.5).round() as i32;
        let cy = (hf * 0.5).round() as i32;
        for y in 0..h as i32 {
            let on_third_y = y == y1 || y == y2;
            let on_safe_y = y == sy0 || y == sy1;
            for x in 0..w as i32 {
                let on_third = x == x1 || x == x2 || on_third_y;
                let on_safe = ((x == sx0 || x == sx1) && y >= sy0 && y <= sy1)
                    || (on_safe_y && x >= sx0 && x <= sx1);
                let on_cross =
                    ((x - cx).abs() <= 12 && y == cy) || ((y - cy).abs() <= 12 && x == cx);
                if on_safe {
                    blend_px(out, w, x, y, [0.95, 0.96, 0.98], 0.35);
                }
                if on_third {
                    blend_px(out, w, x, y, [0.95, 0.96, 0.98], 0.45);
                }
                if on_cross {
                    blend_px(out, w, x, y, [1.0, 0.45, 0.16], 0.85);
                }
            }
        }
    }

    #[test]
    fn apply_guides_matches_naive_reference() {
        for (w, h) in [(960, 540), (320, 180), (540, 960), (101, 77)] {
            let mut fast = vec![0u8; w * h * 4];
            for (i, px) in fast.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px[0] = (i * 13 % 256) as u8;
                px[1] = (i * 29 % 256) as u8;
                px[2] = (i * 47 % 256) as u8;
                px[3] = 255;
            }
            let mut naive = fast.clone();
            apply_guides(&mut fast, w, h);
            apply_guides_naive(&mut naive, w, h);
            assert_eq!(fast, naive, "guides mismatch for {w}x{h}");
        }
    }
}
