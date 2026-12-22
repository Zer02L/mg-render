// neon-night pass 3: glow composite + teal shadows + warm/magenta highlights + subtle RGB edge split.
// params0 = [glow_intensity, threshold, radius, edge_split]
// params1 = [shadow_teal, highlight_warmth, exposure_stops, vignette]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let centered = uv - vec2<f32>(0.5);
    let split = select(u.params0.w, 1.5, u.params0.w <= 0.0);
    let shift = centered * (split * u.resolution.z * 2.0);

    let orig_c = textureSample(orig_tex, src_samp, uv);
    let orig_r = textureSample(orig_tex, src_samp, uv + shift).r;
    let orig_b = textureSample(orig_tex, src_samp, uv - shift).b;
    let orig_rgb = vec3<f32>(orig_r, orig_c.g, orig_b);
    let glow = srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb);

    let glow_int = select(u.params0.x, 1.05, u.params0.x <= 0.0);
    let shadow_teal = select(u.params1.x, 0.35, u.params1.x <= 0.0);
    let hi_warm = select(u.params1.y, 0.25, u.params1.y <= 0.0);
    let exposure = u.params1.z;
    let vignette = select(u.params1.w, 0.42, u.params1.w <= 0.0);

    var lin = srgb_to_linear(orig_rgb) * exp2(exposure);
    let lum = clamp(luma(lin), 0.0, 1.0);
    let sh_mask = 1.0 - smoothstep(0.0, 0.48, lum);
    let hi_mask = smoothstep(0.45, 1.0, lum);

    lin = lin * mix(vec3<f32>(1.0), vec3<f32>(0.72, 1.06, 1.24), sh_mask * clamp(shadow_teal, 0.0, 1.0));
    lin = lin * mix(vec3<f32>(1.0), vec3<f32>(1.24, 0.90, 1.12), hi_mask * clamp(hi_warm, 0.0, 1.0));
    lin = lin + glow * vec3<f32>(1.15, 0.88, 1.28) * glow_int;

    // Preserve neon readability without harsh flat clipping.
    lin = lin / (vec3<f32>(1.0) + lin * 0.22) * 1.15;
    let vig = 1.0 - smoothstep(0.28, 0.84, length(centered)) * clamp(vignette, 0.0, 1.0);
    lin = max(lin * vig, vec3<f32>(0.0));

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), orig_c.a);
}
