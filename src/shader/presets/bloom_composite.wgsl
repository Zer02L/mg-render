// bloom pass 3: additive bloom composite onto original frame.
// params0 = [intensity, threshold, radius, knee]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let orig = textureSample(orig_tex, src_samp, uv);
    let bloom = srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb);
    let intensity = select(u.params0.x, 0.85, u.params0.x <= 0.0);
    let lin = srgb_to_linear(orig.rgb) + bloom * intensity;
    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), orig.a);
}
