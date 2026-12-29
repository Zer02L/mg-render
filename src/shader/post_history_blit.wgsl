// Internal blit copying final postprod output into the Rgba16Float temporal history texture.
// Forces alpha = 1.0 so downstream temporal shaders distinguish valid history from cleared (0,0,0,0).
@group(0) @binding(0) var hist_src_tex: texture_2d<f32>;
@group(0) @binding(1) var hist_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dim = vec2<f32>(textureDimensions(hist_src_tex));
    let uv = pos.xy / max(dim, vec2<f32>(1.0));
    let c = textureSample(hist_src_tex, hist_samp, uv);
    return vec4<f32>(c.rgb, 1.0);
}
