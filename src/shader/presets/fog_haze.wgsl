// Single-pass vertical atmospheric haze veil biased around the horizon with shadow contrast softening.
// params0 = [density, horizon_y, spread, warmth]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);

    let density = select(u.params0.x, 0.36, u.params0.x <= 0.0);
    let horizon_y = select(u.params0.y, 0.48, u.params0.y <= 0.0);
    let spread = select(u.params0.z, 0.34, u.params0.z <= 0.0);
    let warmth = u.params0.w;

    var lin = srgb_to_linear(src.rgb);
    let dy = abs(uv.y - horizon_y) / max(spread, 0.05);
    let band = exp(-dy * dy * 1.45);
    let haze_col = mix(vec3<f32>(0.56, 0.63, 0.72), vec3<f32>(0.76, 0.68, 0.56), clamp(0.5 + warmth * 0.5, 0.0, 1.0));

    // Slightly stronger lift in deeper areas to mimic aerial perspective.
    let lum = clamp(luma(lin), 0.0, 1.0);
    let veil = clamp(band * density * (0.72 + 0.28 * (1.0 - lum)), 0.0, 0.85);
    lin = mix(lin, haze_col, veil);

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
