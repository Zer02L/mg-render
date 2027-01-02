// Depth-of-field (CoC bokeh blur) over the scene G-buffer (`depth_tex` at @binding(4)).
// params0 = [focus_dist_m, aperture_radius_px, focal_range_m, max_blur_px]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;

fn sample_coc(uv: vec2<f32>, focus: f32, range_m: f32, max_px: f32) -> f32 {
    let d = textureSample(depth_tex, src_samp, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0))).r;
    if (d <= 0.0001) {
        return max_px * 0.65;
    }
    let coc = abs(d - focus) / max(range_m, 0.25);
    return clamp(coc, 0.0, 1.0) * max_px;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let base = textureSample(src_tex, src_samp, uv);
    let focus = max(u.params0.x, 0.25);
    let aperture = clamp(u.params0.y, 0.0, 16.0);
    let range_m = max(u.params0.z, 0.25);
    let max_px = clamp(u.params0.w, 1.0, 20.0);

    let radius_px = sample_coc(uv, focus, range_m, min(aperture, max_px));
    if (radius_px < 0.35) {
        return base;
    }

    let inv_res = u.resolution.zw;
    var sum = base.rgb;
    var wsum = 1.0;

    // 12-tap rotated golden-angle bokeh disk (stateless, deterministic, cheap on 1080p).
    let golden = 2.39996323;
    for (var i = 1; i <= 12; i = i + 1) {
        let fi = f32(i);
        let r = sqrt(fi / 12.0) * radius_px;
        let a = fi * golden;
        let off = vec2<f32>(cos(a), sin(a)) * r * inv_res;
        let suv = clamp(uv + off, vec2<f32>(0.0), vec2<f32>(1.0));
        let scoc = sample_coc(suv, focus, range_m, min(aperture, max_px));
        // Prevent crisp foreground edges from bleeding aggressively into background.
        let w = smoothstep(0.0, 1.0, (scoc + 0.75) / max(radius_px, 0.75));
        let scol = textureSample(src_tex, src_samp, suv).rgb;
        sum = sum + scol * w;
        wsum = wsum + w;
    }
    return vec4<f32>(sum / max(wsum, 0.001), base.a);
}
