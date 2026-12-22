// Single-pass 2-ink risograph halftone screen (deep indigo + vermilion) with subtle misregistration.
// params0 = [dot_scale_px, misregister_px, contrast, paper_grain]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

fn halftone_mask(p: vec2<f32>, angle: f32, scale_px: f32, coverage: f32) -> f32 {
    let cs = cos(angle);
    let sn = sin(angle);
    let rot = vec2<f32>(p.x * cs - p.y * sn, p.x * sn + p.y * cs) / scale_px;
    let cell = fract(rot) - vec2<f32>(0.5);
    let d = length(cell);
    let r = sqrt(clamp(coverage, 0.0, 1.0)) * 0.62;
    return 1.0 - smoothstep(max(r - 0.06, 0.0), r + 0.06, d);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let dot_px = select(u.params0.x, 5.5, u.params0.x <= 0.0);
    let misreg_px = select(u.params0.y, 2.2, u.params0.y <= 0.0);
    let contrast = select(u.params0.z, 1.22, u.params0.z <= 0.0);
    let grain = select(u.params0.w, 0.035, u.params0.w <= 0.0);

    let off = vec2<f32>(misreg_px, -misreg_px * 0.6) * u.resolution.zw;
    let c1 = srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb);
    let c2 = srgb_to_linear(textureSample(src_tex, src_samp, uv + off).rgb);
    let a = textureSample(src_tex, src_samp, uv).a;

    // Split luminance into cool indigo density and warm vermilion density.
    let y1 = clamp((luma(c1) - 0.18) * contrast + 0.18, 0.0, 1.0);
    let indigo_cov = clamp((1.0 - y1) * 0.95 + max(c1.b - c1.r, 0.0) * 0.55, 0.0, 1.0);
    let verm_cov = clamp(max(c2.r - c2.g * 0.65, 0.0) * 1.45 + (1.0 - luma(c2)) * 0.25, 0.0, 1.0);

    let m_indigo = halftone_mask(pos.xy, 0.26, dot_px, indigo_cov);
    let m_verm = halftone_mask(pos.xy + vec2<f32>(misreg_px, 0.0), 0.78, dot_px * 1.03, verm_cov);

    let paper = vec3<f32>(0.90, 0.85, 0.74);
    let ink_indigo = vec3<f32>(0.04, 0.09, 0.29);
    let ink_verm = vec3<f32>(0.78, 0.13, 0.08);

    var lin = mix(paper, paper * ink_indigo * 1.35, m_indigo * 0.92);
    lin = mix(lin, lin * ink_verm * 1.32, m_verm * 0.88);
    let paper_tooth = (hash21(pos.xy * 0.75) - 0.5) * grain;
    lin = max(lin + vec3<f32>(paper_tooth), vec3<f32>(0.0));

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), a);
}
