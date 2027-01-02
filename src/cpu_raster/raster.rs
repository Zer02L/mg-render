use glam::Vec3;

use crate::scene::CameraUniforms;

use super::passes::{raster_depth, raster_guide, raster_matte, raster_normal, raster_wire};
use super::shadow_map::CpuShadowMap;

pub(crate) struct FrameContext {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) wf: f32,
    pub(crate) hf: f32,
    pub(crate) pass_id: u32,
    pub(crate) guides: bool,
    pub(crate) clean_filter: bool,
    pub(crate) pbr: bool,
    pub(crate) transparent_bg: bool,
    pub(crate) ground_y: f32,
    pub(crate) grid_spacing: f32,
    pub(crate) depth_near: f32,
    pub(crate) depth_far: f32,
    pub(crate) calibrated_depth: bool,
    pub(crate) origin: Vec3,
    pub(crate) focus_dist: f32,
    pub(crate) forward: Vec3,
    pub(crate) near: f32,
    pub(crate) right: Vec3,
    pub(crate) up: Vec3,
    pub(crate) focal_px: f32,
    pub(crate) inv_focal: f32,
    pub(crate) far_fog: f32,
    pub(crate) sun: Vec3,
    pub(crate) draw_shadows: bool,
    pub(crate) horizon: [f32; 3],
    pub(crate) zenith: [f32; 3],
    pub(crate) ground_rgb: [f32; 3],
    pub(crate) ground_is_ink: bool,
}

impl FrameContext {
    pub(crate) fn from_uniforms(width: u32, height: u32, u: &CameraUniforms) -> Self {
        let focal_px = u.horizontal[3];
        let depth_near = u.extra[2];
        let depth_far = u.extra[3];
        Self {
            width: width as usize,
            height: height as usize,
            wf: width as f32,
            hf: height as f32,
            pass_id: u.settings[0],
            guides: (u.settings[3] & 1) != 0,
            clean_filter: (u.settings[3] & 2) != 0,
            pbr: (u.settings[3] & 4) != 0,
            transparent_bg: (u.settings[3] & 8) != 0,
            ground_y: u.extra[0],
            grid_spacing: u.extra[1],
            depth_near,
            depth_far,
            calibrated_depth: depth_far > depth_near && depth_far > 0.0,
            origin: Vec3::new(u.origin[0], u.origin[1], u.origin[2]),
            focus_dist: u.origin[3],
            forward: Vec3::new(u.forward[0], u.forward[1], u.forward[2]),
            near: u.forward[3],
            right: Vec3::new(u.horizontal[0], u.horizontal[1], u.horizontal[2]),
            up: Vec3::new(u.vertical[0], u.vertical[1], u.vertical[2]),
            focal_px,
            inv_focal: 1.0 / focal_px,
            far_fog: u.vertical[3],
            sun: Vec3::new(u.light[0], u.light[1], u.light[2]),
            draw_shadows: u.light[3] > 0.0,
            horizon: [u.horizon[0], u.horizon[1], u.horizon[2]],
            zenith: [u.zenith[0], u.zenith[1], u.zenith[2]],
            ground_rgb: [u.ground_color[0], u.ground_color[1], u.ground_color[2]],
            ground_is_ink: u.ground_color[3] > 0.5,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ClipVert {
    pub(crate) pos: Vec3,
    pub(crate) z_view: f32,
    pub(crate) w: [f32; 3],
    pub(crate) rgb: [f32; 3],
    pub(crate) normal: Vec3,
}

impl ClipVert {
    pub(crate) const ZERO: Self = Self {
        pos: Vec3::ZERO,
        z_view: 0.0,
        w: [0.0; 3],
        rgb: [0.0; 3],
        normal: Vec3::Y,
    };
}

pub(crate) struct TriInput {
    pub(crate) verts: [ClipVert; 3],
    pub(crate) flat_shading: bool,
    pub(crate) group: u32,
    pub(crate) is_ink: bool,
    pub(crate) geom_normal: Vec3,
    pub(crate) unlit_rgb: [f32; 3],
    pub(crate) pbr_flags: u32,
}

pub(super) struct TriSetup {
    pub(super) min_x: i32,
    pub(super) max_x: i32,
    pub(super) min_y: i32,
    pub(super) max_y: i32,
    pub(super) d0_x: f32,
    pub(super) d1_x: f32,
    pub(super) d2_x: f32,
    pub(super) d0_y: f32,
    pub(super) d1_y: f32,
    pub(super) d2_y: f32,
    pub(super) e0_start: f32,
    pub(super) e1_start: f32,
    pub(super) e2_start: f32,
    pub(super) inv_area: f32,
    pub(super) inv_z: [f32; 3],
    pub(super) inv_z_start: f32,
    pub(super) inv_z_dx: f32,
    pub(super) inv_z_dy: f32,
    pub(super) w: [[f32; 3]; 3],
    pub(super) rgb: [[f32; 3]; 3],
    pub(super) n: [Vec3; 3],
    pub(super) b0_dx: f32,
    pub(super) b1_dx: f32,
    pub(super) b2_dx: f32,
    pub(super) b0_dy: f32,
    pub(super) b1_dy: f32,
    pub(super) b2_dy: f32,
}

#[inline]
pub(crate) fn project_screen(p: Vec3, z: f32, ctx: &FrameContext) -> [f32; 2] {
    let d = p - ctx.origin;
    let inv_z = 1.0 / z;
    [
        d.dot(ctx.right) * ctx.focal_px * inv_z + 0.5 + 0.5 * ctx.wf,
        -d.dot(ctx.up) * ctx.focal_px * inv_z + 0.5 + 0.5 * ctx.hf,
    ]
}

#[inline]
pub(crate) fn edge(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    (p[0] - a[0]) * (b[1] - a[1]) - (p[1] - a[1]) * (b[0] - a[0])
}

pub(crate) fn clip_near(input: &[ClipVert; 3], near: f32, output: &mut [ClipVert; 4]) -> usize {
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
                rgb: [
                    prev.rgb[0] + (curr.rgb[0] - prev.rgb[0]) * t,
                    prev.rgb[1] + (curr.rgb[1] - prev.rgb[1]) * t,
                    prev.rgb[2] + (curr.rgb[2] - prev.rgb[2]) * t,
                ],
                normal: prev.normal.lerp(curr.normal, t),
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

/// Clip a triangle against the near plane and rasterize 0, 1, or 2 resulting triangles.
#[allow(
    clippy::too_many_arguments,
    reason = "hot triangle setup/rasterizer function keeps scalar args in registers"
)]
#[inline]
pub(crate) fn rasterize_clipped_tri(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    shadow_map: Option<&CpuShadowMap>,
    verts: [ClipVert; 3],
    flat_shading: bool,
    group: u32,
    is_ink: bool,
    geom_normal: Vec3,
    unlit_rgb: [f32; 3],
    pbr_flags: u32,
) {
    let z0 = verts[0].z_view;
    let z1 = verts[1].z_view;
    let z2 = verts[2].z_view;
    if z0 < ctx.near && z1 < ctx.near && z2 < ctx.near {
        return;
    }
    if z0 >= ctx.near && z1 >= ctx.near && z2 >= ctx.near {
        rasterize_screen_tri(
            zbuf,
            out,
            ctx,
            shadow_map,
            &TriInput {
                verts,
                flat_shading,
                group,
                is_ink,
                geom_normal,
                unlit_rgb,
                pbr_flags,
            },
        );
        return;
    }
    let mut clip_out = [ClipVert::ZERO; 4];
    let count = clip_near(&verts, ctx.near, &mut clip_out);
    if count >= 3 {
        rasterize_screen_tri(
            zbuf,
            out,
            ctx,
            shadow_map,
            &TriInput {
                verts: [clip_out[0], clip_out[1], clip_out[2]],
                flat_shading,
                group,
                is_ink,
                geom_normal,
                unlit_rgb,
                pbr_flags,
            },
        );
    }
    if count == 4 {
        rasterize_screen_tri(
            zbuf,
            out,
            ctx,
            shadow_map,
            &TriInput {
                verts: [clip_out[0], clip_out[2], clip_out[3]],
                flat_shading,
                group,
                is_ink,
                geom_normal,
                unlit_rgb,
                pbr_flags,
            },
        );
    }
}

pub(crate) fn rasterize_screen_tri(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    shadow_map: Option<&CpuShadowMap>,
    tri: &TriInput,
) {
    let v0 = tri.verts[0];
    let v1 = tri.verts[1];
    let v2 = tri.verts[2];

    let s0 = project_screen(v0.pos, v0.z_view, ctx);
    let s1 = project_screen(v1.pos, v1.z_view, ctx);
    let s2 = project_screen(v2.pos, v2.z_view, ctx);

    let mut area = edge(s0, s1, s2);
    if !area.is_finite() || area.abs() < 1e-4 {
        return;
    }

    let (s0, s1, s2, c0, c1, c2) = if area < 0.0 {
        area = -area;
        (s0, s2, s1, v0, v2, v1)
    } else {
        (s0, s1, s2, v0, v1, v2)
    };
    let inv_area = 1.0 / area;

    let min_x = s0[0].min(s1[0]).min(s2[0]).floor().max(0.0) as i32;
    let max_x = s0[0].max(s1[0]).max(s2[0]).ceil().min(ctx.wf - 1.0) as i32;
    let min_y = s0[1].min(s1[1]).min(s2[1]).floor().max(0.0) as i32;
    let max_y = s0[1].max(s1[1]).max(s2[1]).ceil().min(ctx.hf - 1.0) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }

    let inv_z = [1.0 / c0.z_view, 1.0 / c1.z_view, 1.0 / c2.z_view];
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
    let start_p = [min_x as f32 + 0.5, min_y as f32 + 0.5];
    let e0_start = edge(s1, s2, start_p);
    let e1_start = edge(s2, s0, start_p);
    let e2_start = edge(s0, s1, start_p);

    let s = TriSetup {
        min_x,
        max_x,
        min_y,
        max_y,
        d0_x,
        d1_x,
        d2_x,
        d0_y,
        d1_y,
        d2_y,
        e0_start,
        e1_start,
        e2_start,
        inv_area,
        inv_z,
        inv_z_start: (e0_start * inv_z[0] + e1_start * inv_z[1] + e2_start * inv_z[2]) * inv_area,
        inv_z_dx: b0_dx * inv_z[0] + b1_dx * inv_z[1] + b2_dx * inv_z[2],
        inv_z_dy: b0_dy * inv_z[0] + b1_dy * inv_z[1] + b2_dy * inv_z[2],
        w: [c0.w, c1.w, c2.w],
        rgb: [c0.rgb, c1.rgb, c2.rgb],
        n: [c0.normal, c1.normal, c2.normal],
        b0_dx,
        b1_dx,
        b2_dx,
        b0_dy,
        b1_dy,
        b2_dy,
    };

    // Hoist pass dispatch outside the pixel loop so each pass runs a tight monomorphic loop.
    match ctx.pass_id {
        1 => raster_wire(zbuf, out, ctx, &s, tri.group, tri.flat_shading, tri.is_ink),
        2 => raster_depth(zbuf, out, ctx, &s),
        3 => raster_matte(zbuf, out, ctx, &s, tri.group),
        4 => raster_normal(zbuf, out, ctx, &s, tri.flat_shading),
        _ => {
            let draw_grid = tri.group == 0 && ctx.grid_spacing > 0.0;
            raster_guide(
                zbuf,
                out,
                ctx,
                shadow_map,
                &s,
                tri.group,
                tri.flat_shading,
                tri.is_ink,
                draw_grid,
                tri.geom_normal,
                tri.unlit_rgb,
                tri.pbr_flags,
            );
        }
    }
}
