// Bilateral depth/normal-aware upsample and additive composite for half-res SSGI.
// params0 = [intensity, radius_px, bias, thickness]
@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(3) var orig_tex: texture_2d<f32>;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;
@group(0) @binding(5) var normal_tex: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let orig = textureSample(orig_tex, src_samp, uv);
    let d0 = textureSample(depth_tex, src_samp, uv);
    if (d0.b < 0.5) {
        return orig;
    }

    let intensity = clamp(select(u.params0.x, 0.65, u.params0.x <= 0.0), 0.0, 2.5);
    let z0 = d0.r;
    let n0 = normalize(textureSample(normal_tex, src_samp, uv).rgb * 2.0 - vec3<f32>(1.0));
    let texel = u.resolution.zw * 2.0;

    // 5-tap cross bilateral blur upsampling the half-res SSGI buffer.
    var sum = vec3<f32>(0.0);
    var wsum = 0.0;
    let offsets = array<vec2<f32>, 5>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(-1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, -1.0),
    );
    for (var i = 0; i < 5; i++) {
        let suv = clamp(uv + offsets[i] * texel, vec2<f32>(0.0), vec2<f32>(1.0));
        let ds = textureSample(depth_tex, src_samp, suv);
        let ns = normalize(textureSample(normal_tex, src_samp, suv).rgb * 2.0 - vec3<f32>(1.0));
        let dz = abs(z0 - ds.r) / max(z0 * 0.25, 0.5);
        let w_depth = exp(-dz * dz * 2.0);
        let w_norm = pow(max(0.0, dot(n0, ns)), 2.0);
        let w = select(w_depth * w_norm, 1.0, i == 0) * select(1.0, 0.0, ds.b < 0.5);
        sum += srgb_to_linear(textureSample(src_tex, src_samp, suv).rgb) * w;
        wsum += w;
    }

    let gi = select(vec3<f32>(0.0), sum / max(wsum, 1e-4), wsum > 1e-4);
    let base_lin = srgb_to_linear(orig.rgb);
    let out_lin = base_lin + gi * intensity * (vec3<f32>(0.35) + base_lin * 0.65);
    return vec4<f32>(clamp(linear_to_srgb(out_lin), vec3<f32>(0.0), vec3<f32>(1.0)), orig.a);
}
