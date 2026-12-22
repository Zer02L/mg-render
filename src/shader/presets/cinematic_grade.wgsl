// Single-pass cinematic linear grade with shadow/highlight split tint and soft shoulder rolloff.
// params0 = [exposure_stops, contrast, saturation, vignette]
// params1 = [shadow_cool, highlight_warm, rolloff, unused]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);

    let exposure = u.params0.x;
    let contrast = select(u.params0.y, 1.10, u.params0.y <= 0.0);
    let saturation = select(u.params0.z, 1.10, u.params0.z <= 0.0);
    let vignette = select(u.params0.w, 0.34, u.params0.w <= 0.0);
    let shadow_cool = select(u.params1.x, 0.14, u.params1.x <= 0.0);
    let hi_warm = select(u.params1.y, 0.12, u.params1.y <= 0.0);
    let rolloff = select(u.params1.z, 0.25, u.params1.z <= 0.0);

    var lin = srgb_to_linear(src.rgb) * exp2(exposure);
    lin = max((lin - vec3<f32>(0.18)) * contrast + vec3<f32>(0.18), vec3<f32>(0.0));

    let lum = clamp(luma(lin), 0.0, 1.0);
    let sh_mask = 1.0 - smoothstep(0.0, 0.45, lum);
    let hi_mask = smoothstep(0.45, 1.0, lum);
    lin = lin + sh_mask * vec3<f32>(-0.04, 0.01, 0.05) * shadow_cool;
    lin = lin + hi_mask * vec3<f32>(0.06, 0.02, -0.04) * hi_warm;
    lin = max(lin, vec3<f32>(0.0));

    let y = luma(lin);
    lin = max(mix(vec3<f32>(y), lin, saturation), vec3<f32>(0.0));
    lin = lin / (vec3<f32>(1.0) + lin * rolloff) * (1.0 + rolloff * 0.72);

    let centered = uv - vec2<f32>(0.5);
    let vig = 1.0 - smoothstep(0.32, 0.85, length(centered)) * clamp(vignette, 0.0, 1.0);
    lin = lin * vig;

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
