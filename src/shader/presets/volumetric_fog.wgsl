// Stateless depth-aware volumetric FBM fog using `depth_tex` (zero bake cache, O(1) seek).
// params0 = [density, max_dist_m, height_falloff, scroll_speed]
// params1 = [tint_r, tint_g, tint_b, noise_scale]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;

fn vf_hash21(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = vf_hash21(i);
    let b = vf_hash21(i + vec2<f32>(1.0, 0.0));
    let c = vf_hash21(i + vec2<f32>(0.0, 1.0));
    let d = vf_hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var acc = 0.0;
    var amp = 0.5;
    for (var i = 0; i < 4; i++) {
        acc += amp * vnoise(p);
        p = p * 2.03 + vec2<f32>(17.1, 31.7);
        amp *= 0.5;
    }
    return acc;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);
    let ds = textureSample(depth_tex, src_samp, uv);

    let density = clamp(select(u.params0.x, 0.55, u.params0.x <= 0.0), 0.0, 1.0);
    let max_dist = max(select(u.params0.y, 28.0, u.params0.y <= 0.0), 1.0);
    let height_falloff = select(u.params0.z, 1.35, u.params0.z <= 0.0);
    let speed = select(u.params0.w, 0.14, u.params0.w == 0.0);
    let scale = max(select(u.params1.w, 3.6, u.params1.w <= 0.0), 0.5);

    let z = select(max_dist, min(ds.r, max_dist), ds.b > 0.5);
    let depth_f = 1.0 - exp(-z / (max_dist * 0.45));
    let height_band = pow(clamp(uv.y, 0.0, 1.0), height_falloff);
    let n = fbm(vec2<f32>(uv.x * scale + u.time.x * speed, uv.y * scale * 0.65 - u.time.x * speed * 0.25));
    let amount = clamp(density * depth_f * (0.45 + 0.55 * height_band) * (0.55 + 0.75 * n), 0.0, 0.9);

    let tint = select(
        vec3<f32>(0.68, 0.74, 0.82),
        vec3<f32>(u.params1.x, u.params1.y, u.params1.z),
        (u.params1.x + u.params1.y + u.params1.z) > 0.01,
    );
    let lin = mix(srgb_to_linear(src.rgb), tint, amount);
    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
