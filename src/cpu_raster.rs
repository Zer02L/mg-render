use anyhow::Result;
use glam::Vec3;

use crate::gpu::AdapterReport;
use crate::scene::{CameraUniforms, Triangle};

/// Pure-Rust software rasterizer matching `src/shader/preview.wgsl` across all 6 passes
/// (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`) plus optional composition `--guides`.
/// Used on GPU-less hosts or when `--cpu-raster` is requested.
pub struct CpuRasterizer {
    width: u32,
    height: u32,
    zbuf: Vec<f32>,
    adapter_info: AdapterReport,
}

#[derive(Clone, Copy)]
struct ClipVert {
    pos: Vec3,   // world position
    z_view: f32, // dot(pos - cam, forward)
    w: [f32; 3], // barycentric weights
}

impl CpuRasterizer {
    pub fn new(width: u32, height: u32) -> Self {
        let pixels = (width as usize) * (height as usize);
        Self {
            width,
            height,
            zbuf: vec![0.0; pixels],
            adapter_info: AdapterReport {
                name: "mg-render CPU Rasterizer".to_string(),
                backend: "CpuRaster".to_string(),
                device_type: "Cpu".to_string(),
                driver: "built-in".to_string(),
                driver_info: "pure-rust-software".to_string(),
                is_fallback: true,
            },
        }
    }

    pub fn adapter_info(&self) -> &AdapterReport {
        &self.adapter_info
    }

    pub fn is_zero_copy_readback(&self) -> bool {
        true
    }

    pub fn render_one(
        &mut self,
        uniforms: &CameraUniforms,
        triangles: &[Triangle],
    ) -> Result<Vec<u8>> {
        let mut out = vec![0u8; (self.width as usize) * (self.height as usize) * 4];
        self.render_into(uniforms, triangles, &mut out);
        Ok(out)
    }

    pub fn render_into(&mut self, u: &CameraUniforms, triangles: &[Triangle], out: &mut [u8]) {
        let w = self.width as usize;
        let h = self.height as usize;
        let wf = self.width as f32;
        let hf = self.height as f32;
        let pass_id = u.settings[0];
        let guides = (u.settings[3] & 1) != 0;
        let clean_filter = (u.settings[3] & 2) != 0;
        let ground_y = u.extra[0];
        let grid_spacing = u.extra[1];
        let depth_near = u.extra[2];
        let depth_far = u.extra[3];

        let origin = Vec3::new(u.origin[0], u.origin[1], u.origin[2]);
        let focus_dist = u.origin[3];
        let forward = Vec3::new(u.forward[0], u.forward[1], u.forward[2]);
        let near = u.forward[3];
        let right = Vec3::new(u.horizontal[0], u.horizontal[1], u.horizontal[2]);
        let focal_px = u.horizontal[3];
        let up = Vec3::new(u.vertical[0], u.vertical[1], u.vertical[2]);
        let far_fog = u.vertical[3];
        let sun = Vec3::new(u.light[0], u.light[1], u.light[2]);
        let draw_shadows = u.light[3] > 0.0;
        let horizon = [u.horizon[0], u.horizon[1], u.horizon[2]];
        let zenith = [u.zenith[0], u.zenith[1], u.zenith[2]];

        // Clear reversed-Z depth buffer and run sky pass matching `fs_sky`.
        self.zbuf.fill(0.0);
        if pass_id == 1 {
            let r = (0.043_f32 * 255.0).round() as u8;
            let g = (0.064_f32 * 255.0).round() as u8;
            let b = (0.081_f32 * 255.0).round() as u8;
            for px in out.as_chunks_mut::<4>().0 {
                px[0] = r;
                px[1] = g;
                px[2] = b;
                px[3] = 255;
            }
        } else if pass_id == 4 {
            for px in out.as_chunks_mut::<4>().0 {
                px[0] = 128;
                px[1] = 128;
                px[2] = 255;
                px[3] = 255;
            }
        } else if pass_id >= 2 {
            for px in out.as_chunks_mut::<4>().0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                px[3] = 255;
            }
        } else {
            for y in 0..h {
                let pix_y = y as f32 - 0.5 * hf;
                let row_base = y * w * 4;
                for x in 0..w {
                    let pix_x = x as f32 - 0.5 * wf;
                    let a = forward.y + (right.y * pix_x - up.y * pix_y) / focal_px;
                    let t = (a * 1.8).clamp(0.0, 1.0);
                    let r = (horizon[0] + (zenith[0] - horizon[0]) * t)
                        .floor()
                        .clamp(0.0, 255.0) as u8;
                    let g = (horizon[1] + (zenith[1] - horizon[1]) * t)
                        .floor()
                        .clamp(0.0, 255.0) as u8;
                    let b = (horizon[2] + (zenith[2] - horizon[2]) * t)
                        .floor()
                        .clamp(0.0, 255.0) as u8;
                    let idx = row_base + x * 4;
                    out[idx] = r;
                    out[idx + 1] = g;
                    out[idx + 2] = b;
                    out[idx + 3] = 255;
                }
            }
        }

        // Shadow pass (flat ground-plane projection, identical rejection rules to `vs_surface`).
        if draw_shadows {
            let shadow_rgb = [74.0_f32, 73.0, 76.0];
            for tri in triangles {
                let g = tri.group;
                if clean_filter && (2..=10).contains(&g) {
                    continue;
                }
                let a = Vec3::from_array(tri.a);
                let b = Vec3::from_array(tri.b);
                let c = Vec3::from_array(tri.c);
                let min_y = a.y.min(b.y.min(c.y));
                let max_y = a.y.max(b.y.max(c.y));
                if g <= 1
                    || g == 10
                    || g == 11
                    || g == 13
                    || max_y > ground_y + 12.0
                    || max_y < ground_y + 0.015
                    || min_y < ground_y - 1.0
                {
                    continue;
                }
                let sa = cast_shadow(a, sun, ground_y);
                let sb = cast_shadow(b, sun, ground_y);
                let sc = cast_shadow(c, sun, ground_y);
                let za = (sa - origin).dot(forward);
                let zb = (sb - origin).dot(forward);
                let zc = (sc - origin).dot(forward);
                if za < near || zb < near || zc < near {
                    continue;
                }
                self.rasterize_screen_tri(
                    sa,
                    za,
                    [1.0, 0.0, 0.0],
                    sb,
                    zb,
                    [0.0, 1.0, 0.0],
                    sc,
                    zc,
                    [0.0, 0.0, 1.0],
                    shadow_rgb,
                    Vec3::Y,
                    0,
                    true,
                    origin,
                    focus_dist,
                    near,
                    forward,
                    right,
                    up,
                    focal_px,
                    far_fog,
                    horizon,
                    grid_spacing,
                    depth_near,
                    depth_far,
                    pass_id,
                    out,
                );
            }
        }

        // Main surface pass with near-plane Sutherland-Hodgman clipping.
        let mut clip_in = [ClipVert {
            pos: Vec3::ZERO,
            z_view: 0.0,
            w: [0.0; 3],
        }; 3];
        let mut clip_out = [ClipVert {
            pos: Vec3::ZERO,
            z_view: 0.0,
            w: [0.0; 3],
        }; 4];

        for tri in triangles {
            if clean_filter && (2..=10).contains(&tri.group) {
                continue;
            }
            let a = Vec3::from_array(tri.a);
            let b = Vec3::from_array(tri.b);
            let c = Vec3::from_array(tri.c);

            let za = (a - origin).dot(forward);
            let zb = (b - origin).dot(forward);
            let zc = (c - origin).dot(forward);
            if za < near && zb < near && zc < near {
                continue;
            }

            let raw_n = (b - a).cross(c - a);
            let len = raw_n.length().max(1e-10);
            let mut n = raw_n / len;
            if n.dot(a - origin) > 0.0 {
                n = -n;
            }

            let mut rgb = unpack_color(tri.color);
            if tri.color < 0x0100_0000 {
                let shade = 0.52 + 0.14 * n.y + 0.47 * n.dot(sun).max(0.0);
                rgb = [
                    rgb[0] * shade + 3.0,
                    rgb[1] * shade + 5.0,
                    rgb[2] * shade + 8.0,
                ];
            }

            if za >= near && zb >= near && zc >= near {
                self.rasterize_screen_tri(
                    a,
                    za,
                    [1.0, 0.0, 0.0],
                    b,
                    zb,
                    [0.0, 1.0, 0.0],
                    c,
                    zc,
                    [0.0, 0.0, 1.0],
                    rgb,
                    n,
                    tri.group,
                    false,
                    origin,
                    focus_dist,
                    near,
                    forward,
                    right,
                    up,
                    focal_px,
                    far_fog,
                    horizon,
                    grid_spacing,
                    depth_near,
                    depth_far,
                    pass_id,
                    out,
                );
            } else {
                clip_in[0] = ClipVert {
                    pos: a,
                    z_view: za,
                    w: [1.0, 0.0, 0.0],
                };
                clip_in[1] = ClipVert {
                    pos: b,
                    z_view: zb,
                    w: [0.0, 1.0, 0.0],
                };
                clip_in[2] = ClipVert {
                    pos: c,
                    z_view: zc,
                    w: [0.0, 0.0, 1.0],
                };
                let count = clip_near(&clip_in, near, &mut clip_out);
                if count >= 3 {
                    self.rasterize_screen_tri(
                        clip_out[0].pos,
                        clip_out[0].z_view,
                        clip_out[0].w,
                        clip_out[1].pos,
                        clip_out[1].z_view,
                        clip_out[1].w,
                        clip_out[2].pos,
                        clip_out[2].z_view,
                        clip_out[2].w,
                        rgb,
                        n,
                        tri.group,
                        false,
                        origin,
                        focus_dist,
                        near,
                        forward,
                        right,
                        up,
                        focal_px,
                        far_fog,
                        horizon,
                        grid_spacing,
                        depth_near,
                        depth_far,
                        pass_id,
                        out,
                    );
                }
                if count == 4 {
                    self.rasterize_screen_tri(
                        clip_out[0].pos,
                        clip_out[0].z_view,
                        clip_out[0].w,
                        clip_out[2].pos,
                        clip_out[2].z_view,
                        clip_out[2].w,
                        clip_out[3].pos,
                        clip_out[3].z_view,
                        clip_out[3].w,
                        rgb,
                        n,
                        tri.group,
                        false,
                        origin,
                        focus_dist,
                        near,
                        forward,
                        right,
                        up,
                        focal_px,
                        far_fog,
                        horizon,
                        grid_spacing,
                        depth_near,
                        depth_far,
                        pass_id,
                        out,
                    );
                }
            }
        }

        if guides {
            apply_guides(out, w, h);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rasterize_screen_tri(
        &mut self,
        p0: Vec3,
        z0: f32,
        w0: [f32; 3],
        p1: Vec3,
        z1: f32,
        w1: [f32; 3],
        p2: Vec3,
        z2: f32,
        w2: [f32; 3],
        rgb: [f32; 3],
        normal: Vec3,
        group: u32,
        is_shadow: bool,
        origin: Vec3,
        focus_dist: f32,
        near: f32,
        forward: Vec3,
        right: Vec3,
        up: Vec3,
        focal_px: f32,
        far_fog: f32,
        horizon: [f32; 3],
        grid_spacing: f32,
        depth_near: f32,
        depth_far: f32,
        pass_id: u32,
        out: &mut [u8],
    ) {
        let wf = self.width as f32;
        let hf = self.height as f32;

        // Match exact `project()` in preview.wgsl:
        // clip.x = (dot(d, right)*f + 0.5*z) * 2 / W  => sx = dot(d, right)*f/z + 0.5 + 0.5*W
        // clip.y = (dot(d, up)*f - 0.5*z) * 2 / H     => sy = -dot(d, up)*f/z + 0.5 + 0.5*H
        let s0 = project_screen(p0, z0, origin, right, up, focal_px, wf, hf);
        let s1 = project_screen(p1, z1, origin, right, up, focal_px, wf, hf);
        let s2 = project_screen(p2, z2, origin, right, up, focal_px, wf, hf);

        let mut area = edge(s0, s1, s2);
        if !area.is_finite() || area.abs() < 1e-4 {
            return;
        }

        // Flip winding locally for double-sided rasterization with positive area.
        let (s0, s1, s2, inv_z0, inv_z1, inv_z2, w0, w1, w2) = if area < 0.0 {
            area = -area;
            (s0, s2, s1, 1.0 / z0, 1.0 / z2, 1.0 / z1, w0, w2, w1)
        } else {
            (s0, s1, s2, 1.0 / z0, 1.0 / z1, 1.0 / z2, w0, w1, w2)
        };
        let inv_area = 1.0 / area;

        let min_x = s0[0].min(s1[0]).min(s2[0]).floor().max(0.0) as i32;
        let max_x = s0[0].max(s1[0]).max(s2[0]).ceil().min(wf - 1.0) as i32;
        let min_y = s0[1].min(s1[1]).min(s2[1]).floor().max(0.0) as i32;
        let max_y = s0[1].max(s1[1]).max(s2[1]).ceil().min(hf - 1.0) as i32;
        if min_x > max_x || min_y > max_y {
            return;
        }

        // Edge function: edge(a, b, p) = (p.x - a.x)*(b.y - a.y) - (p.y - a.y)*(b.x - a.x)
        // So d(edge(a, b, p))/dx = b.y - a.y, d(edge(a, b, p))/dy = -(b.x - a.x) = a.x - b.x.
        let d0_x = s2[1] - s1[1];
        let d1_x = s0[1] - s2[1];
        let d2_x = s1[1] - s0[1];
        let d0_y = s1[0] - s2[0];
        let d1_y = s2[0] - s0[0];
        let d2_y = s0[0] - s1[0];

        let b0_dx = d0_x * inv_area;
        let b1_dx = d1_x * inv_area;
        let b2_dx = d2_x * inv_area;
        let b0_dy = d0_y * inv_area;
        let b1_dy = d1_y * inv_area;
        let b2_dy = d2_y * inv_area;

        let w_stride = self.width as usize;
        let inv_z_dx = b0_dx * inv_z0 + b1_dx * inv_z1 + b2_dx * inv_z2;
        let inv_z_dy = b0_dy * inv_z0 + b1_dy * inv_z1 + b2_dy * inv_z2;

        // Precompute constant wire/matte attributes.
        let is_actor = (2..=9).contains(&group);
        let matte = matte_color(group);
        let wire_ink = {
            let t = (rgb[0] / 235.0).clamp(0.0, 1.0);
            [
                0.025 + (0.063 - 0.025) * t,
                0.049 + (0.109 - 0.049) * t,
                0.059 + (0.125 - 0.059) * t,
            ]
        };
        let wire_line = if is_actor {
            [
                matte[0] + (0.93 - matte[0]) * 0.47,
                matte[1] + (0.96 - matte[1]) * 0.47,
                matte[2] + (1.0 - matte[2]) * 0.47,
            ]
        } else {
            [0.28, 0.46, 0.53]
        };
        let edge_max = if is_actor { 1.15 } else { 0.72 };
        let line_alpha = if is_actor { 0.87 } else { 0.58 };
        let normal_rgb = [
            ((normal.dot(right) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((normal.dot(up) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
            ((-normal.dot(forward) * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
        ];
        let calibrated_depth = depth_far > depth_near && depth_far > 0.0;
        let inv_focal = 1.0 / focal_px;
        let draw_grid = pass_id == 0 && !is_shadow && group == 0 && grid_spacing > 0.0;

        let start_p = [min_x as f32 + 0.5, min_y as f32 + 0.5];
        let mut e0_row = edge(s1, s2, start_p);
        let mut e1_row = edge(s2, s0, start_p);
        let mut e2_row = edge(s0, s1, start_p);

        for y in min_y..=max_y {
            let mut e0 = e0_row;
            let mut e1 = e1_row;
            let mut e2 = e2_row;
            let row_idx = (y as usize) * w_stride;

            for x in min_x..=max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    let b0 = e0 * inv_area;
                    let b1 = e1 * inv_area;
                    let b2 = e2 * inv_area;

                    let inv_z = b0 * inv_z0 + b1 * inv_z1 + b2 * inv_z2;
                    let depth_rev = near * inv_z;
                    let px_idx = row_idx + (x as usize);
                    if depth_rev >= self.zbuf[px_idx] && depth_rev > 0.0 {
                        self.zbuf[px_idx] = depth_rev;
                        let z = 1.0 / inv_z.max(1e-12);
                        let off = px_idx * 4;

                        match pass_id {
                            1 => {
                                let mut min_d = f32::MAX;
                                for c in 0..3 {
                                    let num = b0 * w0[c] * inv_z0
                                        + b1 * w1[c] * inv_z1
                                        + b2 * w2[c] * inv_z2;
                                    let val = num * z;
                                    let num_dx = b0_dx * w0[c] * inv_z0
                                        + b1_dx * w1[c] * inv_z1
                                        + b2_dx * w2[c] * inv_z2;
                                    let num_dy = b0_dy * w0[c] * inv_z0
                                        + b1_dy * w1[c] * inv_z1
                                        + b2_dy * w2[c] * inv_z2;
                                    let dval_dx = (num_dx - val * inv_z_dx) * z;
                                    let dval_dy = (num_dy - val * inv_z_dy) * z;
                                    let fw = (dval_dx.abs() + dval_dy.abs()).max(1e-6);
                                    min_d = min_d.min(val / fw);
                                }
                                let near_fade =
                                    1.0 - smoothstep(1.5, 6.0, z / focus_dist.max(0.001));
                                let a = (1.0 - smoothstep(0.10, edge_max, min_d))
                                    * (0.06 + 0.94 * near_fade);
                                let alpha = line_alpha * a;
                                out[off] = ((wire_ink[0] + (wire_line[0] - wire_ink[0]) * alpha)
                                    .clamp(0.0, 1.0)
                                    * 255.0)
                                    .round() as u8;
                                out[off + 1] = ((wire_ink[1]
                                    + (wire_line[1] - wire_ink[1]) * alpha)
                                    .clamp(0.0, 1.0)
                                    * 255.0)
                                    .round() as u8;
                                out[off + 2] = ((wire_ink[2]
                                    + (wire_line[2] - wire_ink[2]) * alpha)
                                    .clamp(0.0, 1.0)
                                    * 255.0)
                                    .round() as u8;
                                out[off + 3] = 255;
                            }
                            2 => {
                                let k = if calibrated_depth {
                                    1.0 - ((z - depth_near) / (depth_far - depth_near))
                                        .clamp(0.0, 1.0)
                                } else {
                                    let ratio = (z / (focus_dist * 1.07).max(0.001)).abs();
                                    1.0 / (1.0 + ratio.powf(2.4))
                                };
                                let v = (k.clamp(0.0, 1.0) * 255.0).round() as u8;
                                out[off] = v;
                                out[off + 1] = v;
                                out[off + 2] = v;
                                out[off + 3] = 255;
                            }
                            3 => {
                                out[off] = (matte[0] * 255.0).round() as u8;
                                out[off + 1] = (matte[1] * 255.0).round() as u8;
                                out[off + 2] = (matte[2] * 255.0).round() as u8;
                                out[off + 3] = 255;
                            }
                            4 => {
                                out[off] = normal_rgb[0];
                                out[off + 1] = normal_rgb[1];
                                out[off + 2] = normal_rgb[2];
                                out[off + 3] = 255;
                            }
                            _ => {
                                let mut surf_rgb = rgb;
                                if draw_grid {
                                    let pix_x = (x as f32) - 0.5 * wf;
                                    let pix_y = (y as f32) - 0.5 * hf;
                                    let wp = origin + forward * z + right * (pix_x * z * inv_focal)
                                        - up * (pix_y * z * inv_focal);
                                    let z_px = 1.0 / (inv_z + inv_z_dx).max(1e-6);
                                    let z_py = 1.0 / (inv_z + inv_z_dy).max(1e-6);
                                    let wp_dx = origin
                                        + forward * z_px
                                        + right * ((pix_x + 1.0) * z_px * inv_focal)
                                        - up * (pix_y * z_px * inv_focal)
                                        - wp;
                                    let wp_dy = origin
                                        + forward * z_py
                                        + right * (pix_x * z_py * inv_focal)
                                        - up * ((pix_y + 1.0) * z_py * inv_focal)
                                        - wp;
                                    let fw_x = (wp_dx.x.abs() + wp_dy.x.abs()).max(1e-5);
                                    let fw_z = (wp_dx.z.abs() + wp_dy.z.abs()).max(1e-5);
                                    let g =
                                        ground_grid_factor(wp.x, wp.z, fw_x, fw_z, grid_spacing);
                                    surf_rgb = [
                                        surf_rgb[0] * (1.0 - 0.38 * g),
                                        surf_rgb[1] * (1.0 - 0.38 * g),
                                        surf_rgb[2] * (1.0 - 0.38 * g),
                                    ];
                                }
                                let mut haze = z / (z + far_fog);
                                haze = haze * haze * (2.0 - haze);
                                if group == 0 {
                                    haze = (1.7 * haze).clamp(0.0, 1.0);
                                }
                                out[off] = (surf_rgb[0] + (horizon[0] - surf_rgb[0]) * haze)
                                    .floor()
                                    .clamp(0.0, 255.0)
                                    as u8;
                                out[off + 1] = (surf_rgb[1] + (horizon[1] - surf_rgb[1]) * haze)
                                    .floor()
                                    .clamp(0.0, 255.0)
                                    as u8;
                                out[off + 2] = (surf_rgb[2] + (horizon[2] - surf_rgb[2]) * haze)
                                    .floor()
                                    .clamp(0.0, 255.0)
                                    as u8;
                                out[off + 3] = 255;
                            }
                        }
                    }
                }
                e0 += d0_x;
                e1 += d1_x;
                e2 += d2_x;
            }
            e0_row += d0_y;
            e1_row += d1_y;
            e2_row += d2_y;
        }
    }
}

#[inline]
fn unpack_color(k: u32) -> [f32; 3] {
    [
        ((k >> 16) & 255) as f32,
        ((k >> 8) & 255) as f32,
        (k & 255) as f32,
    ]
}

#[inline]
fn cast_shadow(p: Vec3, light: Vec3, ground_y: f32) -> Vec3 {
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
fn ground_grid_factor(wp_x: f32, wp_z: f32, fw_x: f32, fw_z: f32, spacing: f32) -> f32 {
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

#[allow(clippy::too_many_arguments)]
#[inline]
fn project_screen(
    p: Vec3,
    z: f32,
    origin: Vec3,
    right: Vec3,
    up: Vec3,
    focal_px: f32,
    wf: f32,
    hf: f32,
) -> [f32; 2] {
    let d = p - origin;
    let inv_z = 1.0 / z;
    [
        d.dot(right) * focal_px * inv_z + 0.5 + 0.5 * wf,
        -d.dot(up) * focal_px * inv_z + 0.5 + 0.5 * hf,
    ]
}

#[inline]
fn edge(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    (p[0] - a[0]) * (b[1] - a[1]) - (p[1] - a[1]) * (b[0] - a[0])
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let diff = edge1 - edge0;
    if diff.abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / diff).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn matte_color(g: u32) -> [f32; 3] {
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

fn clip_near(input: &[ClipVert; 3], near: f32, output: &mut [ClipVert; 4]) -> usize {
    let mut out_len = 0usize;
    let mut prev = input[2];
    let mut prev_in = prev.z_view >= near;
    for &curr in input {
        let curr_in = curr.z_view >= near;
        if curr_in != prev_in {
            let denom = curr.z_view - prev.z_view;
            let t = if denom.abs() < 1e-8 {
                0.0
            } else {
                ((near - prev.z_view) / denom).clamp(0.0, 1.0)
            };
            output[out_len] = ClipVert {
                pos: prev.pos.lerp(curr.pos, t),
                z_view: near,
                w: [
                    prev.w[0] + (curr.w[0] - prev.w[0]) * t,
                    prev.w[1] + (curr.w[1] - prev.w[1]) * t,
                    prev.w[2] + (curr.w[2] - prev.w[2]) * t,
                ],
            };
            out_len += 1;
        }
        if curr_in {
            output[out_len] = curr;
            out_len += 1;
        }
        prev = curr;
        prev_in = curr_in;
    }
    out_len
}

/// Apply composition guides matching `apply_guides()` in `src/shader/preview.wgsl`.
fn apply_guides(out: &mut [u8], w: usize, h: usize) {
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

    let blend = |out: &mut [u8], idx: usize, col: [f32; 3], alpha: f32| {
        for c in 0..3 {
            let base = out[idx + c] as f32 / 255.0;
            let v = base + (col[c] - base) * alpha;
            out[idx + c] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    };

    for y in 0..h as i32 {
        let on_third_y = y == y1 || y == y2;
        let on_safe_y = y == sy0 || y == sy1;
        for x in 0..w as i32 {
            let idx = ((y as usize) * w + (x as usize)) * 4;
            let on_third = x == x1 || x == x2 || on_third_y;
            let on_safe_box = ((x == sx0 || x == sx1) && y >= sy0 && y <= sy1)
                || (on_safe_y && x >= sx0 && x <= sx1);
            let on_cross = ((x - cx).abs() <= 12 && y == cy) || ((y - cy).abs() <= 12 && x == cx);

            if on_safe_box {
                blend(out, idx, [0.95, 0.96, 0.98], 0.35);
            }
            if on_third {
                blend(out, idx, [0.95, 0.96, 0.98], 0.45);
            }
            if on_cross {
                blend(out, idx, [1.0, 0.45, 0.16], 0.85);
            }
        }
    }
}
