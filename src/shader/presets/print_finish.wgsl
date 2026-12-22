// film-print pass 3: optical print finishing (exposure, contrast, warm halation, grain, paper black, rolloff, vignette, fades).
// params0 = [exposure_stops, contrast, saturation, halation]
// params1 = [grain_amount, paper_black, warmth, vignette]
// params2 = [fade_in_frames, fade_out_frames, halo_threshold, halo_radius]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let orig = textureSample(orig_tex, src_samp, uv);
    let halo = srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb);

    let exposure = u.params0.x;
    let contrast = select(u.params0.y, 1.06, u.params0.y <= 0.0);
    let saturation = select(u.params0.z, 1.04, u.params0.z <= 0.0);
    let halation = select(u.params0.w, 0.28, u.params0.w <= 0.0);
    let grain_amt = select(u.params1.x, 0.032, u.params1.x <= 0.0);
    let paper_black = select(u.params1.y, 0.015, u.params1.y <= 0.0);
    let warmth = u.params1.z;
    let vignette = select(u.params1.w, 0.32, u.params1.w <= 0.0);

    var lin = srgb_to_linear(orig.rgb) * exp2(exposure);
    let halo_tint = mix(vec3<f32>(1.0), vec3<f32>(1.28, 0.88, 0.62), clamp(0.65 + warmth, 0.0, 1.0));
    lin = lin + halo * halo_tint * halation;

    // Gentle mid-pivot contrast and saturation.
    lin = max((lin - vec3<f32>(0.18)) * contrast + vec3<f32>(0.18), vec3<f32>(0.0));
    let y = luma(lin);
    lin = max(mix(vec3<f32>(y), lin, saturation), vec3<f32>(0.0));

    // Soft highlight rolloff (prevents brittle clipping).
    lin = lin / (vec3<f32>(1.0) + lin * 0.24) * 1.18;

    // Subtle warm/cool balance.
    lin = lin * vec3<f32>(1.0 + warmth * 0.12, 1.0 + warmth * 0.02, 1.0 - warmth * 0.12);

    // Vignette.
    let centered = uv - vec2<f32>(0.5);
    let vig = 1.0 - smoothstep(0.30, 0.86, length(centered)) * clamp(vignette, 0.0, 1.0);
    lin = lin * vig;

    // Paper black lift.
    lin = max(lin, vec3<f32>(0.0)) + vec3<f32>(paper_black) * (1.0 - clamp(lin, vec3<f32>(0.0), vec3<f32>(1.0)));

    // Deterministic animated film grain (heavier in midtones).
    let frame_idx = u.time.y;
    let seed = pos.xy + vec2<f32>(frame_idx * 17.31, frame_idx * 31.73);
    let g = (hash21(seed) - 0.5) * grain_amt;
    let mid_mask = 0.45 + 0.55 * (1.0 - abs(clamp(luma(lin), 0.0, 1.0) * 2.0 - 1.0));
    lin = max(lin + vec3<f32>(g * mid_mask), vec3<f32>(0.0));

    // Optional fade-in / fade-out envelope measured in frames.
    let fade_in_f = max(u.params2.x, 0.0);
    let fade_out_f = max(u.params2.y, 0.0);
    let total_f = max(u.time.z * u.time.w, 1.0);
    let env_in = select(1.0, smoothstep(0.0, max(fade_in_f, 1e-4), frame_idx + 1.0), fade_in_f > 0.0);
    let env_out = select(1.0, smoothstep(0.0, max(fade_out_f, 1e-4), max(total_f - 1.0 - frame_idx, 0.0)), fade_out_f > 0.0);
    lin = lin * env_in * env_out;

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), orig.a);
}
