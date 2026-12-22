// selective-recolor pass 1: OKLab/Power-Window/external-mask qualified highlight pass + horizontal 9-tap Gaussian blur.
// params0 = [key_hue_deg, key_hue_tol_deg, min_chroma, min_luma]
// params1 = [target_hue_deg, chroma_boost, strength, bloom_intensity]
// params2 = [win_cx, win_cy, win_rx, win_ry] (win_rx <= 0 or win_ry <= 0 disables window)
// params3 = [core_preserve, mask_only, show_mask, bloom_radius]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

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
    // White-core catch: when a Power Window is active or key tolerance covers full wheel, grab hot desaturated cores.
    let hot_core = smoothstep(max(u.params0.w + 0.12, 0.72), 0.96, lab.x) * (1.0 - smoothstep(0.0, 0.14, chroma));
    let full_wheel = select(0.0, 1.0, key_tol >= 179.0);
    let win_active = select(0.0, 1.0, u.params2.z > 0.0 && u.params2.w > 0.0);
    let core_enable = max(full_wheel, win_active);
    let qual = max(hue_m * chroma_m * luma_m, hot_core * core_enable);
    return clamp(qual * win * c.a, 0.0, 1.0);
}

fn bright_sample(uv: vec2<f32>, target_dir: vec2<f32>, boost: f32) -> vec3<f32> {
    let c = textureSample(src_tex, src_samp, uv);
    let m = eval_mask(c, uv);
    let lin = srgb_to_linear(c.rgb);
    let y = luma(lin);
    let bright = smoothstep(0.25, 0.85, y);
    let target_l = max(luma(lin), 0.35);
    let target_c = clamp(0.16 * boost, 0.04, 0.28);
    let tinted = max(oklab_to_linear(vec3<f32>(min(target_l + 0.18, 0.95), target_dir * target_c)), vec3<f32>(0.0));
    return tinted * (m * bright);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let target_rad = u.params1.x * (PI_VAL / 180.0);
    let target_dir = vec2<f32>(cos(target_rad), sin(target_rad));
    let boost = select(u.params1.y, 1.25, u.params1.y <= 0.0);
    let radius = select(u.params3.w, 2.2, u.params3.w <= 0.0);
    let step_x = u.resolution.z * radius;

    var acc = bright_sample(uv, target_dir, boost) * 0.227027;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 1.0, 0.0), target_dir, boost) * 0.1945946;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 1.0, 0.0), target_dir, boost) * 0.1945946;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 2.0, 0.0), target_dir, boost) * 0.1216216;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 2.0, 0.0), target_dir, boost) * 0.1216216;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 3.0, 0.0), target_dir, boost) * 0.054054;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 3.0, 0.0), target_dir, boost) * 0.054054;
    acc = acc + bright_sample(uv + vec2<f32>( step_x * 4.0, 0.0), target_dir, boost) * 0.016216;
    acc = acc + bright_sample(uv + vec2<f32>(-step_x * 4.0, 0.0), target_dir, boost) * 0.016216;

    return vec4<f32>(clamp(linear_to_srgb(acc), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
