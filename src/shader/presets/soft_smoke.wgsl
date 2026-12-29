// Stateless rising curl-FBM smoke plume with soft depth fading against `depth_tex`.
// params0 = [opacity, origin_x, origin_y, width]
// params1 = [rise_speed, scale, warmth, fade_depth_m]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;

fn sm_hash(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn sm_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(sm_hash(i), sm_hash(i + vec2<f32>(1.0, 0.0)), s.x),
        mix(sm_hash(i + vec2<f32>(0.0, 1.0)), sm_hash(i + vec2<f32>(1.0, 1.0)), s.x),
        s.y,
    );
}

fn sm_fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var acc = 0.0;
    var amp = 0.52;
    for (var i = 0; i < 4; i++) {
        acc += amp * sm_noise(p);
        p = p * 2.05 + vec2<f32>(9.2, 5.7);
        amp *= 0.48;
    }
    return acc;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);
    let ds = textureSample(depth_tex, src_samp, uv);

    let opacity = clamp(select(u.params0.x, 0.72, u.params0.x <= 0.0), 0.0, 1.0);
    let ox = select(u.params0.y, 0.5, u.params0.y <= 0.0);
    let oy = select(u.params0.z, 0.88, u.params0.z <= 0.0);
    let plume_w = max(select(u.params0.w, 0.16, u.params0.w <= 0.0), 0.03);
    let speed = select(u.params1.x, 0.75, u.params1.x <= 0.0);
    let scale = max(select(u.params1.y, 6.0, u.params1.y <= 0.0), 1.0);
    let warmth = clamp(u.params1.z, 0.0, 1.0);
    let fade_d = max(select(u.params1.w, 12.0, u.params1.w <= 0.0), 0.5);

    let height = oy - uv.y;
    if (height < -0.05) {
        return src;
    }
    let spread = plume_w * (0.45 + max(height, 0.0) * 1.9);
    let t = u.time.x * speed;
    let sway = (sm_noise(vec2<f32>(height * 3.0 - t * 0.6, 1.7)) - 0.5) * spread * 0.55;
    let dx = (uv.x - ox + sway) / spread;
    let shape = exp(-dx * dx * 2.2) * smoothstep(-0.04, 0.08, height) * (1.0 - smoothstep(0.35, 0.95, height));
    let n = sm_fbm(vec2<f32>((uv.x - ox) * scale, uv.y * scale + t));
    let soft_depth = select(1.0, smoothstep(0.2, fade_d, ds.r), ds.b > 0.5);
    let alpha = clamp(shape * smoothstep(0.22, 0.78, n) * opacity * (0.45 + 0.55 * soft_depth), 0.0, 0.92);

    let col = mix(vec3<f32>(0.42, 0.44, 0.48), vec3<f32>(0.68, 0.58, 0.48), warmth * (1.0 - clamp(height * 1.4, 0.0, 1.0)));
    let lin = mix(srgb_to_linear(src.rgb), col, alpha);
    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
