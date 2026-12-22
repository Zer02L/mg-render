// Single-pass radial chromatic aberration + mild corner softening + cinema vignette.
// params0 = [aberration_px, corner_blur, vignette, unused]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let centered = uv - vec2<f32>(0.5);
    let dist = length(centered);
    let ab_px = select(u.params0.x, 3.2, u.params0.x <= 0.0);
    let corner_blur = select(u.params0.y, 0.45, u.params0.y <= 0.0);
    let vignette = select(u.params0.z, 0.28, u.params0.z <= 0.0);

    let shift = centered * (dist * ab_px * 2.0) * u.resolution.zw;
    let r = textureSample(src_tex, src_samp, uv + shift).r;
    let g_s = textureSample(src_tex, src_samp, uv);
    let b = textureSample(src_tex, src_samp, uv - shift).b;
    let base = srgb_to_linear(vec3<f32>(r, g_s.g, b));

    let blur_uv = centered * (0.008 * dist * clamp(corner_blur, 0.0, 2.0));
    let soft1 = srgb_to_linear(textureSample(src_tex, src_samp, uv + blur_uv).rgb);
    let soft2 = srgb_to_linear(textureSample(src_tex, src_samp, uv - blur_uv).rgb);
    let edge_mix = smoothstep(0.28, 0.78, dist) * clamp(corner_blur, 0.0, 1.0) * 0.65;
    var lin = mix(base, (soft1 + soft2) * 0.5, edge_mix);

    let vig = 1.0 - smoothstep(0.32, 0.86, dist) * clamp(vignette, 0.0, 1.0);
    lin = lin * vig;

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), g_s.a);
}
