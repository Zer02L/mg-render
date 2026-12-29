use std::sync::OnceLock;

use crate::scene::smoothstep;

use super::raster::{FrameContext, TriSetup};
use super::shading::{
    ground_grid_factor, matte_color, matte_color_u8, normal_to_u8, shade_pbr_rgb, shade_vertex_rgb,
    shade_vertex_rgb_lit, wire_ink_from_red, wire_line_color,
};
use super::shadow_map::CpuShadowMap;

#[inline]
fn scanline_start_skip(
    e0: f32,
    e1: f32,
    e2: f32,
    d0_x: f32,
    d1_x: f32,
    d2_x: f32,
    span_len: i32,
) -> Option<i32> {
    let mut skip = 0i32;
    for (e, dx) in [(e0, d0_x), (e1, d1_x), (e2, d2_x)] {
        if e < 0.0 {
            if dx <= 0.0 {
                return None;
            }
            let raw = (-e) / dx;
            if raw > (span_len + 1) as f32 {
                return None;
            }
            let k = (raw.floor() as i32 - 1).max(0);
            if k > skip {
                skip = k;
            }
        }
    }
    if skip > span_len { None } else { Some(skip) }
}

fn auto_depth_lut() -> &'static [u8; 4096] {
    static LUT: OnceLock<[u8; 4096]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0u8; 4096];
        for (i, slot) in table.iter_mut().enumerate() {
            if i == 4095 {
                *slot = 0;
            } else {
                let t = i as f32 / 4095.0;
                let ratio = t / (1.0 - t);
                let k = 1.0 / (1.0 + ratio.powf(2.4));
                *slot = (k.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        table
    })
}

#[inline]
pub(super) fn raster_matte(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    s: &TriSetup,
    group: u32,
) {
    let color = matte_color_u8(group);
    let span_len = s.max_x - s.min_x;
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;
    let mut inv_z_row = s.inv_z_start;

    for y in s.min_y..=s.max_y {
        if let Some(skip) =
            scanline_start_skip(e0_row, e1_row, e2_row, s.d0_x, s.d1_x, s.d2_x, span_len)
        {
            let sf = skip as f32;
            let mut e0 = e0_row + sf * s.d0_x;
            let mut e1 = e1_row + sf * s.d1_x;
            let mut e2 = e2_row + sf * s.d2_x;
            let mut inv_z = inv_z_row + sf * s.inv_z_dx;
            let row_idx = (y as usize) * ctx.width;
            let mut entered = false;
            for x in (s.min_x + skip)..=s.max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    entered = true;
                    let depth_rev = ctx.near * inv_z;
                    let px_idx = row_idx + (x as usize);
                    if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                        zbuf[px_idx] = depth_rev;
                        let off = px_idx * 4;
                        out[off..off + 4].copy_from_slice(&color);
                    }
                } else if entered {
                    break;
                }
                e0 += s.d0_x;
                e1 += s.d1_x;
                e2 += s.d2_x;
                inv_z += s.inv_z_dx;
            }
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
        inv_z_row += s.inv_z_dy;
    }
}

#[inline]
pub(super) fn raster_depth(zbuf: &mut [f32], out: &mut [u8], ctx: &FrameContext, s: &TriSetup) {
    let span_len = s.max_x - s.min_x;
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;
    let mut inv_z_row = s.inv_z_start;
    let inv_span = if ctx.calibrated_depth {
        1.0 / (ctx.depth_far - ctx.depth_near)
    } else {
        0.0
    };
    let auto_denom = (ctx.focus_dist * 1.07).max(0.001);
    let lut = if ctx.calibrated_depth {
        None
    } else {
        Some(auto_depth_lut())
    };

    for y in s.min_y..=s.max_y {
        if let Some(skip) =
            scanline_start_skip(e0_row, e1_row, e2_row, s.d0_x, s.d1_x, s.d2_x, span_len)
        {
            let sf = skip as f32;
            let mut e0 = e0_row + sf * s.d0_x;
            let mut e1 = e1_row + sf * s.d1_x;
            let mut e2 = e2_row + sf * s.d2_x;
            let mut inv_z = inv_z_row + sf * s.inv_z_dx;
            let row_idx = (y as usize) * ctx.width;
            let mut entered = false;
            for x in (s.min_x + skip)..=s.max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    entered = true;
                    let depth_rev = ctx.near * inv_z;
                    let px_idx = row_idx + (x as usize);
                    if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                        zbuf[px_idx] = depth_rev;
                        let z = 1.0 / inv_z.max(1e-12);
                        let v = if let Some(table) = lut {
                            let ratio = (z / auto_denom).abs();
                            let t = if ratio.is_finite() {
                                ratio / (1.0 + ratio)
                            } else {
                                1.0
                            };
                            let idx = ((t * 4095.0).round() as usize).min(4095);
                            table[idx]
                        } else {
                            let k = 1.0 - ((z - ctx.depth_near) * inv_span).clamp(0.0, 1.0);
                            (k.clamp(0.0, 1.0) * 255.0).round() as u8
                        };
                        let off = px_idx * 4;
                        out[off] = v;
                        out[off + 1] = v;
                        out[off + 2] = v;
                        out[off + 3] = 255;
                    }
                } else if entered {
                    break;
                }
                e0 += s.d0_x;
                e1 += s.d1_x;
                e2 += s.d2_x;
                inv_z += s.inv_z_dx;
            }
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
        inv_z_row += s.inv_z_dy;
    }
}

#[inline]
pub(super) fn raster_normal(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    s: &TriSetup,
    flat_shading: bool,
) {
    let span_len = s.max_x - s.min_x;
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;
    let mut inv_z_row = s.inv_z_start;

    if flat_shading {
        let color = normal_to_u8(s.n[0], ctx.right, ctx.up, ctx.forward);
        for y in s.min_y..=s.max_y {
            if let Some(skip) =
                scanline_start_skip(e0_row, e1_row, e2_row, s.d0_x, s.d1_x, s.d2_x, span_len)
            {
                let sf = skip as f32;
                let mut e0 = e0_row + sf * s.d0_x;
                let mut e1 = e1_row + sf * s.d1_x;
                let mut e2 = e2_row + sf * s.d2_x;
                let mut inv_z = inv_z_row + sf * s.inv_z_dx;
                let row_idx = (y as usize) * ctx.width;
                let mut entered = false;
                for x in (s.min_x + skip)..=s.max_x {
                    if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                        entered = true;
                        let depth_rev = ctx.near * inv_z;
                        let px_idx = row_idx + (x as usize);
                        if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                            zbuf[px_idx] = depth_rev;
                            let off = px_idx * 4;
                            out[off..off + 4].copy_from_slice(&color);
                        }
                    } else if entered {
                        break;
                    }
                    e0 += s.d0_x;
                    e1 += s.d1_x;
                    e2 += s.d2_x;
                    inv_z += s.inv_z_dx;
                }
            }
            e0_row += s.d0_y;
            e1_row += s.d1_y;
            e2_row += s.d2_y;
            inv_z_row += s.inv_z_dy;
        }
        return;
    }

    for y in s.min_y..=s.max_y {
        if let Some(skip) =
            scanline_start_skip(e0_row, e1_row, e2_row, s.d0_x, s.d1_x, s.d2_x, span_len)
        {
            let sf = skip as f32;
            let mut e0 = e0_row + sf * s.d0_x;
            let mut e1 = e1_row + sf * s.d1_x;
            let mut e2 = e2_row + sf * s.d2_x;
            let mut inv_z = inv_z_row + sf * s.inv_z_dx;
            let row_idx = (y as usize) * ctx.width;
            let mut entered = false;
            for x in (s.min_x + skip)..=s.max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    entered = true;
                    let depth_rev = ctx.near * inv_z;
                    let px_idx = row_idx + (x as usize);
                    if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                        zbuf[px_idx] = depth_rev;
                        let b0 = e0 * s.inv_area;
                        let b1 = e1 * s.inv_area;
                        let b2 = e2 * s.inv_area;
                        let z = 1.0 / inv_z.max(1e-12);
                        let raw = (s.n[0] * (b0 * s.inv_z[0])
                            + s.n[1] * (b1 * s.inv_z[1])
                            + s.n[2] * (b2 * s.inv_z[2]))
                            * z;
                        let vn = raw / raw.length().max(1e-10);
                        let color = normal_to_u8(vn, ctx.right, ctx.up, ctx.forward);
                        let off = px_idx * 4;
                        out[off..off + 4].copy_from_slice(&color);
                    }
                } else if entered {
                    break;
                }
                e0 += s.d0_x;
                e1 += s.d1_x;
                e2 += s.d2_x;
                inv_z += s.inv_z_dx;
            }
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
        inv_z_row += s.inv_z_dy;
    }
}

#[inline]
pub(super) fn raster_wire(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    s: &TriSetup,
    group: u32,
    flat_shading: bool,
    is_ink: bool,
) {
    let is_actor = (2..=9).contains(&group);
    let matte = matte_color(group);
    let wire_ink_const = wire_ink_from_red(s.rgb[0][0]);
    let wire_line = wire_line_color(is_actor, matte);
    let edge_max = if is_actor { 1.15 } else { 0.72 };
    let line_alpha = if is_actor { 0.87 } else { 0.58 };
    let focus = ctx.focus_dist.max(0.001);
    let span_len = s.max_x - s.min_x;

    // Precompute perspective-weighted barycentric terms and derivatives once per triangle.
    let mut w_iz = [[0.0_f32; 3]; 3];
    let mut w_num_dx = [0.0_f32; 3];
    let mut w_num_dy = [0.0_f32; 3];
    for c in 0..3 {
        let a0 = s.w[0][c] * s.inv_z[0];
        let a1 = s.w[1][c] * s.inv_z[1];
        let a2 = s.w[2][c] * s.inv_z[2];
        w_iz[c] = [a0, a1, a2];
        w_num_dx[c] = s.b0_dx * a0 + s.b1_dx * a1 + s.b2_dx * a2;
        w_num_dy[c] = s.b0_dy * a0 + s.b1_dy * a1 + s.b2_dy * a2;
    }

    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;
    let mut inv_z_row = s.inv_z_start;

    for y in s.min_y..=s.max_y {
        if let Some(skip) =
            scanline_start_skip(e0_row, e1_row, e2_row, s.d0_x, s.d1_x, s.d2_x, span_len)
        {
            let sf = skip as f32;
            let mut e0 = e0_row + sf * s.d0_x;
            let mut e1 = e1_row + sf * s.d1_x;
            let mut e2 = e2_row + sf * s.d2_x;
            let mut inv_z = inv_z_row + sf * s.inv_z_dx;
            let row_idx = (y as usize) * ctx.width;
            let mut entered = false;
            for x in (s.min_x + skip)..=s.max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    entered = true;
                    let depth_rev = ctx.near * inv_z;
                    let px_idx = row_idx + (x as usize);
                    if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                        zbuf[px_idx] = depth_rev;
                        let b0 = e0 * s.inv_area;
                        let b1 = e1 * s.inv_area;
                        let b2 = e2 * s.inv_area;
                        let z = 1.0 / inv_z.max(1e-12);
                        let mut min_d = f32::MAX;
                        for c in 0..3 {
                            let val = (b0 * w_iz[c][0] + b1 * w_iz[c][1] + b2 * w_iz[c][2]) * z;
                            let dval_dx = (w_num_dx[c] - val * s.inv_z_dx) * z;
                            let dval_dy = (w_num_dy[c] - val * s.inv_z_dy) * z;
                            let fw = (dval_dx.abs() + dval_dy.abs()).max(1e-6);
                            min_d = min_d.min(val / fw);
                        }
                        let near_fade = 1.0 - smoothstep(1.5, 6.0, z / focus);
                        let a =
                            (1.0 - smoothstep(0.10, edge_max, min_d)) * (0.06 + 0.94 * near_fade);
                        let alpha = line_alpha * a;
                        let wire_ink = if flat_shading {
                            wire_ink_const
                        } else {
                            let b0w = b0 * s.inv_z[0];
                            let b1w = b1 * s.inv_z[1];
                            let b2w = b2 * s.inv_z[2];
                            let base_rgb = [
                                (b0w * s.rgb[0][0] + b1w * s.rgb[1][0] + b2w * s.rgb[2][0]) * z,
                                (b0w * s.rgb[0][1] + b1w * s.rgb[1][1] + b2w * s.rgb[2][1]) * z,
                                (b0w * s.rgb[0][2] + b1w * s.rgb[1][2] + b2w * s.rgb[2][2]) * z,
                            ];
                            let raw_n = (s.n[0] * b0w + s.n[1] * b1w + s.n[2] * b2w) * z;
                            let vn = raw_n / raw_n.length().max(1e-10);
                            let lit = shade_vertex_rgb(base_rgb, vn, ctx.sun, is_ink);
                            wire_ink_from_red(lit[0])
                        };
                        let off = px_idx * 4;
                        out[off] = ((wire_ink[0] + (wire_line[0] - wire_ink[0]) * alpha)
                            .clamp(0.0, 1.0)
                            * 255.0)
                            .round() as u8;
                        out[off + 1] = ((wire_ink[1] + (wire_line[1] - wire_ink[1]) * alpha)
                            .clamp(0.0, 1.0)
                            * 255.0)
                            .round() as u8;
                        out[off + 2] = ((wire_ink[2] + (wire_line[2] - wire_ink[2]) * alpha)
                            .clamp(0.0, 1.0)
                            * 255.0)
                            .round() as u8;
                        out[off + 3] = 255;
                    }
                } else if entered {
                    break;
                }
                e0 += s.d0_x;
                e1 += s.d1_x;
                e2 += s.d2_x;
                inv_z += s.inv_z_dx;
            }
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
        inv_z_row += s.inv_z_dy;
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "hot inner rasterizer pass signature avoids wrapper indirection"
)]
#[inline]
pub(super) fn raster_guide(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    shadow_map: Option<&CpuShadowMap>,
    s: &TriSetup,
    group: u32,
    flat_shading: bool,
    is_ink: bool,
    draw_grid: bool,
    geom_normal: glam::Vec3,
    unlit_rgb: [f32; 3],
    pbr_flags: u32,
) {
    let span_len = s.max_x - s.min_x;
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;
    let mut inv_z_row = s.inv_z_start;
    let is_ground = group == 0;
    let use_shadow_map = shadow_map.is_some() && !is_ink && group <= 9;

    if flat_shading && !draw_grid && !use_shadow_map && !ctx.pbr {
        let base_rgb = s.rgb[0];
        for y in s.min_y..=s.max_y {
            if let Some(skip) =
                scanline_start_skip(e0_row, e1_row, e2_row, s.d0_x, s.d1_x, s.d2_x, span_len)
            {
                let sf = skip as f32;
                let mut e0 = e0_row + sf * s.d0_x;
                let mut e1 = e1_row + sf * s.d1_x;
                let mut e2 = e2_row + sf * s.d2_x;
                let mut inv_z = inv_z_row + sf * s.inv_z_dx;
                let row_idx = (y as usize) * ctx.width;
                let mut entered = false;
                for x in (s.min_x + skip)..=s.max_x {
                    if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                        entered = true;
                        let depth_rev = ctx.near * inv_z;
                        let px_idx = row_idx + (x as usize);
                        if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                            zbuf[px_idx] = depth_rev;
                            let z = 1.0 / inv_z.max(1e-12);
                            let mut haze = z / (z + ctx.far_fog);
                            haze = haze * haze * (2.0 - haze);
                            if is_ground {
                                haze = (1.7 * haze).clamp(0.0, 1.0);
                            }
                            let off = px_idx * 4;
                            out[off] = (base_rgb[0] + (ctx.horizon[0] - base_rgb[0]) * haze)
                                .floor()
                                .clamp(0.0, 255.0) as u8;
                            out[off + 1] = (base_rgb[1] + (ctx.horizon[1] - base_rgb[1]) * haze)
                                .floor()
                                .clamp(0.0, 255.0) as u8;
                            out[off + 2] = (base_rgb[2] + (ctx.horizon[2] - base_rgb[2]) * haze)
                                .floor()
                                .clamp(0.0, 255.0) as u8;
                            out[off + 3] = 255;
                        }
                    } else if entered {
                        break;
                    }
                    e0 += s.d0_x;
                    e1 += s.d1_x;
                    e2 += s.d2_x;
                    inv_z += s.inv_z_dx;
                }
            }
            e0_row += s.d0_y;
            e1_row += s.d1_y;
            e2_row += s.d2_y;
            inv_z_row += s.inv_z_dy;
        }
        return;
    }

    for y in s.min_y..=s.max_y {
        if let Some(skip) =
            scanline_start_skip(e0_row, e1_row, e2_row, s.d0_x, s.d1_x, s.d2_x, span_len)
        {
            let sf = skip as f32;
            let mut e0 = e0_row + sf * s.d0_x;
            let mut e1 = e1_row + sf * s.d1_x;
            let mut e2 = e2_row + sf * s.d2_x;
            let mut inv_z = inv_z_row + sf * s.inv_z_dx;
            let row_idx = (y as usize) * ctx.width;
            let pix_y = (y as f32) - 0.5 * ctx.hf;
            let mut entered = false;
            for x in (s.min_x + skip)..=s.max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    entered = true;
                    let depth_rev = ctx.near * inv_z;
                    let px_idx = row_idx + (x as usize);
                    if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                        zbuf[px_idx] = depth_rev;
                        let z = 1.0 / inv_z.max(1e-12);
                        let pix_x = (x as f32) - 0.5 * ctx.wf;
                        let wp = if draw_grid || use_shadow_map || ctx.pbr {
                            ctx.origin + ctx.forward * z + ctx.right * (pix_x * z * ctx.inv_focal)
                                - ctx.up * (pix_y * z * ctx.inv_focal)
                        } else {
                            glam::Vec3::ZERO
                        };
                        let sun_vis = match (shadow_map, use_shadow_map) {
                            (Some(sm), true) => sm.sample_sun_vis(wp, geom_normal, group, is_ink),
                            _ => 1.0,
                        };
                        let mut surf_rgb = if flat_shading {
                            if ctx.pbr {
                                shade_pbr_rgb(
                                    unlit_rgb,
                                    geom_normal,
                                    wp,
                                    ctx.origin,
                                    ctx.sun,
                                    ctx.horizon,
                                    ctx.zenith,
                                    is_ink,
                                    sun_vis,
                                    pbr_flags,
                                )
                            } else if use_shadow_map {
                                shade_vertex_rgb_lit(
                                    unlit_rgb,
                                    geom_normal,
                                    ctx.sun,
                                    is_ink,
                                    sun_vis,
                                )
                            } else {
                                s.rgb[0]
                            }
                        } else {
                            let b0 = e0 * s.inv_area;
                            let b1 = e1 * s.inv_area;
                            let b2 = e2 * s.inv_area;
                            let b0w = b0 * s.inv_z[0];
                            let b1w = b1 * s.inv_z[1];
                            let b2w = b2 * s.inv_z[2];
                            let base_rgb = [
                                (b0w * s.rgb[0][0] + b1w * s.rgb[1][0] + b2w * s.rgb[2][0]) * z,
                                (b0w * s.rgb[0][1] + b1w * s.rgb[1][1] + b2w * s.rgb[2][1]) * z,
                                (b0w * s.rgb[0][2] + b1w * s.rgb[1][2] + b2w * s.rgb[2][2]) * z,
                            ];
                            let raw_n = (s.n[0] * b0w + s.n[1] * b1w + s.n[2] * b2w) * z;
                            let vn = raw_n / raw_n.length().max(1e-10);
                            if ctx.pbr {
                                shade_pbr_rgb(
                                    base_rgb,
                                    vn,
                                    wp,
                                    ctx.origin,
                                    ctx.sun,
                                    ctx.horizon,
                                    ctx.zenith,
                                    is_ink,
                                    sun_vis,
                                    pbr_flags,
                                )
                            } else {
                                shade_vertex_rgb_lit(base_rgb, vn, ctx.sun, is_ink, sun_vis)
                            }
                        };
                        if draw_grid {
                            let z_px = 1.0 / (inv_z + s.inv_z_dx).max(1e-6);
                            let z_py = 1.0 / (inv_z + s.inv_z_dy).max(1e-6);
                            let wp_dx = ctx.origin
                                + ctx.forward * z_px
                                + ctx.right * ((pix_x + 1.0) * z_px * ctx.inv_focal)
                                - ctx.up * (pix_y * z_px * ctx.inv_focal)
                                - wp;
                            let wp_dy = ctx.origin
                                + ctx.forward * z_py
                                + ctx.right * (pix_x * z_py * ctx.inv_focal)
                                - ctx.up * ((pix_y + 1.0) * z_py * ctx.inv_focal)
                                - wp;
                            let fw_x = (wp_dx.x.abs() + wp_dy.x.abs()).max(1e-5);
                            let fw_z = (wp_dx.z.abs() + wp_dy.z.abs()).max(1e-5);
                            let g = ground_grid_factor(wp.x, wp.z, fw_x, fw_z, ctx.grid_spacing);
                            surf_rgb = [
                                surf_rgb[0] * (1.0 - 0.38 * g),
                                surf_rgb[1] * (1.0 - 0.38 * g),
                                surf_rgb[2] * (1.0 - 0.38 * g),
                            ];
                        }
                        let mut haze = z / (z + ctx.far_fog);
                        haze = haze * haze * (2.0 - haze);
                        if is_ground {
                            haze = (1.7 * haze).clamp(0.0, 1.0);
                        }
                        let off = px_idx * 4;
                        out[off] = (surf_rgb[0] + (ctx.horizon[0] - surf_rgb[0]) * haze)
                            .floor()
                            .clamp(0.0, 255.0) as u8;
                        out[off + 1] = (surf_rgb[1] + (ctx.horizon[1] - surf_rgb[1]) * haze)
                            .floor()
                            .clamp(0.0, 255.0) as u8;
                        out[off + 2] = (surf_rgb[2] + (ctx.horizon[2] - surf_rgb[2]) * haze)
                            .floor()
                            .clamp(0.0, 255.0) as u8;
                        out[off + 3] = 255;
                    }
                } else if entered {
                    break;
                }
                e0 += s.d0_x;
                e1 += s.d1_x;
                e2 += s.d2_x;
                inv_z += s.inv_z_dx;
            }
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
        inv_z_row += s.inv_z_dy;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_depth_lut_within_1_lsb() {
        let table = auto_depth_lut();
        let mut r = 0.0_f32;
        while r <= 100.0 {
            let exact = ((1.0 / (1.0 + r.powf(2.4))).clamp(0.0, 1.0) * 255.0).round() as u8;
            let t = r / (1.0 + r);
            let approx = table[((t * 4095.0).round() as usize).min(4095)];
            assert!(
                exact.abs_diff(approx) <= 1,
                "ratio={r}: exact={exact}, approx={approx}"
            );
            r = if r < 2.0 { r + 0.01 } else { r + 0.5 };
        }
    }

    #[test]
    fn scanline_start_skip_never_misses_valid_pixels() {
        use super::super::raster::edge;
        let tris = [
            ([2.3_f32, 1.2], [45.8, 17.4], [12.1, 38.9]),
            ([0.0, 20.0], [50.0, 0.5], [49.2, 48.7]),
            ([5.1, 5.1], [6.4, 30.2], [40.7, 30.9]),
        ];
        for (a, b, c) in tris {
            let (s0, s1, s2) = if edge(a, b, c) < 0.0 {
                (a, c, b)
            } else {
                (a, b, c)
            };
            let min_x = 0i32;
            let max_x = 55i32;
            let span_len = max_x - min_x;
            let d0_x = s2[1] - s1[1];
            let d1_x = s0[1] - s2[1];
            let d2_x = s1[1] - s0[1];
            for y in 0..55i32 {
                let p0 = [min_x as f32 + 0.5, y as f32 + 0.5];
                let e0_r = edge(s1, s2, p0);
                let e1_r = edge(s2, s0, p0);
                let e2_r = edge(s0, s1, p0);
                let mut brute = Vec::new();
                for x in min_x..=max_x {
                    let xf = (x - min_x) as f32;
                    if e0_r + xf * d0_x >= 0.0 && e1_r + xf * d1_x >= 0.0 && e2_r + xf * d2_x >= 0.0
                    {
                        brute.push(x);
                    }
                }
                let mut fast = Vec::new();
                if let Some(skip) =
                    scanline_start_skip(e0_r, e1_r, e2_r, d0_x, d1_x, d2_x, span_len)
                {
                    let sf = skip as f32;
                    let mut e0 = e0_r + sf * d0_x;
                    let mut e1 = e1_r + sf * d1_x;
                    let mut e2 = e2_r + sf * d2_x;
                    let mut entered = false;
                    for x in (min_x + skip)..=max_x {
                        if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                            entered = true;
                            fast.push(x);
                        } else if entered {
                            break;
                        }
                        e0 += d0_x;
                        e1 += d1_x;
                        e2 += d2_x;
                    }
                }
                assert_eq!(fast, brute, "mismatch on row y={y}");
            }
        }
    }
}
