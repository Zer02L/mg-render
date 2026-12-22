struct LutUniforms {
    domain_min_size: vec4<f32>, // xyz = domain_min, w = lut_size
    domain_max_mix: vec4<f32>,  // xyz = domain_max, w = mix
    flags: vec4<f32>,           // x = input_is_linear (0=srgb, 1=linear)
};

@group(0) @binding(0) var<uniform> u: LutUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var lut_tex: texture_3d<f32>;

fn srgb_to_lin(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn lin_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let cl = max(c, vec3<f32>(0.0));
    let lo = cl * 12.92;
    let hi = 1.055 * pow(cl, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, cl <= vec3<f32>(0.0031308));
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(src_tex));
    let uv = pos.xy / max(dims, vec2<f32>(1.0));
    let src = textureSample(src_tex, samp, uv);
    let is_lin = u.flags.x > 0.5;
    let working = select(src.rgb, srgb_to_lin(src.rgb), is_lin);

    let dmin = u.domain_min_size.xyz;
    let dmax = u.domain_max_mix.xyz;
    let span = max(dmax - dmin, vec3<f32>(1e-6));
    let norm = clamp((working - dmin) / span, vec3<f32>(0.0), vec3<f32>(1.0));

    let size = max(u.domain_min_size.w, 2.0);
    let uvw = norm * ((size - 1.0) / size) + vec3<f32>(0.5 / size);
    let lut_rgb = textureSample(lut_tex, samp, uvw).rgb;
    let graded = select(lut_rgb, lin_to_srgb(lut_rgb), is_lin);

    let mix_amt = clamp(u.domain_max_mix.w, 0.0, 1.0);
    return vec4<f32>(clamp(mix(src.rgb, graded, mix_amt), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
