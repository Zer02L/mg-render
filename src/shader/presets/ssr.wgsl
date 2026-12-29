// Lightweight stateless screen-space reflections (SSR) over G-buffer depth + normal.
// params0 = [strength, step_px, thickness, fresnel_power]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;
@group(0) @binding(5) var normal_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);
    let d0 = textureSample(depth_tex, src_samp, uv);
    if (d0.b < 0.5) {
        return src;
    }

    let strength = clamp(select(u.params0.x, 0.42, u.params0.x <= 0.0), 0.0, 1.0);
    let step_px = clamp(select(u.params0.y, 12.0, u.params0.y <= 0.0), 3.0, 48.0);
    let thickness = max(select(u.params0.z, 1.6, u.params0.z <= 0.0), 0.1);
    let fres_pow = clamp(select(u.params0.w, 3.0, u.params0.w <= 0.0), 0.5, 8.0);

    let n = normalize(textureSample(normal_tex, src_samp, uv).rgb * 2.0 - vec3<f32>(1.0));
    let view_dir = normalize(vec3<f32>((uv.x - 0.5) * 1.4, (0.5 - uv.y) * 0.9, -1.0));
    let refl = reflect(view_dir, n);
    let fresnel = pow(clamp(1.0 - max(0.0, dot(-view_dir, n)), 0.0, 1.0), fres_pow);
    if (fresnel * strength < 0.01) {
        return src;
    }

    let dir_uv = normalize(vec2<f32>(refl.x, -refl.y) + vec2<f32>(1e-5, 0.0));
    let texel = u.resolution.zw;
    let z0 = d0.r;

    var hit_col = vec3<f32>(0.0);
    var hit_w = 0.0;
    for (var i = 1; i <= 14; i++) {
        let fi = f32(i);
        let suv = uv + dir_uv * (fi * step_px) * texel;
        if (suv.x < 0.0 || suv.x > 1.0 || suv.y < 0.0 || suv.y > 1.0) {
            break;
        }
        let ds = textureSample(depth_tex, src_samp, suv);
        if (ds.b < 0.5) {
            // Sky fallback reflection for upward-facing glossy surfaces.
            hit_col = srgb_to_linear(textureSample(src_tex, src_samp, suv).rgb);
            hit_w = (1.0 - fi / 16.0) * 0.55;
            break;
        }
        let dz = ds.r - (z0 + refl.z * fi * 0.4);
        if (abs(dz) < thickness && fi > 1.0) {
            let edge = min(min(suv.x, 1.0 - suv.x), min(suv.y, 1.0 - suv.y));
            let fade = smoothstep(0.0, 0.12, edge) * (1.0 - fi / 15.0);
            hit_col = srgb_to_linear(textureSample(src_tex, src_samp, suv).rgb);
            hit_w = fade;
            break;
        }
    }

    let lin = srgb_to_linear(src.rgb);
    let out_lin = mix(lin, hit_col, clamp(hit_w * fresnel * strength, 0.0, 0.85));
    return vec4<f32>(clamp(linear_to_srgb(out_lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
