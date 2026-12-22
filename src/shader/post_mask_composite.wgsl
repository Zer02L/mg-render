struct MaskUniforms {
    resolution: vec4<f32>, // width, height, 1/width, 1/height
    params: vec4<f32>,     // x = feather_px, y = show_mask (0=composite, 1=ruby)
};

@group(0) @binding(0) var<uniform> u: MaskUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let processed = textureSample(src_tex, samp, uv);
    let orig = textureSample(orig_tex, samp, uv);
    var m = orig.a;

    if (u.params.x > 0.0) {
        let r = u.resolution.zw * u.params.x;
        let d = r * 0.70710678;
        var acc = orig.a * 0.20;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>( r.x, 0.0)).a * 0.125;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>(-r.x, 0.0)).a * 0.125;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>(0.0,  r.y)).a * 0.125;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>(0.0, -r.y)).a * 0.125;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>( d.x,  d.y)).a * 0.075;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>(-d.x,  d.y)).a * 0.075;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>( d.x, -d.y)).a * 0.075;
        acc = acc + textureSample(orig_tex, samp, uv + vec2<f32>(-d.x, -d.y)).a * 0.075;
        m = clamp(acc, 0.0, 1.0);
    }

    if (u.params.y > 0.5) {
        let dimmed = orig.rgb * 0.35;
        let overlay = mix(dimmed, vec3<f32>(1.0, 0.15, 0.25), m * 0.8);
        return vec4<f32>(overlay, 1.0);
    }
    return vec4<f32>(mix(orig.rgb, processed.rgb, m), 1.0);
}
