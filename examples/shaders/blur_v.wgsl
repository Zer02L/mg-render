// Pass 2 of 3-pass bloom graph: vertical Gaussian blur over blur_h output.
// params0 = [bloom_intensity, bloom_threshold, radius_scale, unused]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let radius = select(u.params0.z, 2.0, u.params0.z <= 0.0);
    let step_y = u.resolution.w * radius;

    var acc = srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb) * 0.227027;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0,  step_y * 1.0)).rgb) * 0.1945946;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0, -step_y * 1.0)).rgb) * 0.1945946;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0,  step_y * 2.0)).rgb) * 0.1216216;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0, -step_y * 2.0)).rgb) * 0.1216216;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0,  step_y * 3.0)).rgb) * 0.054054;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0, -step_y * 3.0)).rgb) * 0.054054;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0,  step_y * 4.0)).rgb) * 0.016216;
    acc = acc + srgb_to_linear(textureSample(src_tex, src_samp, uv + vec2<f32>(0.0, -step_y * 4.0)).rgb) * 0.016216;

    return vec4<f32>(clamp(linear_to_srgb(acc), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
