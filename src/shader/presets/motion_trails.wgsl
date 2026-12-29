// Temporal motion trails / long-exposure light persistence using prev_tex (Rgba16Float history).
// Auto-safe on frame 0 and hard cuts (history texture is cleared to alpha=0.0).
// params0 = [decay, threshold, blend, drift_px_y]
// params1 = [tint_r, tint_g, tint_b, mix_mode (0=max/screen, 1=ema)]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(7) var prev_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let curr = textureSample(src_tex, src_samp, uv);
    let drift_uv = vec2<f32>(0.0, u.params0.w * u.resolution.w);
    let prev = textureSample(prev_tex, src_samp, clamp(uv + drift_uv, vec2<f32>(0.0), vec2<f32>(1.0)));

    let decay = clamp(u.params0.x, 0.0, 0.99);
    let threshold = clamp(u.params0.y, 0.0, 1.0);
    let blend = clamp(u.params0.z, 0.0, 1.0);
    let tint = max(u.params1.xyz, vec3<f32>(0.0));
    let ema_mode = u.params1.w > 0.5;

    let curr_lin = srgb_to_linear(curr.rgb);
    if (prev.a < 0.001) {
        return curr;
    }

    let prev_lin = srgb_to_linear(prev.rgb);
    let prev_lum = luma(prev_lin);
    let mask = smoothstep(threshold * 0.6, threshold + 0.08, prev_lum);
    let trail_lin = prev_lin * decay * tint * mask;

    var out_lin = curr_lin;
    if (ema_mode) {
        out_lin = mix(curr_lin, max(curr_lin, trail_lin), blend);
    } else {
        out_lin = mix(curr_lin, max(curr_lin, trail_lin), blend);
        let soft_add = trail_lin * (1.0 - curr_lin) * (0.35 * blend);
        out_lin = clamp(out_lin + soft_add, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    return vec4<f32>(clamp(linear_to_srgb(out_lin), vec3<f32>(0.0), vec3<f32>(1.0)), curr.a);
}
