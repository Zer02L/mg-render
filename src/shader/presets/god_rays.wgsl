// Screen-space radial volumetric light shafts (god rays) from sun screen UV.
// params0 = [intensity, sun_x, sun_y, decay]
// params1 = [threshold, density, tint_warmth, unused]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);

    let intensity = max(select(u.params0.x, 0.42, u.params0.x <= 0.0), 0.0);
    let sun_uv = vec2<f32>(
        select(u.params0.y, 0.72, u.params0.y <= 0.0),
        select(u.params0.z, 0.22, u.params0.z <= 0.0),
    );
    let decay = clamp(select(u.params0.w, 0.92, u.params0.w <= 0.0), 0.5, 0.99);
    let threshold = clamp(select(u.params1.x, 0.58, u.params1.x <= 0.0), 0.0, 0.98);
    let density = clamp(select(u.params1.y, 0.85, u.params1.y <= 0.0), 0.1, 1.5);
    let warmth = clamp(select(u.params1.z, 0.65, u.params1.z <= 0.0), 0.0, 1.0);

    var delta = (uv - sun_uv) * (density / 16.0);
    var cur = uv;
    var illum = 1.0;
    var acc = 0.0;
    for (var i = 0; i < 16; i++) {
        cur -= delta;
        let suv = clamp(cur, vec2<f32>(0.0), vec2<f32>(1.0));
        let lum = luma(srgb_to_linear(textureSample(src_tex, src_samp, suv).rgb));
        let bright = smoothstep(threshold, 1.0, lum);
        acc += bright * illum;
        illum *= decay;
    }
    acc = (acc / 16.0) * intensity;
    let ray_col = mix(vec3<f32>(0.85, 0.92, 1.0), vec3<f32>(1.0, 0.86, 0.62), warmth);
    let lin = srgb_to_linear(src.rgb) + ray_col * acc;
    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
