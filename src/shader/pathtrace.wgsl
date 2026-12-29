// Cross-platform compute BVH path tracer for `mg-render render --still <N> --pathtrace`.
// Runs purely on wgpu compute (Vulkan / Metal / DX12) with iterative BVH traversal,
// soft sun shadows (NEE), cosine-weighted diffuse + GGX specular bounces, and emissive lighting.

struct PtUniforms {
    origin: vec4<f32>,       // cam.xyz, focus_dist
    forward: vec4<f32>,      // forward.xyz, near
    horizontal: vec4<f32>,   // right.xyz, focal_px
    vertical: vec4<f32>,     // up.xyz, far_fog
    light: vec4<f32>,        // sun_dir.xyz, shadow_enabled
    horizon: vec4<f32>,      // low_rgb (0..255), width
    zenith: vec4<f32>,       // high_rgb (0..255), height
    settings: vec4<u32>,     // pass_id, is_shadow, tri_count, flags
    extra: vec4<f32>,        // ground_y, grid_spacing, depth_near, depth_far
    ground_color: vec4<f32>, // ground_rgb (0..255), is_ink
    pt_params: vec4<u32>,    // sample_start, batch_spp, total_spp, max_bounces
    pt_meta: vec4<u32>,      // tri_count, node_count, seed, finalize
    pt_post: vec4<u32>,      // denoise_step, use_agx, final_atrous, denoise_enabled
};

struct PtTri {
    v0_rough: vec4<f32>,   // v0.xyz, roughness
    e1_metal: vec4<f32>,   // e1.xyz, metallic
    e2_emiss: vec4<f32>,   // e2.xyz, emissive
    n0_ao: vec4<f32>,      // n0.xyz, ao
    n1_ink: vec4<f32>,     // n1.xyz, is_ink
    n2_smooth: vec4<f32>,  // n2.xyz, smooth_flag
    albedo: vec4<f32>,     // linear_rgb, unused
};

struct PtBvhNode {
    bmin: vec3<f32>,
    left_or_first: u32,
    bmax: vec3<f32>,
    count: u32,
};

@group(0) @binding(0) var<uniform> u: PtUniforms;
@group(0) @binding(1) var<storage, read> tris: array<PtTri>;
@group(0) @binding(2) var<storage, read> nodes: array<PtBvhNode>;
@group(0) @binding(3) var<storage, read_write> accum: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> out_rgba: array<u32>;
@group(0) @binding(5) var<storage, read_write> gbuf: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read> hdr_in: array<vec4<f32>>;
@group(0) @binding(7) var<storage, read_write> hdr_out: array<vec4<f32>>;

const PI: f32 = 3.14159265359;
const INF: f32 = 1e30;
const EPS: f32 = 1e-4;

fn pcg_hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn rng_next(state: ptr<function, u32>) -> f32 {
    *state = pcg_hash(*state);
    return f32(*state) * (1.0 / 4294967296.0);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((max(c, vec3<f32>(0.0)) + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let clamped = max(c, vec3<f32>(0.0));
    let lo = clamped * 12.92;
    let hi = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, clamped <= vec3<f32>(0.0031308));
}

fn aces_tonemap(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn agx_default_contrast_approx(x: vec3<f32>) -> vec3<f32> {
    let x2 = x * x;
    let x4 = x2 * x2;
    return 15.5 * x4 * x2
         - 40.14 * x4 * x
         + 31.96 * x4
         - 6.868 * x2 * x
         + 0.4298 * x2
         + 0.1191 * x
         - 0.00232;
}

fn agx_tonemap(color: vec3<f32>) -> vec3<f32> {
    let agx_mat = mat3x3<f32>(
        vec3<f32>(0.842479062253094, 0.0423282422610123, 0.0423756549057051),
        vec3<f32>(0.0784335999999992, 0.878468636469772, 0.0784336),
        vec3<f32>(0.0792237451477643, 0.0791661274605434, 0.879142973793104),
    );
    let agx_mat_inv = mat3x3<f32>(
        vec3<f32>(1.19687900512017, -0.0528968517574562, -0.0529716355144438),
        vec3<f32>(-0.0980208811401368, 1.15190312990417, -0.0980434501171241),
        vec3<f32>(-0.0990297440797205, -0.0989611768448433, 1.15107367264116),
    );
    let min_ev = -12.47393;
    let max_ev = 4.026069;
    var val = agx_mat * max(color, vec3<f32>(1e-10));
    val = clamp(log2(val), vec3<f32>(min_ev), vec3<f32>(max_ev));
    val = (val - min_ev) / (max_ev - min_ev);
    val = clamp(agx_default_contrast_approx(val), vec3<f32>(0.0), vec3<f32>(1.0));
    // Gentle punchy contrast curve matching studio look without crushing shadows.
    val = pow(max(val, vec3<f32>(0.0)), vec3<f32>(1.12));
    let out_lin = agx_mat_inv * pow(max(val, vec3<f32>(0.0)), vec3<f32>(2.2));
    return clamp(out_lin, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn pack_output_rgba(lin: vec3<f32>, use_agx: bool) -> u32 {
    let mapped = select(aces_tonemap(lin), agx_tonemap(lin), use_agx);
    let srgb = clamp(linear_to_srgb(mapped), vec3<f32>(0.0), vec3<f32>(1.0));
    let r = u32(round(srgb.r * 255.0));
    let g = u32(round(srgb.g * 255.0));
    let b = u32(round(srgb.b * 255.0));
    return r | (g << 8u) | (b << 16u) | (255u << 24u);
}

fn orthonormal_basis(n: vec3<f32>) -> mat3x3<f32> {
    let s = select(-1.0, 1.0, n.z >= 0.0);
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    let t = vec3<f32>(1.0 + s * n.x * n.x * a, s * b, -s * n.x);
    let bt = vec3<f32>(b, s + n.y * n.y * a, -n.y);
    return mat3x3<f32>(t, bt, n);
}

fn sample_cosine_hemisphere(n: vec3<f32>, u1: f32, u2: f32) -> vec3<f32> {
    let r = sqrt(u1);
    let phi = 2.0 * PI * u2;
    let local = vec3<f32>(r * cos(phi), r * sin(phi), sqrt(max(1.0 - u1, 0.0)));
    return normalize(orthonormal_basis(n) * local);
}

fn sample_ggx_half(n: vec3<f32>, roughness: f32, u1: f32, u2: f32) -> vec3<f32> {
    let a = max(roughness * roughness, 0.002);
    let a2 = a * a;
    let phi = 2.0 * PI * u2;
    let cos_t = sqrt((1.0 - u1) / max(1.0 + (a2 - 1.0) * u1, 1e-5));
    let sin_t = sqrt(max(1.0 - cos_t * cos_t, 0.0));
    let local = vec3<f32>(sin_t * cos(phi), sin_t * sin(phi), cos_t);
    return normalize(orthonormal_basis(n) * local);
}

fn fresnel_schlick(cos_t: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_t, 0.0, 1.0), 5.0);
}

fn sky_radiance(dir: vec3<f32>, include_sun_disk: bool) -> vec3<f32> {
    let t = clamp(dir.y * 1.8, 0.0, 1.0);
    let low_lin = srgb_to_linear(u.horizon.rgb / 255.0);
    let high_lin = srgb_to_linear(u.zenith.rgb / 255.0);
    var col = mix(low_lin, high_lin, t);
    if (include_sun_disk) {
        let sun_dir = normalize(u.light.xyz);
        let d = dot(dir, sun_dir);
        if (d > 0.9965) {
            col += vec3<f32>(14.0, 12.8, 10.6);
        } else {
            col += vec3<f32>(1.1, 0.96, 0.78) * pow(max(d, 0.0), 64.0) * 0.45;
        }
    }
    return col;
}

struct HitInfo {
    t: f32,
    pos: vec3<f32>,
    normal: vec3<f32>,
    albedo: vec3<f32>,
    roughness: f32,
    metallic: f32,
    emissive: f32,
    ao: f32,
    is_ink: f32,
};

fn intersect_aabb(ro: vec3<f32>, inv_d: vec3<f32>, bmin: vec3<f32>, bmax: vec3<f32>, t_max: f32) -> f32 {
    let t0 = (bmin - ro) * inv_d;
    let t1 = (bmax - ro) * inv_d;
    let tmin_v = min(t0, t1);
    let tmax_v = max(t0, t1);
    let tmin = max(max(tmin_v.x, tmin_v.y), max(tmin_v.z, EPS));
    let tmax = min(min(tmax_v.x, tmax_v.y), min(tmax_v.z, t_max));
    return select(INF, tmin, tmax >= tmin);
}

fn intersect_tri(
    ro: vec3<f32>,
    rd: vec3<f32>,
    tri: PtTri,
    t_max: f32,
) -> vec3<f32> {
    // Returns (t, b1, b2); t == INF on miss.
    let e1 = tri.e1_metal.xyz;
    let e2 = tri.e2_emiss.xyz;
    let h = cross(rd, e2);
    let a = dot(e1, h);
    if (abs(a) < 1e-7) {
        return vec3<f32>(INF, 0.0, 0.0);
    }
    let f = 1.0 / a;
    let s = ro - tri.v0_rough.xyz;
    let b1 = f * dot(s, h);
    if (b1 < 0.0 || b1 > 1.0) {
        return vec3<f32>(INF, 0.0, 0.0);
    }
    let q = cross(s, e1);
    let b2 = f * dot(rd, q);
    if (b2 < 0.0 || b1 + b2 > 1.0) {
        return vec3<f32>(INF, 0.0, 0.0);
    }
    let t = f * dot(e2, q);
    if (t > EPS && t < t_max) {
        return vec3<f32>(t, b1, b2);
    }
    return vec3<f32>(INF, 0.0, 0.0);
}

fn trace_scene(ro: vec3<f32>, rd: vec3<f32>, t_limit: f32, any_hit: bool) -> HitInfo {
    var best: HitInfo;
    best.t = t_limit;
    best.pos = vec3<f32>(0.0);
    best.normal = vec3<f32>(0.0, 1.0, 0.0);
    best.albedo = vec3<f32>(0.0);
    best.roughness = 0.5;
    best.metallic = 0.0;
    best.emissive = 0.0;
    best.ao = 1.0;
    best.is_ink = 0.0;

    // Ground plane intersection matching preview.wgsl extra.x.
    let ground_y = u.extra.x;
    if (abs(rd.y) > 1e-6) {
        let tg = (ground_y - ro.y) / rd.y;
        if (tg > EPS && tg < best.t) {
            best.t = tg;
            best.pos = ro + rd * tg;
            best.normal = select(vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), rd.y < 0.0);
            var g_rgb = srgb_to_linear(u.ground_color.rgb / 255.0);
            let spacing = u.extra.y;
            if (spacing > 0.0) {
                let s1 = max(spacing, 0.01);
                let dist_xz = best.pos.xz;
                let gx = abs(fract(dist_xz.x / s1 - 0.5) - 0.5) * s1;
                let gz = abs(fract(dist_xz.y / s1 - 0.5) - 0.5) * s1;
                let line = 1.0 - smoothstep(0.015, 0.055, min(gx, gz));
                let fade = 1.0 - smoothstep(20.0, 90.0, length(best.pos - u.origin.xyz));
                g_rgb = mix(g_rgb, g_rgb * 0.62, line * fade * 0.45);
            }
            best.albedo = g_rgb;
            best.roughness = 0.85;
            best.metallic = 0.0;
            best.emissive = 0.0;
            best.ao = 1.0;
            best.is_ink = select(0.0, 1.0, u.ground_color.w > 0.5);
            if (any_hit) {
                return best;
            }
        }
    }

    if (u.pt_meta.x == 0u || u.pt_meta.y == 0u) {
        return best;
    }

    let inv_d = vec3<f32>(
        select(1e30, 1.0 / rd.x, abs(rd.x) > 1e-8),
        select(1e30, 1.0 / rd.y, abs(rd.y) > 1e-8),
        select(1e30, 1.0 / rd.z, abs(rd.z) > 1e-8),
    );

    var stack: array<u32, 48>;
    var sp: i32 = 0;
    stack[0] = 0u;
    sp = 1;

    while (sp > 0) {
        sp -= 1;
        let idx = stack[sp];
        let node = nodes[idx];
        let t_box = intersect_aabb(ro, inv_d, node.bmin, node.bmax, best.t);
        if (t_box >= best.t) {
            continue;
        }
        if (node.count > 0u) {
            for (var i: u32 = 0u; i < node.count; i++) {
                let ti = node.left_or_first + i;
                let tri = tris[ti];
                let hit = intersect_tri(ro, rd, tri, best.t);
                if (hit.x < best.t) {
                    best.t = hit.x;
                    best.pos = ro + rd * hit.x;
                    let b1 = hit.y;
                    let b2 = hit.z;
                    let b0 = 1.0 - b1 - b2;
                    var n = cross(tri.e1_metal.xyz, tri.e2_emiss.xyz);
                    if (tri.n2_smooth.w > 0.5) {
                        n = tri.n0_ao.xyz * b0 + tri.n1_ink.xyz * b1 + tri.n2_smooth.xyz * b2;
                    }
                    n = n / max(length(n), 1e-8);
                    if (dot(n, rd) > 0.0) {
                        n = -n;
                    }
                    best.normal = n;
                    best.albedo = tri.albedo.xyz;
                    best.roughness = clamp(tri.v0_rough.w, 0.04, 1.0);
                    best.metallic = clamp(tri.e1_metal.w, 0.0, 1.0);
                    best.emissive = max(tri.e2_emiss.w, 0.0);
                    best.ao = clamp(tri.n0_ao.w, 0.0, 1.0);
                    best.is_ink = tri.n1_ink.w;
                    if (any_hit) {
                        return best;
                    }
                }
            }
        } else if (sp < 46) {
            stack[sp] = node.left_or_first;
            stack[sp + 1] = node.left_or_first + 1u;
            sp += 2;
        }
    }
    return best;
}

@compute @workgroup_size(8, 8, 1)
fn cs_pathtrace(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = u32(u.horizon.w);
    let h = u32(u.zenith.w);
    if (gid.x >= w || gid.y >= h) {
        return;
    }
    let px_idx = gid.y * w + gid.x;
    let size = vec2<f32>(f32(w), f32(h));
    let sun_dir = normalize(u.light.xyz);
    let sun_radiance = vec3<f32>(3.2, 2.95, 2.55);
    let max_bounces = max(u.pt_params.w, 1u);

    var rad_sum = vec3<f32>(0.0);
    let sample_start = u.pt_params.x;
    let batch_spp = u.pt_params.y;

    for (var s: u32 = 0u; s < batch_spp; s++) {
        let sample_idx = sample_start + s;
        var rng = pcg_hash(px_idx ^ pcg_hash(sample_idx * 1973u + u.pt_meta.z * 9277u + 17u));
        let jx = rng_next(&rng) - 0.5;
        let jy = rng_next(&rng) - 0.5;
        let pix = vec2<f32>(f32(gid.x) + 0.5 + jx, f32(gid.y) + 0.5 + jy) - 0.5 - 0.5 * size;
        var ro = u.origin.xyz;
        var rd = normalize(u.forward.xyz + (u.horizontal.xyz * pix.x - u.vertical.xyz * pix.y) / u.horizontal.w);
        var throughput = vec3<f32>(1.0);
        var L = vec3<f32>(0.0);

        for (var b: u32 = 0u; b < max_bounces; b++) {
            let hit = trace_scene(ro, rd, INF, false);
            if (b == 0u && sample_idx == 0u) {
                let d_val = select(hit.t, -1.0, hit.t >= INF * 0.5);
                gbuf[px_idx] = vec4<f32>(hit.normal, d_val);
            }
            if (hit.t >= INF * 0.5) {
                L += throughput * sky_radiance(rd, b == 0u || b > 1u);
                break;
            }
            if (hit.is_ink > 0.5) {
                L += throughput * hit.albedo * (1.0 + hit.emissive * 2.5);
                break;
            }
            if (hit.emissive > 0.001) {
                L += throughput * hit.albedo * (hit.emissive * 4.0);
            }

            let n = hit.normal;
            let origin_off = hit.pos + n * 0.002;
            let v = -rd;
            let f0 = mix(vec3<f32>(0.04), hit.albedo, hit.metallic);
            let n_dot_v = max(dot(n, v), 0.0);
            let F = fresnel_schlick(n_dot_v, f0);
            let spec_prob = clamp(mix(0.08 + 0.4 * (1.0 - hit.roughness), 0.92, hit.metallic), 0.05, 0.95);

            // Next-event estimation: soft angular sun disk shadow ray.
            let n_dot_l = dot(n, sun_dir);
            if (n_dot_l > 0.0) {
                let sun_basis = orthonormal_basis(sun_dir);
                let sr = 0.032 * sqrt(rng_next(&rng));
                let sa = 2.0 * PI * rng_next(&rng);
                let l_dir = normalize(sun_basis * vec3<f32>(sr * cos(sa), sr * sin(sa), 1.0));
                let sh_hit = trace_scene(origin_off, l_dir, INF, true);
                if (sh_hit.t >= INF * 0.5) {
                    let diff_albedo = hit.albedo * (1.0 - hit.metallic);
                    let brdf_diff = diff_albedo * (1.0 / PI);
                    let half_v = normalize(l_dir + v);
                    let a2 = pow(max(hit.roughness, 0.04), 4.0);
                    let ndh = max(dot(n, half_v), 0.0);
                    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
                    let D = a2 / max(PI * denom * denom, 1e-5);
                    let spec = F * D * 0.25 / max(n_dot_v, 0.05);
                    L += throughput * (brdf_diff + spec * (1.0 - hit.roughness * 0.5)) * sun_radiance * n_dot_l * hit.ao;
                }
            }

            // Bounce direction: choose GGX specular or cosine diffuse lobe.
            let pick = rng_next(&rng);
            if (pick < spec_prob) {
                let h_vec = sample_ggx_half(n, hit.roughness, rng_next(&rng), rng_next(&rng));
                let refl = reflect(rd, h_vec);
                if (dot(refl, n) <= 0.0) {
                    break;
                }
                throughput *= (F / spec_prob) * hit.ao;
                rd = refl;
            } else {
                let d_vec = sample_cosine_hemisphere(n, rng_next(&rng), rng_next(&rng));
                let k_d = (vec3<f32>(1.0) - F) * (1.0 - hit.metallic);
                throughput *= (hit.albedo * k_d / (1.0 - spec_prob)) * hit.ao;
                rd = d_vec;
            }
            ro = origin_off;

            // Clamp extreme fireflies from sharp glossy bounces.
            throughput = min(throughput, vec3<f32>(8.0));

            // Russian roulette termination after 2 bounces.
            if (b >= 2u) {
                let p = clamp(max(throughput.r, max(throughput.g, throughput.b)), 0.1, 0.95);
                if (rng_next(&rng) > p) {
                    break;
                }
                throughput /= p;
            }
        }
        rad_sum += min(L, vec3<f32>(16.0));
    }

    let prev = accum[px_idx];
    let updated = select(prev + vec4<f32>(rad_sum, f32(batch_spp)), vec4<f32>(rad_sum, f32(batch_spp)), sample_start == 0u);
    accum[px_idx] = updated;

    if (u.pt_meta.w != 0u) {
        let inv = 1.0 / max(updated.w, 1.0);
        let lin = updated.rgb * inv;
        if (u.pt_post.w != 0u) {
            hdr_out[px_idx] = vec4<f32>(lin, 1.0);
        } else {
            out_rgba[px_idx] = pack_output_rgba(lin, u.pt_post.y != 0u);
        }
    }
}

@compute @workgroup_size(8, 8, 1)
fn cs_atrous(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.horizon.w);
    let h = i32(u.zenith.w);
    let x = i32(gid.x);
    let y = i32(gid.y);
    if (x >= w || y >= h) {
        return;
    }
    let idx = u32(y * w + x);
    let c_col = hdr_in[idx].rgb;
    let c_gb = gbuf[idx];
    let c_n = c_gb.xyz;
    let c_d = c_gb.w;
    let step = i32(max(u.pt_post.x, 1u));

    var filtered = c_col;
    // Leave sky misses untouched to keep horizon gradients crisp.
    if (c_d > 0.0) {
        let kw = array<f32, 5>(1.0 / 16.0, 4.0 / 16.0, 6.0 / 16.0, 4.0 / 16.0, 1.0 / 16.0);
        let sigma_d = max(0.065 * c_d, 0.025);
        // Relax color sigma slightly on early passes and tighten on wider passes.
        let sigma_c = select(0.18, 0.42, step <= 2) * select(1.0, 0.65, step >= 4);
        let c_lum = dot(c_col, vec3<f32>(0.2126, 0.7152, 0.0722));
        var sum_col = vec3<f32>(0.0);
        var sum_w = 0.0;
        for (var ky: i32 = -2; ky <= 2; ky++) {
            let qy = clamp(y + ky * step, 0, h - 1);
            let wy = kw[ky + 2];
            for (var kx: i32 = -2; kx <= 2; kx++) {
                let qx = clamp(x + kx * step, 0, w - 1);
                let wx = kw[kx + 2];
                let qi = u32(qy * w + qx);
                let q_gb = gbuf[qi];
                if (q_gb.w <= 0.0) {
                    continue;
                }
                let q_col = hdr_in[qi].rgb;
                let w_norm = pow(max(dot(c_n, q_gb.xyz), 0.0), 32.0);
                let w_depth = exp(-abs(c_d - q_gb.w) / sigma_d);
                let q_lum = dot(q_col, vec3<f32>(0.2126, 0.7152, 0.0722));
                let dl = q_lum - c_lum;
                let diff = q_col - c_col;
                let color_dist = 0.55 * dot(diff, diff) + 0.45 * (dl * dl);
                let w_col = exp(-color_dist / max(sigma_c, 1e-4));
                let wt = wx * wy * w_norm * w_depth * w_col;
                sum_col += q_col * wt;
                sum_w += wt;
            }
        }
        filtered = select(c_col, sum_col / sum_w, sum_w > 1e-6);
    }

    if (u.pt_post.z != 0u) {
        out_rgba[idx] = pack_output_rgba(filtered, u.pt_post.y != 0u);
    } else {
        hdr_out[idx] = vec4<f32>(filtered, 1.0);
    }
}
