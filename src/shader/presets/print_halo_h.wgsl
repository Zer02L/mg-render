// film-print pass 1: threshold highlights + horizontal Gaussian blur.
// params2 = [fade_in_frames, fade_out_frames, halo_threshold, halo_radius]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

fn bright_sample(uv: vec2<f32>, threshold: f32) -> vec3<f32> {
    let lin = srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb);
    let y = luma(lin);
    let hi = max(threshold + 0.25, threshold + 0.001);
    let k = smoothstep(threshold, hi, y);
    return lin * k;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let threshold = select(u.params2.z, 0.42, u.params2.z <= 0.0);
    let radius = select(u.params2.w, 2.2, u.params2.w <= 0.0);
    let step_x = u.resolution.z * radius;

    var acc = bright_sample(uv, threshold) * 0.227027;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 1.0, 0.0), threshold) * 0.1945946;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 1.0, 0.0), threshold) * 0.1945946;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 2.0, 0.0), threshold) * 0.1216216;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 2.0, 0.0), threshold) * 0.1216216;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 3.0, 0.0), threshold) * 0.054054;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 3.0, 0.0), threshold) * 0.054054;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 4.0, 0.0), threshold) * 0.016216;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 4.0, 0.0), threshold) * 0.016216;

    return vec4<f32>(clamp(linear_to_srgb(acc), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
