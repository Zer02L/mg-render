// Motion-aware temporal deflicker / luminance stabilizer using prev_tex (Rgba16Float history).
// Blends toward the previous frame only where pixel change is small to suppress flicker without ghosting.
// params0 = [strength, motion_threshold, luma_only (0=rgb, 1=luma), unused]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(7) var prev_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let curr = textureSample(src_tex, src_samp, uv);
    let prev = textureSample(prev_tex, src_samp, uv);
    if (prev.a < 0.001) {
        return curr;
    }

    let strength = clamp(u.params0.x, 0.0, 0.92);
    let threshold = max(u.params0.y, 0.005);
    let luma_only = u.params0.z > 0.5;

    let c_lin = srgb_to_linear(curr.rgb);
    let p_lin = srgb_to_linear(prev.rgb);
    let diff = max(abs(c_lin.r - p_lin.r), max(abs(c_lin.g - p_lin.g), abs(c_lin.b - p_lin.b)));
    // Suppress ghosting on moving edges / high-contrast changes.
    let w = strength * (1.0 - smoothstep(threshold * 0.35, threshold, diff));

    var out_lin = mix(c_lin, p_lin, w);
    if (luma_only) {
        let cy = max(luma(c_lin), 1e-5);
        let py = luma(p_lin);
        let target_y = mix(cy, py, w);
        out_lin = clamp(c_lin * (target_y / cy), vec3<f32>(0.0), vec3<f32>(1.0));
    }

    return vec4<f32>(clamp(linear_to_srgb(out_lin), vec3<f32>(0.0), vec3<f32>(1.0)), curr.a);
}
