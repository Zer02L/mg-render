use glam::Vec3;

use crate::assets::AssetRegistry;
use crate::scene::{
    CPU_SHADOW_MAP_RES, INST_FLAG_CAST_SHADOW, SceneInstance, ShadowUniforms, Triangle,
    is_shadow_caster_group, project_light_uvd, smoothstep,
};

use super::raster::edge;

/// Lazy 512x512 linear `[0, 1]` shadow depth map matching GPU `@group(2)` shadow sampling.
pub(super) struct CpuShadowMap {
    res: usize,
    depth: Vec<f32>,
    uniforms: ShadowUniforms,
}

impl CpuShadowMap {
    pub(super) fn new() -> Self {
        let res = CPU_SHADOW_MAP_RES as usize;
        Self {
            res,
            depth: vec![1.0; res * res],
            uniforms: ShadowUniforms {
                light_vp: glam::Mat4::IDENTITY.to_cols_array_2d(),
                params: [1.0 / res as f32, 0.0, 0.0, 0.0],
            },
        }
    }

    pub(super) fn clear_and_render(
        &mut self,
        uniforms: ShadowUniforms,
        clean_filter: bool,
        triangles: &[Triangle],
        instances: &[SceneInstance],
        registry: &AssetRegistry,
    ) {
        self.uniforms = uniforms;
        self.depth.fill(1.0);
        if uniforms.params[3] <= 0.5 {
            return;
        }
        let vp = &uniforms.light_vp;

        for tri in triangles {
            let g = tri.group;
            if (clean_filter && (2..=10).contains(&g)) || !is_shadow_caster_group(g) {
                continue;
            }
            self.raster_tri(
                vp,
                Vec3::from_array(tri.a),
                Vec3::from_array(tri.b),
                Vec3::from_array(tri.c),
            );
        }

        if !instances.is_empty() {
            let reg = registry.read();
            for inst in instances {
                let g = inst.data.group;
                if (inst.data.flags & INST_FLAG_CAST_SHADOW) == 0
                    || (clean_filter && (2..=10).contains(&g))
                    || !is_shadow_caster_group(g)
                {
                    continue;
                }
                let m = &inst.data.model;
                let basis = glam::Mat3::from_cols(
                    Vec3::new(m[0][0], m[0][1], m[0][2]),
                    Vec3::new(m[1][0], m[1][1], m[1][2]),
                    Vec3::new(m[2][0], m[2][1], m[2][2]),
                );
                let trans = Vec3::new(m[3][0], m[3][1], m[3][2]);
                let start = inst.data.tri_offset as usize;
                let end = start + inst.tri_count as usize;
                for tri in &reg.all_triangles[start..end] {
                    self.raster_tri(
                        vp,
                        basis * Vec3::from_array(tri.a) + trans,
                        basis * Vec3::from_array(tri.b) + trans,
                        basis * Vec3::from_array(tri.c) + trans,
                    );
                }
            }
        }
    }

    fn raster_tri(&mut self, vp: &[[f32; 4]; 4], a: Vec3, b: Vec3, c: Vec3) {
        let rf = self.res as f32;
        let pa = project_light_uvd(vp, a);
        let pb = project_light_uvd(vp, b);
        let pc = project_light_uvd(vp, c);
        if (pa[2] < 0.0 && pb[2] < 0.0 && pc[2] < 0.0)
            || (pa[2] > 1.0 && pb[2] > 1.0 && pc[2] > 1.0)
        {
            return;
        }
        let s0 = [pa[0] * rf, pa[1] * rf];
        let s1 = [pb[0] * rf, pb[1] * rf];
        let s2 = [pc[0] * rf, pc[1] * rf];
        let mut area = edge(s0, s1, s2);
        if !area.is_finite() || area.abs() < 1e-4 {
            return;
        }
        let (s0, s1, s2, z0, z1, z2) = if area < 0.0 {
            area = -area;
            (s0, s2, s1, pa[2], pc[2], pb[2])
        } else {
            (s0, s1, s2, pa[2], pb[2], pc[2])
        };
        let inv_area = 1.0 / area;
        let min_x = s0[0].min(s1[0]).min(s2[0]).floor().max(0.0) as i32;
        let max_x = s0[0].max(s1[0]).max(s2[0]).ceil().min(rf - 1.0) as i32;
        let min_y = s0[1].min(s1[1]).min(s2[1]).floor().max(0.0) as i32;
        let max_y = s0[1].max(s1[1]).max(s2[1]).ceil().min(rf - 1.0) as i32;
        if min_x > max_x || min_y > max_y {
            return;
        }

        // Small depth bias matching GPU DepthBiasState { constant: 2, slope_scale: 2.0 }.
        const DEPTH_BIAS: f32 = 0.0022;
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
            let row = (y as usize) * self.res;
            for x in min_x..=max_x {
                if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                    let z = (e0 * z0 + e1 * z1 + e2 * z2) * inv_area + DEPTH_BIAS;
                    if (0.0..=1.0).contains(&z) {
                        let idx = row + (x as usize);
                        if z < self.depth[idx] {
                            self.depth[idx] = z;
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

    #[inline]
    fn sample_compare_bilinear(&self, u: f32, v: f32, z_ref: f32) -> f32 {
        let rf = self.res as f32;
        let max_i = (self.res - 1) as i32;
        let fx = u * rf - 0.5;
        let fy = v * rf - 0.5;
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;

        let tap = |ix: i32, iy: i32| -> f32 {
            let cx = ix.clamp(0, max_i) as usize;
            let cy = iy.clamp(0, max_i) as usize;
            if z_ref <= self.depth[cy * self.res + cx] {
                1.0
            } else {
                0.0
            }
        };
        let c00 = tap(x0, y0);
        let c10 = tap(x0 + 1, y0);
        let c01 = tap(x0, y0 + 1);
        let c11 = tap(x0 + 1, y0 + 1);
        let top = c00 + (c10 - c00) * tx;
        let bot = c01 + (c11 - c01) * tx;
        top + (bot - top) * ty
    }

    #[inline]
    pub(super) fn sample_sun_vis(
        &self,
        world_pos: Vec3,
        geom_n: Vec3,
        group: u32,
        is_ink: bool,
    ) -> f32 {
        if self.uniforms.params[3] <= 0.5 || is_ink || group > 9 {
            return 1.0;
        }
        let normal_bias = self.uniforms.params[1];
        let strength = self.uniforms.params[2];
        let p_biased = world_pos + geom_n * normal_bias;
        let uvd = project_light_uvd(&self.uniforms.light_vp, p_biased);
        let (u, v, z_l) = (uvd[0], uvd[1], uvd[2]);
        let inv_res = self.uniforms.params[0];
        let radius = 1.65 * inv_res;
        let rot = {
            let fx = (world_pos.x * 12.9898 + world_pos.z * 78.233).sin() * 43_758.545;
            (fx - fx.floor()) * std::f32::consts::TAU
        };
        let mut sum = 0.0_f32;
        for i in 0..8 {
            let r = ((i as f32 + 0.5) / 8.0).sqrt();
            let theta = i as f32 * 2.399_963_2 + rot;
            let off_u = theta.cos() * r * radius;
            let off_v = theta.sin() * r * radius;
            sum += self.sample_compare_bilinear(u + off_u, v + off_v, z_l);
        }
        let pcf = sum * 0.125;
        let edge_d = u.min(1.0 - u).min(v.min(1.0 - v));
        let border = smoothstep(0.0, 0.06, edge_d);
        let z_fade = 1.0 - smoothstep(0.95, 1.0, z_l);
        let in_front = if (0.0..=1.0).contains(&z_l) { 1.0 } else { 0.0 };
        let fade = border * z_fade * in_front;
        let vis = 1.0 + (pcf - 1.0) * fade;
        (1.0 - strength) + strength * vis
    }
}
