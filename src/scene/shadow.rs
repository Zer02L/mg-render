use glam::{Mat4, Vec3, Vec4};

use super::types::{CameraUniforms, ShadowUniforms, group};

pub const GPU_SHADOW_MAP_RES: u32 = 2048;
pub const CPU_SHADOW_MAP_RES: u32 = 512;
pub const SHADOW_NORMAL_BIAS: f32 = 0.045;
pub const SHADOW_STRENGTH: f32 = 0.62;
pub const MAX_SHADOW_DIST: f32 = 80.0;

/// Returns true for semantic groups that cast shadows into the shadow map.
#[inline]
pub const fn is_shadow_caster_group(g: u32) -> bool {
    g != group::GROUND && g != group::FX && g != group::BACKDROP && g != 13
}

/// Compute a rotation-invariant, texel-snapped orthogonal light view-projection matrix `[0, 1]`
/// covering the camera frustum up to `min(far_fog, MAX_SHADOW_DIST)` with back-extended `z_near`.
pub fn compute_shadow_uniforms(
    u: &CameraUniforms,
    shadow_res: u32,
    map_enabled: bool,
) -> ShadowUniforms {
    let res = shadow_res.max(1) as f32;
    let inv_res = 1.0 / res;
    if !map_enabled || u.light[3] <= 0.0 || u.light[1] <= 0.01 {
        return ShadowUniforms {
            light_vp: Mat4::IDENTITY.to_cols_array_2d(),
            params: [inv_res, SHADOW_NORMAL_BIAS, SHADOW_STRENGTH, 0.0],
        };
    }

    let origin = Vec3::new(u.origin[0], u.origin[1], u.origin[2]);
    let forward = Vec3::new(u.forward[0], u.forward[1], u.forward[2]).normalize_or(Vec3::NEG_Z);
    let right = Vec3::new(u.horizontal[0], u.horizontal[1], u.horizontal[2]).normalize_or(Vec3::X);
    let up = Vec3::new(u.vertical[0], u.vertical[1], u.vertical[2]).normalize_or(Vec3::Y);
    let near = u.forward[3].max(0.05);
    let focal_px = u.horizontal[3].max(1.0);
    let far_fog = u.vertical[3].max(near + 1.0);
    let far = far_fog.min(MAX_SHADOW_DIST).max(near + 1.0);
    let half_w = u.horizon[3].max(1.0) * 0.5;
    let half_h = u.zenith[3].max(1.0) * 0.5;

    let sun_dir = Vec3::new(u.light[0], u.light[1], u.light[2]).normalize_or(Vec3::Y);
    let light_fwd = -sun_dir; // points from light toward scene
    let ref_up = if sun_dir.y.abs() > 0.99 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    let light_right = light_fwd.cross(ref_up).normalize_or(Vec3::X);
    let light_up = light_right.cross(light_fwd).normalize_or(Vec3::Y);

    // Compute 8 camera frustum corners matching `preview.wgsl::project`.
    let tan_x = half_w / focal_px;
    let tan_y = half_h / focal_px;
    let mut center = Vec3::ZERO;
    let mut corners = [Vec3::ZERO; 8];
    let mut idx = 0usize;
    for z in [near, far] {
        let c = origin + forward * z;
        for sx in [-1.0_f32, 1.0_f32] {
            for sy in [-1.0_f32, 1.0_f32] {
                let p = c + right * (sx * tan_x * z) + up * (sy * tan_y * z);
                corners[idx] = p;
                center += p;
                idx += 1;
            }
        }
    }
    center /= 8.0;

    let mut radius = 1.0_f32;
    for c in &corners {
        radius = radius.max((*c - center).length());
    }
    // Round radius slightly to avoid tiny float oscillations changing texel size.
    radius = (radius * 16.0).ceil() / 16.0;

    let texel_size = (2.0 * radius) / res;
    let mut cx_ls = center.dot(light_right);
    let mut cy_ls = center.dot(light_up);
    let cz_ls = center.dot(light_fwd);
    cx_ls = (cx_ls / texel_size).round() * texel_size;
    cy_ls = (cy_ls / texel_size).round() * texel_size;
    let snapped_center = light_right * cx_ls + light_up * cy_ls + light_fwd * cz_ls;

    // Back-extend near plane along sun_dir so tall casters behind the camera still cast shadows.
    let caster_pad = radius.max(40.0);
    let eye = snapped_center + sun_dir * caster_pad;
    let z_near = 0.0_f32;
    let z_far = caster_pad + radius + 12.0;

    let inv_r = 1.0 / radius;
    let inv_z = 1.0 / (z_far - z_near);
    // Column-major matrix mapping world point -> ortho clip (x, y in [-1, 1], z in [0, 1]).
    let view = Mat4::from_cols(
        Vec4::new(light_right.x, light_up.x, light_fwd.x, 0.0),
        Vec4::new(light_right.y, light_up.y, light_fwd.y, 0.0),
        Vec4::new(light_right.z, light_up.z, light_fwd.z, 0.0),
        Vec4::new(
            -eye.dot(light_right),
            -eye.dot(light_up),
            -eye.dot(light_fwd),
            1.0,
        ),
    );
    let ortho = Mat4::from_cols(
        Vec4::new(inv_r, 0.0, 0.0, 0.0),
        Vec4::new(0.0, inv_r, 0.0, 0.0),
        Vec4::new(0.0, 0.0, inv_z, 0.0),
        Vec4::new(0.0, 0.0, -z_near * inv_z, 1.0),
    );
    let light_vp = ortho * view;

    ShadowUniforms {
        light_vp: light_vp.to_cols_array_2d(),
        params: [inv_res, SHADOW_NORMAL_BIAS, SHADOW_STRENGTH, 1.0],
    }
}

/// Project a world-space point into light clip coordinates `(uv.x, uv.y, depth_01)`.
#[inline]
pub fn project_light_uvd(light_vp: &[[f32; 4]; 4], p: Vec3) -> [f32; 3] {
    let m = Mat4::from_cols_array_2d(light_vp);
    let clip = m * Vec4::new(p.x, p.y, p.z, 1.0);
    let inv_w = if clip.w.abs() > 1e-8 {
        1.0 / clip.w
    } else {
        1.0
    };
    let nx = clip.x * inv_w;
    let ny = clip.y * inv_w;
    let nz = clip.z * inv_w;
    [nx * 0.5 + 0.5, 0.5 - ny * 0.5, nz]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_uniforms(sun: [f32; 3], shadow_enabled: f32) -> CameraUniforms {
        CameraUniforms {
            origin: [0.0, 3.0, 10.0, 10.0],
            forward: [0.0, -0.2, -0.9798, 0.1],
            horizontal: [1.0, 0.0, 0.0, 1000.0],
            vertical: [0.0, 0.9798, -0.2, 60.0],
            light: [sun[0], sun[1], sun[2], shadow_enabled],
            horizon: [220.0, 220.0, 220.0, 960.0],
            zenith: [120.0, 140.0, 170.0, 540.0],
            settings: [0, 0, 0, 0],
            extra: [0.0, 1.0, 0.0, 0.0],
            ground_color: [140.0, 145.0, 150.0, 0.0],
        }
    }

    #[test]
    fn zenith_sun_produces_finite_ortho_matrix() {
        let u = sample_uniforms([0.0, 1.0, 0.0], 1.0);
        let su = compute_shadow_uniforms(&u, 2048, true);
        assert_eq!(su.params[3], 1.0);
        let mat = Mat4::from_cols_array_2d(&su.light_vp);
        assert!(mat.is_finite());
        let uvd = project_light_uvd(&su.light_vp, Vec3::new(0.0, 0.0, 0.0));
        assert!(
            uvd[0] >= 0.0 && uvd[0] <= 1.0 && uvd[1] >= 0.0 && uvd[1] <= 1.0,
            "origin should land inside shadow map: {uvd:?}"
        );
        assert!(uvd[2] > 0.0 && uvd[2] < 1.0, "depth out of range: {uvd:?}");
    }

    #[test]
    fn disabled_or_below_horizon_disables_map() {
        let off = compute_shadow_uniforms(&sample_uniforms([0.5, 0.8, 0.3], 0.0), 2048, true);
        assert_eq!(off.params[3], 0.0);
        let low = compute_shadow_uniforms(&sample_uniforms([0.5, 0.0, 0.3], 1.0), 2048, true);
        assert_eq!(low.params[3], 0.0);
        let flag = compute_shadow_uniforms(&sample_uniforms([0.5, 0.8, 0.3], 1.0), 2048, false);
        assert_eq!(flag.params[3], 0.0);
    }
}
