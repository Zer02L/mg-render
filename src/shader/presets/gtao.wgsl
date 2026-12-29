// Screen-space ambient occlusion (horizon-based GTAO-lite) + short sun contact shadows.
// Requires G-buffer (`depth_tex` .r=metres/.b=hit, `normal_tex` camera-space).
// params0 = [strength, radius_px, bias, contact_strength]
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
    let src = textureSample(src_tex, src_samp, uv);
    let d_center = textureSample(depth_tex, src_samp, uv);
    if (d_center.b < 0.5) {
        return src;
    }

    let strength = select(u.params0.x, 0.72, u.params0.x <= 0.0);
    let radius_px = clamp(select(u.params0.y, 18.0, u.params0.y <= 0.0), 4.0, 64.0);
    let bias = select(u.params0.z, 0.06, u.params0.z <= 0.0);
    let contact_str = clamp(u.params0.w, 0.0, 1.0);

    let z0 = d_center.r;
    let n0 = normalize(textureSample(normal_tex, src_samp, uv).rgb * 2.0 - vec3<f32>(1.0));
    let rot = hash12(pos.xy) * 6.2831853;
    let texel = u.resolution.zw;

    // 8-tap golden-angle spiral occlusion in camera depth space.
    var occ = 0.0;
    var valid = 0.0;
    for (var i = 0; i < 8; i++) {
        let fi = f32(i);
        let t = (fi + 0.5) / 8.0;
        let ang = rot + fi * 2.3999632;
        let r = radius_px * sqrt(t);
        let off = vec2<f32>(cos(ang), sin(ang)) * r * texel;
        let suv = clamp(uv + off, vec2<f32>(0.0), vec2<f32>(1.0));
        let ds = textureSample(depth_tex, src_samp, suv);
        if (ds.b > 0.5) {
            let dz = z0 - ds.r;
            let range = smoothstep(0.0, 1.0, 1.0 - abs(dz) / max(z0 * 0.28, 0.8));
            let hit = smoothstep(bias, bias + 0.55, dz);
            // Weight softly by normal agreement so flat walls don't self-occlude.
            let ns = normalize(textureSample(normal_tex, src_samp, suv).rgb * 2.0 - vec3<f32>(1.0));
            let crease = clamp(1.0 - max(0.0, dot(n0, ns)) * 0.65, 0.25, 1.0);
            occ += hit * range * crease;
            valid += 1.0;
        }
    }
    var ao = 1.0;
    if (valid > 0.0) {
        ao = clamp(1.0 - (occ / valid) * strength * 1.4, 0.2, 1.0);
    }

    // Short screen-space contact shadow toward upper-right key light.
    var contact = 0.0;
    if (contact_str > 0.001) {
        let sun_uv_dir = normalize(vec2<f32>(0.62, -0.78));
        for (var s = 1; s <= 4; s++) {
            let dist = f32(s) * (radius_px * 0.28);
            let suv = clamp(uv + sun_uv_dir * dist * texel, vec2<f32>(0.0), vec2<f32>(1.0));
            let ds = textureSample(depth_tex, src_samp, suv);
            if (ds.b > 0.5) {
                let dz = z0 - ds.r;
                if (dz > bias * 0.8 && dz < z0 * 0.14 + 0.45) {
                    contact = max(contact, 1.0 - f32(s) / 5.0);
                }
            }
        }
    }

    var lin = srgb_to_linear(src.rgb);
    let shade = ao * (1.0 - contact * contact_str * 0.55);
    // Subtle cool shadow bounce inside crevices.
    lin = lin * mix(vec3<f32>(0.88, 0.92, 1.0), vec3<f32>(1.0), shade) * shade;
    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), src.a);
}
