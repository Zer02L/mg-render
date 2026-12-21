use crate::scene::smoothstep;

use super::raster::{FrameContext, TriSetup};
use super::shading::{
    ground_grid_factor, matte_color, matte_color_u8, normal_to_u8, shade_vertex_rgb,
    wire_ink_from_red, wire_line_color,
};

#[inline]
pub(super) fn raster_matte(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    s: &TriSetup,
    group: u32,
) {
    let color = matte_color_u8(group);
    let iz0 = s.inv_z[0] * s.inv_area;
    let iz1 = s.inv_z[1] * s.inv_area;
    let iz2 = s.inv_z[2] * s.inv_area;
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;

    for y in s.min_y..=s.max_y {
        let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
        let row_idx = (y as usize) * ctx.width;
        for x in s.min_x..=s.max_x {
            if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                let depth_rev = ctx.near * (e0 * iz0 + e1 * iz1 + e2 * iz2);
                let px_idx = row_idx + (x as usize);
                if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                    zbuf[px_idx] = depth_rev;
                    let off = px_idx * 4;
                    out[off..off + 4].copy_from_slice(&color);
                }
            }
            e0 += s.d0_x;
            e1 += s.d1_x;
            e2 += s.d2_x;
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
    }
}

#[inline]
pub(super) fn raster_depth(zbuf: &mut [f32], out: &mut [u8], ctx: &FrameContext, s: &TriSetup) {
    let iz0 = s.inv_z[0] * s.inv_area;
    let iz1 = s.inv_z[1] * s.inv_area;
    let iz2 = s.inv_z[2] * s.inv_area;
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;
    let inv_span = if ctx.calibrated_depth {
        1.0 / (ctx.depth_far - ctx.depth_near)
    } else {
        0.0
    };
    let auto_denom = (ctx.focus_dist * 1.07).max(0.001);

    for y in s.min_y..=s.max_y {
        let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
        let row_idx = (y as usize) * ctx.width;
        for x in s.min_x..=s.max_x {
            if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                let inv_z = e0 * iz0 + e1 * iz1 + e2 * iz2;
                let depth_rev = ctx.near * inv_z;
                let px_idx = row_idx + (x as usize);
                if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                    zbuf[px_idx] = depth_rev;
                    let z = 1.0 / inv_z.max(1e-12);
                    let k = if ctx.calibrated_depth {
                        1.0 - ((z - ctx.depth_near) * inv_span).clamp(0.0, 1.0)
                    } else {
                        let ratio = (z / auto_denom).abs();
                        1.0 / (1.0 + ratio.powf(2.4))
                    };
                    let v = (k.clamp(0.0, 1.0) * 255.0).round() as u8;
                    let off = px_idx * 4;
                    out[off] = v;
                    out[off + 1] = v;
                    out[off + 2] = v;
                    out[off + 3] = 255;
                }
            }
            e0 += s.d0_x;
            e1 += s.d1_x;
            e2 += s.d2_x;
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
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
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;

    if flat_shading {
        let color = normal_to_u8(s.n[0], ctx.right, ctx.up, ctx.forward);
        let iz0 = s.inv_z[0] * s.inv_area;
        let iz1 = s.inv_z[1] * s.inv_area;
        let iz2 = s.inv_z[2] * s.inv_area;
        for y in s.min_y..=s.max_y {
            let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
            let row_idx = (y as usize) * ctx.width;
            for x in s.min_x..=s.max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    let depth_rev = ctx.near * (e0 * iz0 + e1 * iz1 + e2 * iz2);
                    let px_idx = row_idx + (x as usize);
                    if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                        zbuf[px_idx] = depth_rev;
                        let off = px_idx * 4;
                        out[off..off + 4].copy_from_slice(&color);
                    }
                }
                e0 += s.d0_x;
                e1 += s.d1_x;
                e2 += s.d2_x;
            }
            e0_row += s.d0_y;
            e1_row += s.d1_y;
            e2_row += s.d2_y;
        }
        return;
    }

    for y in s.min_y..=s.max_y {
        let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
        let row_idx = (y as usize) * ctx.width;
        for x in s.min_x..=s.max_x {
            if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                let b0 = e0 * s.inv_area;
                let b1 = e1 * s.inv_area;
                let b2 = e2 * s.inv_area;
                let inv_z = b0 * s.inv_z[0] + b1 * s.inv_z[1] + b2 * s.inv_z[2];
                let depth_rev = ctx.near * inv_z;
                let px_idx = row_idx + (x as usize);
                if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                    zbuf[px_idx] = depth_rev;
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
            }
            e0 += s.d0_x;
            e1 += s.d1_x;
            e2 += s.d2_x;
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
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

    for y in s.min_y..=s.max_y {
        let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
        let row_idx = (y as usize) * ctx.width;
        for x in s.min_x..=s.max_x {
            if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                let b0 = e0 * s.inv_area;
                let b1 = e1 * s.inv_area;
                let b2 = e2 * s.inv_area;
                let inv_z = b0 * s.inv_z[0] + b1 * s.inv_z[1] + b2 * s.inv_z[2];
                let depth_rev = ctx.near * inv_z;
                let px_idx = row_idx + (x as usize);
                if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                    zbuf[px_idx] = depth_rev;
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
                    let a = (1.0 - smoothstep(0.10, edge_max, min_d)) * (0.06 + 0.94 * near_fade);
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
            }
            e0 += s.d0_x;
            e1 += s.d1_x;
            e2 += s.d2_x;
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn raster_guide(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    s: &TriSetup,
    group: u32,
    flat_shading: bool,
    is_ink: bool,
    draw_grid: bool,
) {
    let mut e0_row = s.e0_start;
    let mut e1_row = s.e1_start;
    let mut e2_row = s.e2_start;
    let is_ground = group == 0;

    if flat_shading && !draw_grid {
        let base_rgb = s.rgb[0];
        let iz0 = s.inv_z[0] * s.inv_area;
        let iz1 = s.inv_z[1] * s.inv_area;
        let iz2 = s.inv_z[2] * s.inv_area;
        for y in s.min_y..=s.max_y {
            let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
            let row_idx = (y as usize) * ctx.width;
            for x in s.min_x..=s.max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    let inv_z = e0 * iz0 + e1 * iz1 + e2 * iz2;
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
                }
                e0 += s.d0_x;
                e1 += s.d1_x;
                e2 += s.d2_x;
            }
            e0_row += s.d0_y;
            e1_row += s.d1_y;
            e2_row += s.d2_y;
        }
        return;
    }

    for y in s.min_y..=s.max_y {
        let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
        let row_idx = (y as usize) * ctx.width;
        let pix_y = (y as f32) - 0.5 * ctx.hf;
        for x in s.min_x..=s.max_x {
            if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                let b0 = e0 * s.inv_area;
                let b1 = e1 * s.inv_area;
                let b2 = e2 * s.inv_area;
                let inv_z = b0 * s.inv_z[0] + b1 * s.inv_z[1] + b2 * s.inv_z[2];
                let depth_rev = ctx.near * inv_z;
                let px_idx = row_idx + (x as usize);
                if depth_rev >= zbuf[px_idx] && depth_rev > 0.0 {
                    zbuf[px_idx] = depth_rev;
                    let z = 1.0 / inv_z.max(1e-12);
                    let mut surf_rgb = if flat_shading {
                        s.rgb[0]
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
                        shade_vertex_rgb(base_rgb, vn, ctx.sun, is_ink)
                    };
                    if draw_grid {
                        let pix_x = (x as f32) - 0.5 * ctx.wf;
                        let wp =
                            ctx.origin + ctx.forward * z + ctx.right * (pix_x * z * ctx.inv_focal)
                                - ctx.up * (pix_y * z * ctx.inv_focal);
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
            }
            e0 += s.d0_x;
            e1 += s.d1_x;
            e2 += s.d2_x;
        }
        e0_row += s.d0_y;
        e1_row += s.d1_y;
        e2_row += s.d2_y;
    }
}
