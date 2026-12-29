// Analytical stateless SDF raymarcher (zero voxel memory) composited against `depth_tex`.
// params0 = [blend_strength, smooth_k, scale, orbit_speed]
// params1 = [center_x, center_y, center_z, hue_shift]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;

fn smin_poly(a: f32, b: f32, k: f32) -> f32 {
    let h = clamp(0.5 + 0.5 * (b - a) / max(k, 1e-4), 0.0, 1.0);
    return mix(b, a, h) - k * h * (1.0 - h);
}

fn sdf_map(p: vec3<f32>, t: f32, smooth_k: f32, scale: f32) -> f32 {
    let sp = p / max(scale, 0.1);
    let c0 = vec3<f32>(sin(t * 0.9) * 0.85, cos(t * 0.7) * 0.35, sin(t * 0.6) * 0.4);
    let c1 = vec3<f32>(-cos(t * 0.8) * 0.8, sin(t * 1.1) * 0.4, cos(t * 0.5) * 0.45);
    let d0 = length(sp - c0) - 0.58;
    let d1 = length(sp - c1) - 0.50;
    let q = vec2<f32>(length(sp.xz) - 1.05, sp.y);
    let d_torus = length(q) - 0.18;
    return smin_poly(smin_poly(d0, d1, smooth_k), d_torus, smooth_k) * max(scale, 0.1);
}

fn sdf_normal(p: vec3<f32>, t: f32, smooth_k: f32, scale: f32) -> vec3<f32> {
    let e = 0.004;
    return normalize(vec3<f32>(
        sdf_map(p + vec3<f32>(e, 0.0, 0.0), t, smooth_k, scale) - sdf_map(p - vec3<f32>(e, 0.0, 0.0), t, smooth_k, scale),
        sdf_map(p + vec3<f32>(0.0, e, 0.0), t, smooth_k, scale) - sdf_map(p - vec3<f32>(0.0, e, 0.0), t, smooth_k, scale),
        sdf_map(p + vec3<f32>(0.0, 0.0, e), t, smooth_k, scale) - sdf_map(p - vec3<f32>(0.0, 0.0, e), t, smooth_k, scale),
    ));
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);
    let strength = clamp(select(u.params0.x, 1.0, u.params0.x <= 0.0), 0.0, 1.0);
    let smooth_k = clamp(select(u.params0.y, 0.42, u.params0.y <= 0.0), 0.05, 1.5);
    let scale = clamp(select(u.params0.z, 1.0, u.params0.z <= 0.0), 0.2, 4.0);
    let speed = select(u.params0.w, 1.0, u.params0.w == 0.0);

    let center = vec3<f32>(u.params1.x, u.params1.y, select(u.params1.z, 5.2, u.params1.z <= 0.0));
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let ndc = vec2<f32>((uv.x * 2.0 - 1.0) * aspect, 1.0 - uv.y * 2.0);
    let ro = vec3<f32>(0.0, 0.0, 0.0);
    let rd = normalize(vec3<f32>(ndc * 0.65, 1.0));
    let t_anim = u.time.x * speed;

    let d_scene = textureSample(depth_tex, src_samp, uv);
    let max_t = select(20.0, min(20.0, d_scene.r), d_scene.b > 0.5);

    var t = 0.2;
    var hit = false;
    for (var i = 0; i < 48; i++) {
        if (t > max_t) {
            break;
        }
        let p = ro + rd * t - center;
        let d = sdf_map(p, t_anim, smooth_k, scale);
        if (d < 0.006) {
            hit = true;
            break;
        }
        t += max(d, 0.015);
    }

    if (!hit) {
        return src;
    }

    let p = ro + rd * t - center;
    let n = sdf_normal(p, t_anim, smooth_k, scale);
    let sun = normalize(vec3<f32>(0.65, 0.72, -0.35));
    let diff = max(0.0, dot(n, sun));
    let half_v = normalize(sun - rd);
    let spec = pow(max(0.0, dot(n, half_v)), 48.0);
    let fres = pow(clamp(1.0 - max(0.0, dot(n, -rd)), 0.0, 1.0), 3.0);

    let tint_a = vec3<f32>(0.24, 0.66, 0.58);
    let tint_b = vec3<f32>(0.88, 0.76, 0.56);
    let hue_mix = clamp(0.5 + 0.5 * sin(u.params1.w + n.y * 2.0), 0.0, 1.0);
    let albedo = mix(tint_a, tint_b, hue_mix);
    let lit = albedo * (0.18 + 0.82 * diff) + vec3<f32>(0.9, 0.96, 1.0) * (spec * 0.7 + fres * 0.28);

    let lin = mix(srgb_to_linear(src.rgb), lit, strength);
    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
