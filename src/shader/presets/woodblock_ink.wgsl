// Single-pass woodblock-ink stylization: 3x3 Sobel ink contours + quantized linear tonal bands + paper grain.
// params0 = [edge_strength, edge_threshold, quant_levels, paper_grain]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

fn sample_luma(uv: vec2<f32>) -> f32 {
    return luma(srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb));
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let dx = u.resolution.z;
    let dy = u.resolution.w;

    let edge_str = select(u.params0.x, 1.0, u.params0.x <= 0.0);
    let edge_thr = select(u.params0.y, 0.14, u.params0.y <= 0.0);
    let levels = select(u.params0.z, 5.0, u.params0.z <= 0.0);
    let grain = select(u.params0.w, 0.032, u.params0.w <= 0.0);

    let orig = textureSample(src_tex, src_samp, uv);
    let tl = sample_luma(uv + vec2<f32>(-dx, -dy));
    let tc = sample_luma(uv + vec2<f32>(0.0, -dy));
    let tr = sample_luma(uv + vec2<f32>( dx, -dy));
    let ml = sample_luma(uv + vec2<f32>(-dx, 0.0));
    let mr = sample_luma(uv + vec2<f32>( dx, 0.0));
    let bl = sample_luma(uv + vec2<f32>(-dx,  dy));
    let bc = sample_luma(uv + vec2<f32>(0.0,  dy));
    let br = sample_luma(uv + vec2<f32>( dx,  dy));

    let gx = -tl - 2.0 * ml - bl + tr + 2.0 * mr + br;
    let gy = -tl - 2.0 * tc - tr + bl + 2.0 * bc + br;
    let grad = sqrt(gx * gx + gy * gy);
    let edge = smoothstep(edge_thr, max(edge_thr + 0.18, edge_thr + 0.001), grad) * clamp(edge_str, 0.0, 1.5);

    var lin = srgb_to_linear(orig.rgb);
    let y = luma(lin);
    let q_levels = max(levels, 2.0);
    let qy = floor(y * q_levels + 0.5) / q_levels;
    let scale = qy / max(y, 0.005);
    lin = mix(lin, lin * clamp(scale, 0.0, 2.2), 0.78);

    // Slight warm handmade-paper shift and ink grain.
    let tooth = (hash21(vec2<f32>(pos.x * 0.65, pos.y * 1.45)) - 0.5) * grain;
    lin = lin * vec3<f32>(1.04, 0.99, 0.90) + vec3<f32>(tooth);
    let ink = vec3<f32>(0.025, 0.022, 0.020);
    lin = mix(max(lin, vec3<f32>(0.0)), ink, clamp(edge, 0.0, 1.0));

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), orig.a);
}
