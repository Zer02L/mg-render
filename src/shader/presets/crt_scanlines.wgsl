// Single-pass CRT monitor emulation: gentle barrel curvature, scanlines, RGB subpixel offset, vignette.
// params0 = [curvature, scanline_strength, subpixel_px, vignette]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let curvature = select(u.params0.x, 0.14, u.params0.x <= 0.0);
    let scan_str = select(u.params0.y, 0.28, u.params0.y <= 0.0);
    let subpx = select(u.params0.z, 1.1, u.params0.z <= 0.0);
    let vignette = select(u.params0.w, 0.38, u.params0.w <= 0.0);

    let dc = uv * 2.0 - vec2<f32>(1.0);
    let r2 = dot(dc, dc);
    let warped = (dc * (1.0 + curvature * r2)) * 0.5 + vec2<f32>(0.5);
    let clamped_uv = clamp(warped, vec2<f32>(0.0), vec2<f32>(1.0));
    let dx = subpx * u.resolution.z;

    // Sample unconditionally in uniform control flow, then mask out-of-bounds pixels.
    let s_r = textureSample(src_tex, src_samp, clamp(clamped_uv + vec2<f32>(dx, 0.0), vec2<f32>(0.0), vec2<f32>(1.0))).r;
    let s_c = textureSample(src_tex, src_samp, clamped_uv);
    let s_b = textureSample(src_tex, src_samp, clamp(clamped_uv - vec2<f32>(dx, 0.0), vec2<f32>(0.0), vec2<f32>(1.0))).b;
    var lin = srgb_to_linear(vec3<f32>(s_r, s_c.g, s_b));

    let scan = 1.0 - clamp(scan_str, 0.0, 0.9) * (0.5 + 0.5 * sin(warped.y * u.resolution.y * 3.14159265));
    let mask_x = 0.94 + 0.06 * cos(pos.x * 2.0943951);
    let vig = 1.0 - smoothstep(0.32, 0.92, length(uv - vec2<f32>(0.5))) * clamp(vignette, 0.0, 1.0);
    lin = lin * scan * mask_x * vig;

    let inside = warped.x >= 0.0 && warped.x <= 1.0 && warped.y >= 0.0 && warped.y <= 1.0;
    let masked = select(vec3<f32>(0.0), lin, inside);
    return vec4<f32>(clamp(linear_to_srgb(masked), vec3<f32>(0.0), vec3<f32>(1.0)), s_c.a);
}
