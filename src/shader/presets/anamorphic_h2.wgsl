// anamorphic-flare pass 2: wider horizontal streak expansion.
// params0 = [intensity, threshold, streak_span, cool_tint]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

fn lin_sample(uv: vec2<f32>) -> vec3<f32> {
    return srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let span = select(u.params0.z, 6.0, u.params0.z <= 0.0);
    let step_x = u.resolution.z * span * 2.8;

    var acc = lin_sample(uv) * 0.227027;
    acc = acc + lin_sample(uv + vec2<f32>( step_x * 1.0, 0.0)) * 0.1945946;
    acc = acc + lin_sample(uv + vec2<f32>(-step_x * 1.0, 0.0)) * 0.1945946;
    acc = acc + lin_sample(uv + vec2<f32>( step_x * 2.0, 0.0)) * 0.1216216;
    acc = acc + lin_sample(uv + vec2<f32>(-step_x * 2.0, 0.0)) * 0.1216216;
    acc = acc + lin_sample(uv + vec2<f32>( step_x * 3.0, 0.0)) * 0.054054;
    acc = acc + lin_sample(uv + vec2<f32>(-step_x * 3.0, 0.0)) * 0.054054;
    acc = acc + lin_sample(uv + vec2<f32>( step_x * 4.0, 0.0)) * 0.016216;
    acc = acc + lin_sample(uv + vec2<f32>(-step_x * 4.0, 0.0)) * 0.016216;

    return vec4<f32>(clamp(linear_to_srgb(acc), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
