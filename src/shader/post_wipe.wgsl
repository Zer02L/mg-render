struct WipeUniforms {
    resolution: vec4<f32>, // width, height, 1/width, 1/height
    params: vec4<f32>,     // x = split_x (0..1), y = line_px
};

@group(0) @binding(0) var<uniform> u: WipeUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let orig = textureSample(orig_tex, samp, uv);
    let processed = textureSample(src_tex, samp, uv);
    let split_x = clamp(u.params.x, 0.0, 1.0);
    var col = select(orig.rgb, processed.rgb, uv.x >= split_x);
    let line_px = max(u.params.y, 1.0);
    let dist_px = abs(pos.x - split_x * u.resolution.x);
    if (dist_px <= line_px * 0.5) {
        col = mix(col, vec3<f32>(1.0), 0.85);
    }
    return vec4<f32>(col, 1.0);
}
