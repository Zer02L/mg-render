// selective-recolor pass 3: luma-guided 5-tap mask smoothing, OKLab recolor with white-core preservation, colored bloom, and mask preview.
// params0 = [key_hue_deg, key_hue_tol_deg, min_chroma, min_luma]
// params1 = [target_hue_deg, chroma_boost, strength, bloom_intensity]
// params2 = [win_cx, win_cy, win_rx, win_ry] (win_rx <= 0 or win_ry <= 0 disables window)
// params3 = [core_preserve, mask_only, show_mask, bloom_radius]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;

const PI_VAL: f32 = 3.14159265;

fn linear_to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = 0.41222146 * c.r + 0.53633255 * c.g + 0.051445995 * c.b;
    let m = 0.2119035 * c.r + 0.6806995 * c.g + 0.10739696 * c.b;
    let s = 0.08830246 * c.r + 0.28171885 * c.g + 0.6299787 * c.b;
    let l_ = pow(max(l, 0.0), 1.0 / 3.0);
    let m_ = pow(max(m, 0.0), 1.0 / 3.0);
    let s_ = pow(max(s, 0.0), 1.0 / 3.0);
    return vec3<f32>(
        0.21045426 * l_ + 0.7936178 * m_ - 0.004072047 * s_,
        1.9779985 * l_ - 2.4285922 * m_ + 0.4505937 * s_,
        0.025904037 * l_ + 0.78277177 * m_ - 0.80867577 * s_,
    );
}

fn oklab_to_linear(lab: vec3<f32>) -> vec3<f32> {
    let l_ = lab.x + 0.39633778 * lab.y + 0.21580376 * lab.z;
    let m_ = lab.x - 0.105561346 * lab.y - 0.06385417 * lab.z;
    let s_ = lab.x - 0.08948418 * lab.y - 1.2914855 * lab.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec3<f32>(
        4.0767417 * l - 3.3077116 * m + 0.23096994 * s,
        -1.268438 * l + 2.6097574 * m - 0.34131938 * s,
        -0.0041960863 * l - 0.7034186 * m + 1.7076147 * s,
    );
}

fn hue_diff_deg(a: f32, b: f32) -> f32 {
    let d = abs(a - b) % 360.0;
    return select(d, 360.0 - d, d > 180.0);
}

fn window_mask(uv: vec2<f32>) -> f32 {
    let rx = u.params2.z;
    let ry = u.params2.w;
    if (rx <= 0.0 || ry <= 0.0) {
        return 1.0;
    }
    let d = (uv - u.params2.xy) / vec2<f32>(rx, ry);
    let r = length(d);
    return 1.0 - smoothstep(0.68, 1.08, r);
}

fn eval_mask(c: vec4<f32>, uv: vec2<f32>) -> f32 {
    let win = window_mask(uv);
    if (u.params3.y > 0.5) {
        return clamp(c.a * win, 0.0, 1.0);
    }
    let lin = srgb_to_linear(c.rgb);
    let lab = linear_to_oklab(lin);
    let chroma = length(lab.yz);
    let hue_rad = select(atan2(lab.z, lab.y), 0.0, chroma < 0.0001);
    let hue_deg = select(hue_rad * (180.0 / PI_VAL), hue_rad * (180.0 / PI_VAL) + 360.0, hue_rad < 0.0);

    let key_tol = max(u.params0.y, 1.0);
    let soft_tol = key_tol * 1.35 + 6.0;
    let h_dist = hue_diff_deg(hue_deg, u.params0.x);
    let hue_m = 1.0 - smoothstep(key_tol * 0.65, soft_tol, h_dist);
    let c_soft = max(u.params0.z * 0.45, 0.012);
    let chroma_m = smoothstep(max(u.params0.z - c_soft, 0.0), u.params0.z + c_soft, chroma);
    let l_soft = 0.08;
    let luma_m = smoothstep(u.params0.w - l_soft, u.params0.w + l_soft, lab.x);
    let hot_core = smoothstep(max(u.params0.w + 0.12, 0.72), 0.96, lab.x) * (1.0 - smoothstep(0.0, 0.14, chroma));
    let full_wheel = select(0.0, 1.0, key_tol >= 179.0);
    let win_active = select(0.0, 1.0, u.params2.z > 0.0 && u.params2.w > 0.0);
    let core_enable = max(full_wheel, win_active);
    let qual = max(hue_m * chroma_m * luma_m, hot_core * core_enable);
    return clamp(qual * win * c.a, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let off = u.resolution.zw * 1.5;

    let c0 = textureSample(orig_tex, src_samp, uv);
    let c1 = textureSample(orig_tex, src_samp, uv + vec2<f32>( off.x, 0.0));
    let c2 = textureSample(orig_tex, src_samp, uv + vec2<f32>(-off.x, 0.0));
    let c3 = textureSample(orig_tex, src_samp, uv + vec2<f32>(0.0,  off.y));
    let c4 = textureSample(orig_tex, src_samp, uv + vec2<f32>(0.0, -off.y));
    let bloom = srgb_to_linear(textureSample(src_tex, src_samp, uv).rgb);

    // 5-tap luma-guided bilateral smoothing reduces H.264 YUV 4:2:0 2x2 chroma stair-stepping.
    let y0 = luma(c0.rgb);
    let m0 = eval_mask(c0, uv);
    let w1 = exp(-abs(luma(c1.rgb) - y0) * 12.0);
    let w2 = exp(-abs(luma(c2.rgb) - y0) * 12.0);
    let w3 = exp(-abs(luma(c3.rgb) - y0) * 12.0);
    let w4 = exp(-abs(luma(c4.rgb) - y0) * 12.0);
    let m_sum = m0 * 2.0
        + eval_mask(c1, uv + vec2<f32>( off.x, 0.0)) * w1
        + eval_mask(c2, uv + vec2<f32>(-off.x, 0.0)) * w2
        + eval_mask(c3, uv + vec2<f32>(0.0,  off.y)) * w3
        + eval_mask(c4, uv + vec2<f32>(0.0, -off.y)) * w4;
    let w_sum = 2.0 + w1 + w2 + w3 + w4;
    let m = clamp(m_sum / w_sum, 0.0, 1.0);

    let show_mask = u.params3.z;
    if (show_mask >= 1.5) {
        return vec4<f32>(vec3<f32>(m), 1.0);
    }
    if (show_mask > 0.5) {
        let dimmed = c0.rgb * 0.35;
        let overlay = mix(dimmed, vec3<f32>(1.0, 0.15, 0.25), m * 0.78);
        return vec4<f32>(overlay, 1.0);
    }

    let orig_lin = srgb_to_linear(c0.rgb);
    let lab = linear_to_oklab(orig_lin);
    let orig_chroma = length(lab.yz);
    let target_rad = u.params1.x * (PI_VAL / 180.0);
    let target_dir = vec2<f32>(cos(target_rad), sin(target_rad));
    let boost = select(u.params1.y, 1.25, u.params1.y <= 0.0);
    let strength = clamp(u.params1.z, 0.0, 1.0);
    let bloom_int = max(u.params1.w, 0.0);
    let core_preserve = select(u.params3.x, 0.92, u.params3.x <= 0.0);

    // Inject minimum target chroma for low-saturation warm/white lights while keeping peak cores white-hot.
    let min_inject = 0.14 * boost * smoothstep(0.15, 0.65, lab.x);
    let new_chroma = max(orig_chroma * boost, min_inject);
    let core_keep = smoothstep(core_preserve, 1.02, lab.x);
    let final_chroma = mix(new_chroma, min(new_chroma * 0.28, 0.06), core_keep);
    let recolored_lin = clamp(
        oklab_to_linear(vec3<f32>(lab.x, target_dir * final_chroma)),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    let lin_out = mix(orig_lin, recolored_lin, m * strength) + bloom * (bloom_int * strength);
    return vec4<f32>(clamp(linear_to_srgb(lin_out), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
