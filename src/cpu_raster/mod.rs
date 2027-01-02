//! Pure-Rust reversed-Z software rasterizer matching `src/shader/preview.wgsl` across all 6 passes.

mod passes;
mod raster;
mod shading;
mod shadow_map;

use anyhow::Result;
use glam::{Mat3, Vec3};

use crate::assets::AssetRegistry;
use crate::common::AdapterReport;
use crate::scene::{
    CPU_SHADOW_MAP_RES, CameraUniforms, INST_FLAG_CAST_SHADOW, INST_FLAG_OVERRIDE_COLOR,
    MESH_TRI_SMOOTH_NORMAL, SceneInstance, ShadowMode, Triangle, aabb_corners,
    compute_shadow_uniforms, decode_oct_normal, normal_matrix,
};

use raster::{
    ClipVert, FrameContext, TriInput, clip_near, edge, project_screen, rasterize_clipped_tri,
    rasterize_screen_tri,
};
use shading::{
    apply_guides, cast_shadow, compose_edge, shade_shadow_rgb, shade_vertex_rgb, unpack_rgb,
};
use shadow_map::CpuShadowMap;

/// Pure-Rust software rasterizer matching `src/shader/preview.wgsl` and `edge.wgsl` across all
/// 7 passes (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`, `edge`) plus `--guides`.
/// Used on GPU-less hosts or when `--cpu-raster` is requested.
pub struct CpuRasterizer {
    width: u32,
    height: u32,
    zbuf: Vec<f32>,
    edge_scratch: Option<[Vec<u8>; 3]>,
    shadow_map: Option<CpuShadowMap>,
    shadow_mode: ShadowMode,
    adapter_info: AdapterReport,
}

impl CpuRasterizer {
    pub fn new(width: u32, height: u32) -> Self {
        let pixels = (width as usize) * (height as usize);
        Self {
            width,
            height,
            zbuf: vec![0.0; pixels],
            edge_scratch: None,
            shadow_map: None,
            shadow_mode: ShadowMode::Planar,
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

    pub fn set_shadow_mode(&mut self, mode: ShadowMode) {
        self.shadow_mode = mode;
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
        instances: &[SceneInstance],
        registry: &AssetRegistry,
    ) -> Result<Vec<u8>> {
        let mut out = vec![0u8; (self.width as usize) * (self.height as usize) * 4];
        self.render_into(uniforms, triangles, instances, registry, &mut out);
        Ok(out)
    }

    pub fn render_into(
        &mut self,
        u: &CameraUniforms,
        triangles: &[Triangle],
        instances: &[SceneInstance],
        registry: &AssetRegistry,
        out: &mut [u8],
    ) {
        if u.settings[0] == 5 {
            let bytes = (self.width as usize) * (self.height as usize) * 4;
            let mut scratch = self
                .edge_scratch
                .take()
                .unwrap_or_else(|| [vec![0u8; bytes], vec![0u8; bytes], vec![0u8; bytes]]);
            for (slot, pass_id) in [2u32, 4u32, 3u32].into_iter().enumerate() {
                let mut sub_u = *u;
                sub_u.settings[0] = pass_id;
                sub_u.settings[1] = 0;
                sub_u.settings[3] = 0;
                sub_u.light[3] = 0.0;
                scratch[slot].resize(bytes, 0);
                self.render_into(&sub_u, triangles, instances, registry, &mut scratch[slot]);
            }
            compose_edge(
                &scratch[0],
                &scratch[1],
                &scratch[2],
                self.width,
                self.height,
                out,
            );
            self.edge_scratch = Some(scratch);
            return;
        }

        let ctx = FrameContext::from_uniforms(self.width, self.height, u);

        self.zbuf.fill(0.0);
        fill_sky(&ctx, out);

        let reg_guard = (!instances.is_empty()).then(|| registry.read());

        let use_shadow_map = self.shadow_mode == ShadowMode::Map
            && ctx.pass_id == 0
            && !ctx.clean_filter
            && ctx.draw_shadows;
        if use_shadow_map {
            let su = compute_shadow_uniforms(u, CPU_SHADOW_MAP_RES, true);
            let sm = self.shadow_map.get_or_insert_with(CpuShadowMap::new);
            sm.clear_and_render(su, ctx.clean_filter, triangles, instances, registry);
        }
        let active_shadow_map = use_shadow_map.then_some(self.shadow_map.as_ref()).flatten();

        if ctx.draw_shadows && self.shadow_mode == ShadowMode::Planar {
            for tri in triangles {
                let g = tri.group;
                if ctx.clean_filter && (2..=10).contains(&g) {
                    continue;
                }
                if g <= 1 || g == 10 || g == 11 || g == 13 {
                    continue;
                }
                try_rasterize_shadow_tri(
                    &mut self.zbuf,
                    out,
                    &ctx,
                    Vec3::from_array(tri.a),
                    Vec3::from_array(tri.b),
                    Vec3::from_array(tri.c),
                );
            }

            if let Some(ref reg) = reg_guard {
                for inst in instances {
                    let g = inst.data.group;
                    if (inst.data.flags & INST_FLAG_CAST_SHADOW) == 0
                        || (ctx.clean_filter && (2..=10).contains(&g))
                        || g <= 1
                        || g == 10
                        || g == 11
                        || g == 13
                    {
                        continue;
                    }
                    let mesh = &reg.meshes[inst.mesh_id.0 as usize];
                    let (basis, trans) = instance_transform(&inst.data.model);
                    let (mut inst_min_y, mut inst_max_y) = (f32::INFINITY, f32::NEG_INFINITY);
                    for corner in aabb_corners(mesh.aabb_min, mesh.aabb_max) {
                        let y = (basis * corner + trans).y;
                        inst_min_y = inst_min_y.min(y);
                        inst_max_y = inst_max_y.max(y);
                    }
                    if inst_max_y < ctx.ground_y + 0.015 || inst_min_y > ctx.ground_y + 12.0 {
                        continue;
                    }
                    let start = inst.data.tri_offset as usize;
                    let end = start + inst.tri_count as usize;
                    for tri in &reg.all_triangles[start..end] {
                        try_rasterize_shadow_tri(
                            &mut self.zbuf,
                            out,
                            &ctx,
                            basis * Vec3::from_array(tri.a) + trans,
                            basis * Vec3::from_array(tri.b) + trans,
                            basis * Vec3::from_array(tri.c) + trans,
                        );
                    }
                }
            }
        }

        // Main surface pass (immediate triangles).
        for tri in triangles {
            if ctx.clean_filter && (2..=10).contains(&tri.group) {
                continue;
            }
            let a = Vec3::from_array(tri.a);
            let b = Vec3::from_array(tri.b);
            let c = Vec3::from_array(tri.c);
            let za = (a - ctx.origin).dot(ctx.forward);
            let zb = (b - ctx.origin).dot(ctx.forward);
            let zc = (c - ctx.origin).dot(ctx.forward);
            if za < ctx.near && zb < ctx.near && zc < ctx.near {
                continue;
            }

            let raw_n = (b - a).cross(c - a);
            let mut n = raw_n / raw_n.length().max(1e-10);
            if n.dot(a - ctx.origin) > 0.0 {
                n = -n;
            }
            let is_ink = tri.color >= 0x0100_0000;
            let unlit = unpack_rgb(tri.color);
            let rgb = shade_vertex_rgb(unlit, n, ctx.sun, is_ink);
            rasterize_clipped_tri(
                &mut self.zbuf,
                out,
                &ctx,
                active_shadow_map,
                [
                    ClipVert {
                        pos: a,
                        z_view: za,
                        w: [1.0, 0.0, 0.0],
                        rgb,
                        normal: n,
                    },
                    ClipVert {
                        pos: b,
                        z_view: zb,
                        w: [0.0, 1.0, 0.0],
                        rgb,
                        normal: n,
                    },
                    ClipVert {
                        pos: c,
                        z_view: zc,
                        w: [0.0, 0.0, 1.0],
                        rgb,
                        normal: n,
                    },
                ],
                true,
                tri.group,
                is_ink,
                n,
                unlit,
                0,
            );
        }

        // Instanced retained meshes pass (mirrors `vs_instanced`).
        if let Some(ref reg) = reg_guard {
            for inst in instances {
                let g = inst.data.group;
                if ctx.clean_filter && (2..=10).contains(&g) {
                    continue;
                }
                let mesh = &reg.meshes[inst.mesh_id.0 as usize];
                let (basis, trans) = instance_transform(&inst.data.model);
                if !instance_box_potentially_visible(
                    mesh.aabb_min,
                    mesh.aabb_max,
                    basis,
                    trans,
                    &ctx,
                ) {
                    continue;
                }

                let normal_mat = normal_matrix(basis);
                let tint_ink = inst.data.tint >= 0x0100_0000;
                let override_col = (inst.data.flags & INST_FLAG_OVERRIDE_COLOR) != 0;
                let tint_rgb = unpack_rgb(inst.data.tint);
                let start = inst.data.tri_offset as usize;
                let end = start + inst.tri_count as usize;

                for tri in &reg.all_triangles[start..end] {
                    let wa = basis * Vec3::from_array(tri.a) + trans;
                    let wb = basis * Vec3::from_array(tri.b) + trans;
                    let wc = basis * Vec3::from_array(tri.c) + trans;
                    let za = (wa - ctx.origin).dot(ctx.forward);
                    let zb = (wb - ctx.origin).dot(ctx.forward);
                    let zc = (wc - ctx.origin).dot(ctx.forward);
                    if za < ctx.near && zb < ctx.near && zc < ctx.near {
                        continue;
                    }

                    let raw_n = (wb - wa).cross(wc - wa);
                    let mut fn_vec = raw_n / raw_n.length().max(1e-10);
                    if fn_vec.dot(wa - ctx.origin) > 0.0 {
                        fn_vec = -fn_vec;
                    }

                    let base_col = if !override_col && !tint_ink {
                        let tc = unpack_rgb(tri.color);
                        [
                            tc[0] * tint_rgb[0] / 255.0,
                            tc[1] * tint_rgb[1] / 255.0,
                            tc[2] * tint_rgb[2] / 255.0,
                        ]
                    } else {
                        tint_rgb
                    };
                    let is_ink = tint_ink || (!override_col && tri.color >= 0x0100_0000);
                    let smooth = (tri.flags & MESH_TRI_SMOOTH_NORMAL) != 0;

                    let (ns, rgbs, flat_shading) = if smooth {
                        let tx = |packed: u32| {
                            let vn = normal_mat * decode_oct_normal(packed);
                            let vn_len = vn.length();
                            if vn_len > 1e-8 {
                                let mut n = vn / vn_len;
                                if n.dot(fn_vec) < 0.0 {
                                    n = -n;
                                }
                                n
                            } else {
                                fn_vec
                            }
                        };
                        let n0 = tx(tri.na);
                        let n1 = tx(tri.nb);
                        let n2 = tx(tri.nc);
                        ([n0, n1, n2], [base_col, base_col, base_col], false)
                    } else {
                        let c = shade_vertex_rgb(base_col, fn_vec, ctx.sun, is_ink);
                        ([fn_vec; 3], [c; 3], true)
                    };

                    rasterize_clipped_tri(
                        &mut self.zbuf,
                        out,
                        &ctx,
                        active_shadow_map,
                        [
                            ClipVert {
                                pos: wa,
                                z_view: za,
                                w: [1.0, 0.0, 0.0],
                                rgb: rgbs[0],
                                normal: ns[0],
                            },
                            ClipVert {
                                pos: wb,
                                z_view: zb,
                                w: [0.0, 1.0, 0.0],
                                rgb: rgbs[1],
                                normal: ns[1],
                            },
                            ClipVert {
                                pos: wc,
                                z_view: zc,
                                w: [0.0, 0.0, 1.0],
                                rgb: rgbs[2],
                                normal: ns[2],
                            },
                        ],
                        flat_shading,
                        g,
                        is_ink,
                        fn_vec,
                        base_col,
                        inst.data.flags & (crate::scene::INST_FLAG_PBR | 0xFFFF_0000),
                    );
                }
            }
        }

        if ctx.guides {
            apply_guides(out, ctx.width, ctx.height);
        }
    }
}

/// Lightweight depth+group-ID software rasterizer for low-resolution occlusion telemetry.
/// Writes semantic group IDs (`0..=254`, background `255`) without shading, sky, or overlays.
#[allow(
    clippy::too_many_arguments,
    reason = "mirrors GPU renderer pass parameters for parity"
)]
pub(crate) fn rasterize_group_ids(
    width: u32,
    height: u32,
    u: &CameraUniforms,
    triangles: &[Triangle],
    instances: &[SceneInstance],
    registry: &AssetRegistry,
    filter_group: Option<u32>,
    zbuf: &mut [f32],
    ids: &mut [u8],
) {
    let ctx = FrameContext::from_uniforms(width, height, u);
    let total = ctx.width * ctx.height;
    zbuf[..total].fill(0.0);
    ids[..total].fill(u8::MAX);

    let mut raster_tri = |a: Vec3, b: Vec3, c: Vec3, g: u32| {
        let za = (a - ctx.origin).dot(ctx.forward);
        let zb = (b - ctx.origin).dot(ctx.forward);
        let zc = (c - ctx.origin).dot(ctx.forward);
        if za < ctx.near && zb < ctx.near && zc < ctx.near {
            return;
        }
        let gid = g.min(254) as u8;
        let verts = [
            ClipVert {
                pos: a,
                z_view: za,
                w: [0.0; 3],
                rgb: [0.0; 3],
                normal: Vec3::Y,
            },
            ClipVert {
                pos: b,
                z_view: zb,
                w: [0.0; 3],
                rgb: [0.0; 3],
                normal: Vec3::Y,
            },
            ClipVert {
                pos: c,
                z_view: zc,
                w: [0.0; 3],
                rgb: [0.0; 3],
                normal: Vec3::Y,
            },
        ];
        let mut draw_screen = |v0: ClipVert, v1: ClipVert, v2: ClipVert| {
            let s0 = project_screen(v0.pos, v0.z_view, &ctx);
            let s1 = project_screen(v1.pos, v1.z_view, &ctx);
            let s2 = project_screen(v2.pos, v2.z_view, &ctx);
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
            let iz0 = (1.0 / c0.z_view) * inv_area;
            let iz1 = (1.0 / c1.z_view) * inv_area;
            let iz2 = (1.0 / c2.z_view) * inv_area;
            let d0_x = s2[1] - s1[1];
            let d1_x = s0[1] - s2[1];
            let d2_x = s1[1] - s0[1];
            let d0_y = s1[0] - s2[0];
            let d1_y = s2[0] - s0[0];
            let d2_y = s0[0] - s1[0];
            let start_p = [min_x as f32 + 0.5, min_y as f32 + 0.5];
            let mut e0_row = edge(s1, s2, start_p);
            let mut e1_row = edge(s2, s0, start_p);
            let mut e2_row = edge(s0, s1, start_p);
            for y in min_y..=max_y {
                let (mut e0, mut e1, mut e2) = (e0_row, e1_row, e2_row);
                let row = (y as usize) * ctx.width;
                for x in min_x..=max_x {
                    if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                        let depth_rev = ctx.near * (e0 * iz0 + e1 * iz1 + e2 * iz2);
                        let px = row + (x as usize);
                        if depth_rev >= zbuf[px] && depth_rev > 0.0 {
                            zbuf[px] = depth_rev;
                            ids[px] = gid;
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
        };

        if za >= ctx.near && zb >= ctx.near && zc >= ctx.near {
            draw_screen(verts[0], verts[1], verts[2]);
        } else {
            let mut clip_out = [ClipVert::ZERO; 4];
            let count = clip_near(&verts, ctx.near, &mut clip_out);
            if count >= 3 {
                draw_screen(clip_out[0], clip_out[1], clip_out[2]);
            }
            if count == 4 {
                draw_screen(clip_out[0], clip_out[2], clip_out[3]);
            }
        }
    };

    for tri in triangles {
        if let Some(fg) = filter_group
            && tri.group != fg
        {
            continue;
        }
        raster_tri(
            Vec3::from_array(tri.a),
            Vec3::from_array(tri.b),
            Vec3::from_array(tri.c),
            tri.group,
        );
    }

    if !instances.is_empty() {
        let reg = registry.read();
        for inst in instances {
            let g = inst.data.group;
            if let Some(fg) = filter_group
                && g != fg
            {
                continue;
            }
            let mesh = &reg.meshes[inst.mesh_id.0 as usize];
            let (basis, trans) = instance_transform(&inst.data.model);
            if !instance_box_potentially_visible(mesh.aabb_min, mesh.aabb_max, basis, trans, &ctx) {
                continue;
            }
            let start = inst.data.tri_offset as usize;
            let end = start + inst.tri_count as usize;
            for tri in &reg.all_triangles[start..end] {
                raster_tri(
                    basis * Vec3::from_array(tri.a) + trans,
                    basis * Vec3::from_array(tri.b) + trans,
                    basis * Vec3::from_array(tri.c) + trans,
                    g,
                );
            }
        }
    }
}

#[inline]
fn instance_transform(m: &[[f32; 4]; 4]) -> (Mat3, Vec3) {
    let basis = Mat3::from_cols(
        Vec3::new(m[0][0], m[0][1], m[0][2]),
        Vec3::new(m[1][0], m[1][1], m[1][2]),
        Vec3::new(m[2][0], m[2][1], m[2][2]),
    );
    let trans = Vec3::new(m[3][0], m[3][1], m[3][2]);
    (basis, trans)
}

#[inline]
fn instance_box_potentially_visible(
    aabb_min: Vec3,
    aabb_max: Vec3,
    basis: Mat3,
    trans: Vec3,
    ctx: &FrameContext,
) -> bool {
    let mut in_front = 0u32;
    let mut min_sx = f32::INFINITY;
    let mut min_sy = f32::INFINITY;
    let mut max_sx = f32::NEG_INFINITY;
    let mut max_sy = f32::NEG_INFINITY;

    for corner in aabb_corners(aabb_min, aabb_max) {
        let wc = basis * corner + trans;
        let z = (wc - ctx.origin).dot(ctx.forward);
        if z >= ctx.near {
            in_front += 1;
            let s = project_screen(wc, z, ctx);
            min_sx = min_sx.min(s[0]);
            min_sy = min_sy.min(s[1]);
            max_sx = max_sx.max(s[0]);
            max_sy = max_sy.max(s[1]);
        }
    }
    if in_front == 0 {
        return false;
    }
    if in_front == 8 {
        return !(max_sx < -1.0 || min_sx > ctx.wf + 1.0 || max_sy < -1.0 || min_sy > ctx.hf + 1.0);
    }
    true
}

#[inline]
fn try_rasterize_shadow_tri(
    zbuf: &mut [f32],
    out: &mut [u8],
    ctx: &FrameContext,
    a: Vec3,
    b: Vec3,
    c: Vec3,
) {
    let min_y = a.y.min(b.y.min(c.y));
    let max_y = a.y.max(b.y.max(c.y));
    if max_y > ctx.ground_y + 12.0 || max_y < ctx.ground_y + 0.015 || min_y < ctx.ground_y - 1.0 {
        return;
    }
    let sa = cast_shadow(a, ctx.sun, ctx.ground_y);
    let sb = cast_shadow(b, ctx.sun, ctx.ground_y);
    let sc = cast_shadow(c, ctx.sun, ctx.ground_y);
    let za = (sa - ctx.origin).dot(ctx.forward);
    let zb = (sb - ctx.origin).dot(ctx.forward);
    let zc = (sc - ctx.origin).dot(ctx.forward);
    if za < ctx.near || zb < ctx.near || zc < ctx.near {
        return;
    }
    let shadow_rgb = shade_shadow_rgb(ctx.ground_rgb, ctx.sun, ctx.ground_is_ink);
    rasterize_screen_tri(
        zbuf,
        out,
        ctx,
        None,
        &TriInput {
            verts: [
                ClipVert {
                    pos: sa,
                    z_view: za,
                    w: [1.0, 0.0, 0.0],
                    rgb: shadow_rgb,
                    normal: Vec3::Y,
                },
                ClipVert {
                    pos: sb,
                    z_view: zb,
                    w: [0.0, 1.0, 0.0],
                    rgb: shadow_rgb,
                    normal: Vec3::Y,
                },
                ClipVert {
                    pos: sc,
                    z_view: zc,
                    w: [0.0, 0.0, 1.0],
                    rgb: shadow_rgb,
                    normal: Vec3::Y,
                },
            ],
            flat_shading: true,
            group: 0,
            is_ink: ctx.ground_is_ink,
            geom_normal: Vec3::Y,
            unlit_rgb: ctx.ground_rgb,
            pbr_flags: 0,
        },
    );
}

fn fill_sky(ctx: &FrameContext, out: &mut [u8]) {
    if ctx.pass_id == 1 {
        let px = [
            (0.043_f32 * 255.0).round() as u8,
            (0.064_f32 * 255.0).round() as u8,
            (0.081_f32 * 255.0).round() as u8,
            255,
        ];
        for dst in out.as_chunks_mut::<4>().0 {
            dst.copy_from_slice(&px);
        }
        return;
    }
    if ctx.pass_id == 4 {
        for dst in out.as_chunks_mut::<4>().0 {
            dst.copy_from_slice(&[128, 128, 255, 255]);
        }
        return;
    }
    if ctx.pass_id >= 2 {
        for dst in out.as_chunks_mut::<4>().0 {
            dst.copy_from_slice(&[0, 0, 0, 255]);
        }
        return;
    }
    if ctx.transparent_bg {
        for dst in out.as_chunks_mut::<4>().0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        }
        return;
    }

    let dr = ctx.zenith[0] - ctx.horizon[0];
    let dg = ctx.zenith[1] - ctx.horizon[1];
    let db = ctx.zenith[2] - ctx.horizon[2];
    let row_constant = ctx.right.y.abs() < 1e-7;
    let da_dx = ctx.right.y * ctx.inv_focal;

    for y in 0..ctx.height {
        let pix_y = y as f32 - 0.5 * ctx.hf;
        let row_a = ctx.forward.y - ctx.up.y * pix_y * ctx.inv_focal;
        let row_base = y * ctx.width * 4;
        let row = &mut out[row_base..row_base + ctx.width * 4];
        if row_constant {
            let t = (row_a * 1.8).clamp(0.0, 1.0);
            let px = [
                (ctx.horizon[0] + dr * t).floor().clamp(0.0, 255.0) as u8,
                (ctx.horizon[1] + dg * t).floor().clamp(0.0, 255.0) as u8,
                (ctx.horizon[2] + db * t).floor().clamp(0.0, 255.0) as u8,
                255,
            ];
            for dst in row.as_chunks_mut::<4>().0 {
                dst.copy_from_slice(&px);
            }
        } else {
            let mut a = row_a - 0.5 * ctx.wf * da_dx;
            for dst in row.as_chunks_mut::<4>().0 {
                let t = (a * 1.8).clamp(0.0, 1.0);
                dst[0] = (ctx.horizon[0] + dr * t).floor().clamp(0.0, 255.0) as u8;
                dst[1] = (ctx.horizon[1] + dg * t).floor().clamp(0.0, 255.0) as u8;
                dst[2] = (ctx.horizon[2] + db * t).floor().clamp(0.0, 255.0) as u8;
                dst[3] = 255;
                a += da_dx;
            }
        }
    }
}
