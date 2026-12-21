//! Pure-Rust reversed-Z software rasterizer matching `src/shader/preview.wgsl` across all 6 passes.

mod passes;
mod raster;
mod shading;

use anyhow::Result;
use glam::{Mat3, Vec3};

use crate::assets::AssetRegistry;
use crate::gpu::AdapterReport;
use crate::scene::{
    CameraUniforms, INST_FLAG_CAST_SHADOW, INST_FLAG_OVERRIDE_COLOR, MESH_TRI_SMOOTH_NORMAL,
    SceneInstance, Triangle, aabb_corners, cofactor_mat3, decode_oct_normal,
};

use raster::{
    ClipVert, FrameContext, TriInput, project_screen, rasterize_clipped_tri, rasterize_screen_tri,
};
use shading::{apply_guides, cast_shadow, shade_vertex_rgb, unpack_rgb};

const SHADOW_RGB: [f32; 3] = [74.0, 73.0, 76.0];

/// Pure-Rust software rasterizer matching `src/shader/preview.wgsl` across all 6 passes
/// (`guide`, `wire`, `depth`, `matte`, `clean`, `normal`) plus optional composition `--guides`.
/// Used on GPU-less hosts or when `--cpu-raster` is requested.
pub struct CpuRasterizer {
    width: u32,
    height: u32,
    zbuf: Vec<f32>,
    adapter_info: AdapterReport,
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
        let ctx = FrameContext::from_uniforms(self.width, self.height, u);

        self.zbuf.fill(0.0);
        fill_sky(&ctx, out);

        let reg_guard = (!instances.is_empty()).then(|| registry.read());

        if ctx.draw_shadows {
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
            let rgb = shade_vertex_rgb(unpack_rgb(tri.color), n, ctx.sun, tri.color >= 0x0100_0000);
            rasterize_clipped_tri(
                &mut self.zbuf,
                out,
                &ctx,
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
                false,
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

                let normal_mat = cofactor_mat3(basis);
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
                        (
                            [n0, n1, n2],
                            [
                                shade_vertex_rgb(base_col, n0, ctx.sun, is_ink),
                                shade_vertex_rgb(base_col, n1, ctx.sun, is_ink),
                                shade_vertex_rgb(base_col, n2, ctx.sun, is_ink),
                            ],
                            false,
                        )
                    } else {
                        let c = shade_vertex_rgb(base_col, fn_vec, ctx.sun, is_ink);
                        ([fn_vec; 3], [c; 3], true)
                    };

                    rasterize_clipped_tri(
                        &mut self.zbuf,
                        out,
                        &ctx,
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
                        false,
                    );
                }
            }
        }

        if ctx.guides {
            apply_guides(out, ctx.width, ctx.height);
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
    rasterize_screen_tri(
        zbuf,
        out,
        ctx,
        &TriInput {
            verts: [
                ClipVert {
                    pos: sa,
                    z_view: za,
                    w: [1.0, 0.0, 0.0],
                    rgb: SHADOW_RGB,
                    normal: Vec3::Y,
                },
                ClipVert {
                    pos: sb,
                    z_view: zb,
                    w: [0.0, 1.0, 0.0],
                    rgb: SHADOW_RGB,
                    normal: Vec3::Y,
                },
                ClipVert {
                    pos: sc,
                    z_view: zc,
                    w: [0.0, 0.0, 1.0],
                    rgb: SHADOW_RGB,
                    normal: Vec3::Y,
                },
            ],
            flat_shading: true,
            group: 0,
            is_shadow: true,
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
