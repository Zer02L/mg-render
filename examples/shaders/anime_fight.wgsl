// Custom anime fight G-buffer post-production shader for `mg-render render --post-shader`.
// Combines crisp comic ink outlines (depth + normal + matte Sobel), quantized cel shading,
// soft emissive glow halation for energy blades/slashes, radial anime speed lines,
// chromatic RGB hit punch, and high-contrast impact-frame flashes!
//
// Uniform layout (keyframed via anime_fight_params.json):
//   params0 = [impact_flash, speed_lines, chroma_split, vignette]
//   params1 = [impact_mode (0=cyan, 0.5=crimson, 1=bw_invert), cel_strength, ink_strength, bloom_strength]

@group(0) @binding(0) var<uniform> u: PostUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;
@group(0) @binding(4) var depth_tex: texture_2d<f32>;
@group(0) @binding(5) var normal_tex: texture_2d<f32>;
@group(0) @binding(6) var matte_tex: texture_2d<f32>;

fn sample_color_chroma(uv: vec2<f32>, amt: f32) -> vec3<f32> {
    let dir = uv - vec2<f32>(0.5);
    let r = textureSample(src_tex, src_samp, clamp(uv + dir * amt, vec2<f32>(0.0), vec2<f32>(1.0))).r;
    let g = textureSample(src_tex, src_samp, uv).g;
    let b = textureSample(src_tex, src_samp, clamp(uv - dir * amt, vec2<f32>(0.0), vec2<f32>(1.0))).b;
    return vec3<f32>(r, g, b);
}

fn edge_ink(p: vec2<i32>, dims: vec2<i32>) -> f32 {
    let c_p = clamp(p, vec2<i32>(0), dims - vec2<i32>(1));
    let c_l = clamp(p + vec2<i32>(-1, 0), vec2<i32>(0), dims - vec2<i32>(1));
    let c_r = clamp(p + vec2<i32>( 1, 0), vec2<i32>(0), dims - vec2<i32>(1));
    let c_u = clamp(p + vec2<i32>( 0,-1), vec2<i32>(0), dims - vec2<i32>(1));
    let c_d = clamp(p + vec2<i32>( 0, 1), vec2<i32>(0), dims - vec2<i32>(1));

    // Matte discontinuity catches crisp hero/weapon/prop silhouettes cleanly.
    let mc = textureLoad(matte_tex, c_p, 0).rgb;
    let ml = length(mc - textureLoad(matte_tex, c_l, 0).rgb);
    let mr = length(mc - textureLoad(matte_tex, c_r, 0).rgb);
    let mu = length(mc - textureLoad(matte_tex, c_u, 0).rgb);
    let md = length(mc - textureLoad(matte_tex, c_d, 0).rgb);
    let e_matte = smoothstep(0.06, 0.22, max(max(ml, mr), max(mu, md)));

    // Depth discontinuity (meters in .r, hit flag in .b).
    let dc = textureLoad(depth_tex, c_p, 0);
    if (dc.b < 0.5) {
        return e_matte;
    }
    let dl = abs(dc.r - textureLoad(depth_tex, c_l, 0).r);
    let dr = abs(dc.r - textureLoad(depth_tex, c_r, 0).r);
    let du = abs(dc.r - textureLoad(depth_tex, c_u, 0).r);
    let dd = abs(dc.r - textureLoad(depth_tex, c_d, 0).r);
    let d_thr = max(0.35, dc.r * 0.08);
    let e_depth = smoothstep(d_thr, d_thr * 2.2, max(max(dl, dr), max(du, dd)));

    // Normal crease lines (keep subtle so rounded bodies stay clean).
    let nc = textureLoad(normal_tex, c_p, 0).rgb;
    let nl = length(nc - textureLoad(normal_tex, c_l, 0).rgb);
    let nr = length(nc - textureLoad(normal_tex, c_r, 0).rgb);
    let nu = length(nc - textureLoad(normal_tex, c_u, 0).rgb);
    let nd = length(nc - textureLoad(normal_tex, c_d, 0).rgb);
    let e_norm = smoothstep(0.38, 0.72, max(max(nl, nr), max(nu, nd))) * 0.65;

    return clamp(max(e_matte, max(e_depth, e_norm)), 0.0, 1.0);
}

fn local_bloom(uv: vec2<f32>, texel: vec2<f32>) -> vec3<f32> {
    var acc = vec3<f32>(0.0);
    let r1 = texel * 5.0;
    let r2 = texel * 11.0;
    let dirs = array<vec2<f32>, 8>(
        vec2<f32>( 1.0,  0.0), vec2<f32>(-1.0,  0.0),
        vec2<f32>( 0.0,  1.0), vec2<f32>( 0.0, -1.0),
        vec2<f32>( 0.7,  0.7), vec2<f32>(-0.7,  0.7),
        vec2<f32>( 0.7, -0.7), vec2<f32>(-0.7, -0.7),
    );
    for (var i = 0; i < 8; i = i + 1) {
        let s1 = srgb_to_linear(textureSample(src_tex, src_samp, clamp(uv + dirs[i] * r1, vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
        let s2 = srgb_to_linear(textureSample(src_tex, src_samp, clamp(uv + dirs[i] * r2, vec2<f32>(0.0), vec2<f32>(1.0))).rgb);
        let b1 = max(s1 - vec3<f32>(0.42), vec3<f32>(0.0));
        let b2 = max(s2 - vec3<f32>(0.48), vec3<f32>(0.0));
        acc = acc + b1 * 0.7 + b2 * 0.45;
    }
    return acc / 8.0;
}

fn radial_speed_lines(uv: vec2<f32>, frame_idx: f32) -> f32 {
    let centered = (uv - vec2<f32>(0.5)) * vec2<f32>(1.777, 1.0);
    let dist = length(centered);
    let ang = atan2(centered.y, centered.x);
    // Razor-thin hand-inked tapered anime needle lines around screen perimeter!
    let tick = floor(frame_idx * 0.5);
    let n_rays = 110.0;
    let phase = (ang + 3.14159265) / 6.2831853 * n_rays;
    let sector = floor(phase);
    let frac = fract(phase) - 0.5;
    let h1 = hash21(vec2<f32>(sector, tick + 3.7));
    let h2 = hash21(vec2<f32>(sector * 2.3 + 17.0, tick + 9.2));
    let ray_on = step(0.62, h2);
    // Taper width inward so lines fade to razor points toward the arena center.
    let inner = mix(0.56, 0.78, h1);
    let mask_r = smoothstep(inner, inner + 0.24, dist);
    let half_w = mix(0.03, 0.14, mask_r);
    let needle = 1.0 - smoothstep(half_w * 0.4, half_w, abs(frac));
    return ray_on * mask_r * needle;
}

@fragment
fn fs_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * u.resolution.zw;
    let texel = u.resolution.zw;
    let dims = vec2<i32>(u.resolution.xy);
    let p = vec2<i32>(floor(pos.xy));

    let impact_flash   = clamp(u.params0.x, 0.0, 1.0);
    let speed_amt      = clamp(u.params0.y, 0.0, 1.0);
    let chroma_amt     = clamp(u.params0.z, 0.0, 0.04);
    let vig_amt        = select(u.params0.w, 0.36, u.params0.w <= 0.0);

    let impact_mode    = clamp(u.params1.x, 0.0, 1.0);
    let cel_strength   = select(u.params1.y, 0.52, u.params1.y <= 0.0);
    let ink_strength   = select(u.params1.z, 0.85, u.params1.z <= 0.0);
    let bloom_strength = select(u.params1.w, 0.65, u.params1.w <= 0.0);

    let base_srgb = sample_color_chroma(uv, chroma_amt);
    var lin = srgb_to_linear(base_srgb);

    // Subtle quantized cel-shading bands for punchy anime look while protecting bright energy cores.
    let lum = luma(lin);
    let is_emissive = smoothstep(0.55, 0.90, lum);
    let q_lum = floor(lum * 5.0 + 0.35) / 5.0;
    let cel_scale = mix(1.0, select(q_lum / max(lum, 0.001), 1.0, lum < 0.015), cel_strength * (1.0 - is_emissive));
    lin = lin * clamp(cel_scale, 0.58, 1.38);

    // Anime split-tone grading: cool indigo shadows, punchy warm-crimson highlights.
    let shadow_tint = vec3<f32>(0.88, 0.86, 1.12);
    let high_tint   = vec3<f32>(1.10, 0.99, 0.94);
    lin = lin * mix(shadow_tint, high_tint, smoothstep(0.05, 0.65, lum));

    // Boost saturation slightly for vibrant anime palette.
    let g_lum = luma(lin);
    lin = max(mix(vec3<f32>(g_lum), lin, 1.24), vec3<f32>(0.0));

    // Soft local bloom glow around glowing energy blades, slash arcs, eclipse rim & lanterns.
    lin = lin + local_bloom(uv, texel) * bloom_strength;

    // Crisp comic ink outlines derived directly from VRAM G-buffer.
    let ink = edge_ink(p, dims);
    let ink_col = vec3<f32>(0.018, 0.014, 0.038);
    // Do not draw heavy dark ink over blazing energy cores.
    lin = mix(lin, ink_col, ink * ink_strength * (1.0 - is_emissive * 0.65));

    // Radial anime speed lines around frame edges during fast blitzes & clashes.
    if (speed_amt > 0.01) {
        let sl = radial_speed_lines(uv, u.time.y);
        lin = mix(lin, vec3<f32>(1.05, 0.98, 0.92), sl * speed_amt * 0.72);
    }

    // Vignette.
    let vc = length(uv - vec2<f32>(0.5));
    let vig = 1.0 - smoothstep(0.36, 0.88, vc) * clamp(vig_amt, 0.0, 1.0);
    lin = lin * vig;

    // Dramatic anime impact-frame flash (high-contrast stark B&W / tinted flash on clash beats!).
    if (impact_flash > 0.01) {
        let bw = step(0.32, g_lum);
        let flash_col = mix(
            vec3<f32>(0.45, 0.96, 1.15),
            mix(vec3<f32>(1.25, 0.36, 0.22), vec3<f32>(1.15, 1.12, 1.08), smoothstep(0.5, 1.0, impact_mode)),
            smoothstep(0.0, 0.55, impact_mode)
        );
        let stark = mix(vec3<f32>(0.02, 0.01, 0.04), flash_col, bw);
        lin = mix(lin, stark, impact_flash * 0.78);
    }

    return vec4<f32>(clamp(linear_to_srgb(lin), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
