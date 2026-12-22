// Single-pass pastel editorial matte: lifted shadows, soft highlights, warm desaturation, directional paper tooth.
// params0 = [black_lift, desaturation, warmth, tooth_amount]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);

    let black_lift = select(u.params0.x, 0.075, u.params0.x <= 0.0);
    let desat = select(u.params0.y, 0.28, u.params0.y <= 0.0);
    let warmth = select(u.params0.z, 0.14, u.params0.z <= 0.0);
    let tooth = select(u.params0.w, 0.024, u.params0.w <= 0.0);

    var lin = srgb_to_linear(src.rgb);
    let y = luma(lin);
    lin = mix(lin, vec3<f32>(y), clamp(desat, 0.0, 1.0));
    lin = lin * vec3<f32>(1.0 + warmth * 0.25, 1.0 + warmth * 0.08, 1.0 - warmth * 0.22);

    // Gentle matte compression: lifted blacks and softened top end.
    lin = lin / (vec3<f32>(1.0) + lin * 0.35) * 1.12;
    lin = vec3<f32>(black_lift) + lin * (1.0 - black_lift * 1.25);

    // Fine directional paper tooth.
    let fiber_a = hash21(vec2<f32>(pos.x * 0.35, pos.y * 1.8));
    let fiber_b = hash21(vec2<f32>(pos.x * 1.4, pos.y * 0.5));
    let grain = ((fiber_a + fiber_b) * 0.5 - 0.5) * tooth;
    lin = max(lin + vec3<f32>(grain), vec3<f32>(0.0));

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
