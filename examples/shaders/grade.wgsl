// Single-pass linear filmic grade + vignette (safe defaults when --params is omitted).
// params0 = [exposure_stops, contrast, saturation, vignette]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);

    let exposure = u.params0.x;
    let contrast = select(u.params0.y, 1.08, u.params0.y <= 0.0);
    let saturation = select(u.params0.z, 1.12, u.params0.z <= 0.0);
    let vignette = select(u.params0.w, 0.35, u.params0.w <= 0.0);

    var lin = srgb_to_linear(src.rgb) * exp2(exposure);
    lin = max((lin - vec3<f32>(0.18)) * contrast + vec3<f32>(0.18), vec3<f32>(0.0));
    let y = luma(lin);
    lin = max(mix(vec3<f32>(y), lin, saturation), vec3<f32>(0.0));

    let centered = uv - vec2<f32>(0.5);
    let vig = 1.0 - smoothstep(0.32, 0.85, length(centered)) * clamp(vignette, 0.0, 1.0);
    lin = lin * vig;

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
