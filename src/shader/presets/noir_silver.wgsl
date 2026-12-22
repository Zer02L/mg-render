// Single-pass silver-gelatin noir monochrome with selenium tint, S-curve contrast, grain, and vignette.
// params0 = [contrast, black_crush, grain_amount, vignette]
// params1 = [selenium_tint, exposure_stops, unused, unused]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);

    let contrast = select(u.params0.x, 1.38, u.params0.x <= 0.0);
    let crush = select(u.params0.y, 0.04, u.params0.y <= 0.0);
    let grain_amt = select(u.params0.z, 0.045, u.params0.z <= 0.0);
    let vignette = select(u.params0.w, 0.48, u.params0.w <= 0.0);
    let selenium = select(u.params1.x, 0.16, u.params1.x <= 0.0);
    let exposure = u.params1.y;

    let lin = srgb_to_linear(src.rgb) * exp2(exposure);
    // Red-weighted luminance mimics classic yellow/orange-filtered black-and-white stock.
    var mono = dot(lin, vec3<f32>(0.36, 0.56, 0.08));
    mono = max(mono - crush, 0.0);
    mono = max((mono - 0.18) * contrast + 0.18, 0.0);
    mono = mono / (1.0 + mono * 0.18) * 1.12;

    let centered = uv - vec2<f32>(0.5);
    let vig = 1.0 - smoothstep(0.28, 0.82, length(centered)) * clamp(vignette, 0.0, 1.0);
    mono = mono * vig;

    let seed = pos.xy + vec2<f32>(u.time.y * 23.17, u.time.y * 11.43);
    let g = (hash21(seed) - 0.5) * grain_amt;
    mono = clamp(mono + g, 0.0, 1.0);

    let tint = mix(vec3<f32>(1.0), vec3<f32>(0.94, 0.96, 1.06), clamp(selenium, 0.0, 1.0) * (1.0 - mono * 0.5));
    let out_lin = vec3<f32>(mono) * tint;
    return vec4<f32>(clamp(linear_to_srgb(out_lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
