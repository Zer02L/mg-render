// Stateless stylized FBM fire plume (additive glow, zero simulation state, O(1) seek).
// params0 = [intensity, origin_x, origin_y, width]
// params1 = [height, speed, scale, core_heat]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

fn fl_hash(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn fl_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(fl_hash(i), fl_hash(i + vec2<f32>(1.0, 0.0)), s.x),
        mix(fl_hash(i + vec2<f32>(0.0, 1.0)), fl_hash(i + vec2<f32>(1.0, 1.0)), s.x),
        s.y,
    );
}

fn fl_fbm(p_in: vec2<f32>) -> f32 {
    var p = p_in;
    var acc = 0.0;
    var amp = 0.55;
    for (var i = 0; i < 4; i++) {
        acc += amp * fl_noise(p);
        p = p * 2.1 + vec2<f32>(3.1, 7.9);
        amp *= 0.45;
    }
    return acc;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let src = textureSample(src_tex, src_samp, uv);

    let intensity = max(select(u.params0.x, 1.25, u.params0.x <= 0.0), 0.0);
    let ox = select(u.params0.y, 0.5, u.params0.y <= 0.0);
    let oy = select(u.params0.z, 0.88, u.params0.z <= 0.0);
    let fw = max(select(u.params0.w, 0.14, u.params0.w <= 0.0), 0.03);
    let fh = max(select(u.params1.x, 0.46, u.params1.x <= 0.0), 0.05);
    let speed = select(u.params1.y, 2.2, u.params1.y <= 0.0);
    let scale = max(select(u.params1.z, 7.5, u.params1.z <= 0.0), 1.0);
    let heat = max(select(u.params1.w, 1.15, u.params1.w <= 0.0), 0.2);

    let y = (oy - uv.y) / fh;
    if (y < -0.1 || y > 1.25) {
        return src;
    }
    let taper = max(1.0 - y * 0.72, 0.18);
    let x = (uv.x - ox) / (fw * taper);
    let dist = x * x + max(0.0, y - 0.12) * max(0.0, y - 0.12) * 0.85;
    let n = fl_fbm(vec2<f32>(x * scale * 0.45, y * scale - u.time.x * speed));
    let flame = clamp((n * heat - dist * 0.65) * smoothstep(-0.08, 0.12, y) * (1.0 - smoothstep(0.65, 1.2, y)), 0.0, 1.5);

    let red = vec3<f32>(1.0, 0.14, 0.02);
    let orange = vec3<f32>(1.0, 0.52, 0.06);
    let white = vec3<f32>(1.0, 0.96, 0.72);
    let fcol = mix(red, mix(orange, white, smoothstep(0.55, 1.05, flame)), smoothstep(0.1, 0.6, flame));

    let lin = srgb_to_linear(src.rgb) + fcol * flame * intensity;
    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
