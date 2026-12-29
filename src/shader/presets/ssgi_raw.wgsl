// Half-resolution stateless Screen-Space Global Illumination (SSGI) bounce estimator.
// Samples 4 golden-angle directions over G-buffer depth + normal + color (zero history).
// params0 = [intensity, radius_px, bias, thickness]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;
@group(0) @binding(5) var normal_tex: texture_2d<f32>;

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let d0 = textureSample(depth_tex, src_samp, uv);
    if (d0.b < 0.5) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }

    let radius_px = clamp(select(u.params0.y, 44.0, u.params0.y <= 0.0), 8.0, 128.0);
    let bias = max(select(u.params0.z, 0.08, u.params0.z <= 0.0), 0.01);
    let thickness = max(select(u.params0.w, 2.5, u.params0.w <= 0.0), 0.25);

    let z0 = d0.r;
    let n0 = normalize(textureSample(normal_tex, src_samp, uv).rgb * 2.0 - vec3<f32>(1.0));
    let rot = hash12(pos.xy) * 6.2831853;
    let texel = u.resolution.zw;

    // 4 golden-angle directions x 3 march steps = 12 taps at half-res (fast & stateless).
    var bounce = vec3<f32>(0.0);
    var weight_sum = 0.0;
    for (var d = 0; d < 4; d++) {
        let ang = rot + f32(d) * 1.5707963;
        let dir = vec2<f32>(cos(ang), sin(ang));
        for (var s = 1; s <= 3; s++) {
            let t = f32(s) / 3.0;
            let suv = clamp(uv + dir * (radius_px * t) * texel, vec2<f32>(0.0), vec2<f32>(1.0));
            let ds = textureSample(depth_tex, src_samp, suv);
            if (ds.b < 0.5) {
                continue;
            }
            let dz = z0 - ds.r;
            if (dz > bias && dz < thickness) {
                let ns = normalize(textureSample(normal_tex, src_samp, suv).rgb * 2.0 - vec3<f32>(1.0));
                let align = clamp(dot(n0, vec3<f32>(dir.x, -dir.y, 0.35)), 0.0, 1.0);
                let face_w = clamp(1.0 - max(0.0, dot(n0, ns)) * 0.4, 0.25, 1.0);
                let falloff = (1.0 - t * 0.72) * (1.0 - dz / thickness);
                let w = max(align, 0.2) * face_w * falloff;
                let sc = srgb_to_linear(textureSample(src_tex, src_samp, suv).rgb);
                bounce += sc * w;
                weight_sum += w;
                break;
            }
        }
    }

    let irr = select(vec3<f32>(0.0), bounce / max(weight_sum, 1.0), weight_sum > 0.001);
    let ao_fade = clamp(weight_sum * 0.35, 0.0, 1.0);
    return vec4<f32>(clamp(linear_to_srgb(irr * ao_fade), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
