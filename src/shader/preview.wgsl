// Unified headless motion-guide shader (6 passes: guide, wire, depth, matte, clean, normal).
// Uses vertex pulling from a flat storage buffer of 48-byte triangles + reversed-Z depth.

struct CameraUniforms {
    origin: vec4<f32>,     // cam.xyz, focus_dist
    forward: vec4<f32>,    // forward.xyz, near
    horizontal: vec4<f32>, // right.xyz, focal_px
    vertical: vec4<f32>,   // up.xyz, far_fog
    light: vec4<f32>,      // sun_dir.xyz, shadow_enabled
    horizon: vec4<f32>,    // low_rgb (0..255), width
    zenith: vec4<f32>,     // high_rgb (0..255), height
    settings: vec4<u32>,     // pass_id, is_shadow, tri_count, flags (bit0=guides, bit1=clean_filter)
    extra: vec4<f32>,        // ground_y, grid_spacing (0=off), depth_near (0=auto), depth_far (0=auto)
    ground_color: vec4<f32>, // ground_rgb (0..255), is_ink (1.0 or 0.0)
};

struct Triangle {
    a: vec3<f32>,
    color: u32,
    b: vec3<f32>,
    group: u32,
    c: vec3<f32>,
    _pad: u32,
};

struct MeshTriangle {
    a: vec3<f32>,
    color: u32,
    b: vec3<f32>,
    na: u32,
    c: vec3<f32>,
    nb: u32,
    nc: u32,
    flags: u32,
    _pad0: u32,
    _pad1: u32,
};

struct InstanceData {
    model: mat4x4<f32>,
    tint: u32,
    group: u32,
    tri_offset: u32,
    flags: u32,
};

struct ShadowUniforms {
    light_vp: mat4x4<f32>,
    params: vec4<f32>, // inv_shadow_res, normal_bias, shadow_strength, map_enabled
};

@group(0) @binding(0) var<uniform> u: CameraUniforms;
@group(0) @binding(1) var<storage, read> triangles: array<Triangle>;

@group(1) @binding(0) var<storage, read> mesh_triangles: array<MeshTriangle>;
@group(1) @binding(1) var<storage, read> instances: array<InstanceData>;

@group(2) @binding(0) var<uniform> shadow_u: ShadowUniforms;
@group(2) @binding(1) var shadow_tex: texture_depth_2d;
@group(2) @binding(2) var shadow_sampler: sampler_comparison;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) rgb: vec3<f32>,
    @location(1) @interpolate(flat) group: u32,
    @location(2) weights: vec3<f32>,
    @location(3) normal: vec3<f32>,
    @location(4) @interpolate(flat) flags: u32, // bit0=is_ink, bit1=is_shadow
    @location(5) world_pos: vec3<f32>,
    @location(6) @interpolate(flat) geom_normal: vec3<f32>,
};

fn decode_oct_normal(packed: u32) -> vec3<f32> {
    let e = unpack2x16snorm(packed);
    let z = 1.0 - abs(e.x) - abs(e.y);
    var xy = e;
    if (z < 0.0) {
        xy = vec2<f32>(
            (1.0 - abs(e.y)) * select(-1.0, 1.0, e.x >= 0.0),
            (1.0 - abs(e.x)) * select(-1.0, 1.0, e.y >= 0.0),
        );
    }
    let v = vec3<f32>(xy, z);
    let len = length(v);
    if (len > 1e-8) {
        return v / len;
    }
    return vec3<f32>(0.0, 1.0, 0.0);
}

fn normal_mat3(m: mat4x4<f32>) -> mat3x3<f32> {
    let c0 = m[0].xyz;
    let c1 = m[1].xyz;
    let c2 = m[2].xyz;
    let r0 = cross(c1, c2);
    let r1 = cross(c2, c0);
    let r2 = cross(c0, c1);
    let det = dot(c0, r0);
    let cof = mat3x3<f32>(r0, r1, r2);
    if (det < 0.0) {
        return mat3x3<f32>(-cof[0], -cof[1], -cof[2]);
    }
    return cof;
}

fn is_hidden_in_clean(group: u32) -> bool {
    return ((u.settings.w & 2u) != 0u) && (group >= 2u) && (group <= 10u);
}

fn should_reject_shadow_tri(group: u32, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> bool {
    let gy = u.extra.x;
    let min_y = min(a.y, min(b.y, c.y));
    let max_y = max(a.y, max(b.y, c.y));
    let sa = cast_shadow(a);
    let sb = cast_shadow(b);
    let sc = cast_shadow(c);
    var reject = (group <= 1u) || (group == 10u) || (group == 11u) || (group == 13u)
        || (max_y > gy + 12.0) || (max_y < gy + 0.015) || (min_y < gy - 1.0);
    reject = reject
        || (dot(sa - u.origin.xyz, u.forward.xyz) < u.forward.w)
        || (dot(sb - u.origin.xyz, u.forward.xyz) < u.forward.w)
        || (dot(sc - u.origin.xyz, u.forward.xyz) < u.forward.w);
    return reject;
}

fn is_shadow_caster_group(g: u32) -> bool {
    return (g != 0u) && (g != 10u) && (g != 11u) && (g != 13u);
}

fn vogel_disk_sample(i: i32, count: i32, rot: f32) -> vec2<f32> {
    let r = sqrt((f32(i) + 0.5) / f32(count));
    let theta = f32(i) * 2.3999632 + rot;
    return vec2<f32>(cos(theta), sin(theta)) * r;
}

fn interleaved_gradient_noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

fn sample_shadow_map(world_pos: vec3<f32>, geom_n: vec3<f32>, group: u32, flags: u32, frag_xy: vec2<f32>) -> f32 {
    if (shadow_u.params.w <= 0.5 || u.settings.x != 0u || (flags & 3u) != 0u || group > 9u) {
        return 1.0;
    }
    let p_biased = world_pos + geom_n * shadow_u.params.y;
    let lc = shadow_u.light_vp * vec4<f32>(p_biased, 1.0);
    let inv_w = select(1.0, 1.0 / lc.w, abs(lc.w) > 1e-8);
    let uv = vec2<f32>(lc.x * inv_w * 0.5 + 0.5, 0.5 - lc.y * inv_w * 0.5);
    let z_l = lc.z * inv_w;

    // 8-tap rotated Vogel disk PCF for smooth penumbra without banding.
    let inv_res = shadow_u.params.x;
    let radius = 1.65 * inv_res;
    let rot = interleaved_gradient_noise(frag_xy) * 6.2831853;
    var sum = 0.0;
    for (var i = 0; i < 8; i++) {
        let off = vogel_disk_sample(i, 8, rot) * radius;
        sum += textureSampleCompareLevel(shadow_tex, shadow_sampler, uv + off, z_l);
    }
    let pcf = sum * 0.125;

    let edge_d = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
    let border = smoothstep(0.0, 0.06, edge_d);
    let z_fade = 1.0 - smoothstep(0.95, 1.0, z_l);
    let in_front = select(0.0, 1.0, z_l >= 0.0 && z_l <= 1.0);
    let fade = border * z_fade * in_front;
    return mix(1.0, pcf, fade);
}

fn apply_lighting(col: vec3<f32>, n: vec3<f32>, sun_vis: f32) -> vec3<f32> {
    let direct = 0.47 * max(0.0, dot(n, u.light.xyz)) * sun_vis;
    let shade = 0.52 + 0.14 * n.y + direct;
    return col * shade + vec3<f32>(3.0, 5.0, 8.0);
}

fn apply_pbr_lighting(col: vec3<f32>, n: vec3<f32>, world_pos: vec3<f32>, sun_vis: f32, flags: u32) -> vec3<f32> {
    let albedo = pow(clamp(col / 255.0, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
    let v = normalize(u.origin.xyz - world_pos);
    let l = normalize(u.light.xyz);
    let h = normalize(v + l);
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 0.001);
    let ndh = max(dot(n, h), 0.0);
    let vdh = max(dot(v, h), 0.0);

    var rough = 0.36;
    var metallic = 0.08;
    var ao = 1.0;
    var emissive = 0.0;
    var clearcoat = 0.0;
    if ((flags & 4u) != 0u) {
        clearcoat = f32((flags >> 4u) & 0xFu) / 15.0;
        rough = 0.04 + (f32((flags >> 16u) & 0xFu) / 15.0) * 0.96;
        metallic = f32((flags >> 20u) & 0xFu) / 15.0;
        ao = f32((flags >> 24u) & 0xFu) / 15.0;
        emissive = f32((flags >> 28u) & 0xFu) / 15.0;
    }
    let a = rough * rough;
    let a2 = a * a;
    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
    let d_ggx = a2 / max(3.14159265 * denom * denom, 1e-5);
    let k = ((rough + 1.0) * (rough + 1.0)) * 0.125;
    let g_v = ndv / (ndv * (1.0 - k) + k);
    let g_l = ndl / (ndl * (1.0 - k) + k);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let fres = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vdh, 5.0);
    let spec = (d_ggx * g_v * g_l * fres) / max(4.0 * ndv * max(ndl, 0.001), 0.001);
    let kd = (vec3<f32>(1.0) - fres) * (1.0 - metallic);
    let sun_col = vec3<f32>(1.18, 1.12, 1.02) * sun_vis;
    let direct = (kd * albedo / 3.14159265 + spec) * sun_col * ndl;

    // Optional clearcoat lobe (dielectric IOR 1.5, crisp gloss roughness 0.08).
    var cc_spec = 0.0;
    if (clearcoat > 0.0) {
        let cc_a2 = 0.08 * 0.08 * 0.08 * 0.08;
        let cc_den = ndh * ndh * (cc_a2 - 1.0) + 1.0;
        let cc_d = cc_a2 / max(3.14159265 * cc_den * cc_den, 1e-5);
        let cc_f = 0.04 + 0.96 * pow(1.0 - vdh, 5.0);
        cc_spec = cc_d * cc_f * clearcoat * 0.25 * ndl * sun_vis;
    }

    // Analytical procedural sky IBL (horizon/zenith gradient + Fresnel grazing reflection).
    let sky_low = pow(clamp(u.horizon.rgb / 255.0, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
    let sky_high = pow(clamp(u.zenith.rgb / 255.0, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));
    let r_vec = reflect(-v, n);
    let env_t = clamp(r_vec.y * 0.8 + 0.35, 0.0, 1.0);
    let env_col = mix(sky_low * 0.85, sky_high * 1.15, env_t);
    let amb_t = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    let ambient = mix(sky_low * 0.38, sky_high * 0.58 + sky_low * 0.28, amb_t) * albedo * ao;
    let fres_env = f0 + (max(vec3<f32>(1.0 - rough), f0) - f0) * pow(1.0 - ndv, 5.0);
    let cc_env = clearcoat * (0.04 + 0.96 * pow(1.0 - ndv, 5.0)) * 0.35 * ao;
    let lin = direct + ambient + env_col * (fres_env * 0.42 * ao + vec3<f32>(cc_env)) + vec3<f32>(cc_spec) + albedo * emissive * 1.5;
    return clamp(pow(clamp(lin, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(1.0 / 2.2)) * 255.0, vec3<f32>(0.0), vec3<f32>(255.0));
}

fn shade_surface(base_rgb: vec3<f32>, vn: vec3<f32>, world_pos: vec3<f32>, flags: u32, sun_vis: f32) -> vec3<f32> {
    let is_ink = (flags & 1u) != 0u;
    let is_shadow = (flags & 2u) != 0u;
    if (is_shadow) {
        let lit = select(apply_lighting(base_rgb, vec3<f32>(0.0, 1.0, 0.0), 1.0), base_rgb, is_ink);
        return lit * 0.42;
    }
    if (is_ink) {
        return base_rgb;
    }
    if ((u.settings.w & 4u) != 0u) {
        return apply_pbr_lighting(base_rgb, vn, world_pos, sun_vis, flags);
    }
    return apply_lighting(base_rgb, vn, sun_vis);
}

fn unpack_color(k: u32) -> vec3<f32> {
    return vec3<f32>(
        f32((k >> 16u) & 255u),
        f32((k >> 8u) & 255u),
        f32(k & 255u),
    );
}

fn project(p: vec3<f32>) -> vec4<f32> {
    let delta = p - u.origin.xyz;
    let z = dot(delta, u.forward.xyz);
    let pxy = vec2<f32>(dot(delta, u.horizontal.xyz), dot(delta, u.vertical.xyz)) * u.horizontal.w
        + vec2<f32>(0.5, -0.5) * z;
    let size = vec2<f32>(u.horizon.w, u.zenith.w);
    return vec4<f32>(pxy * 2.0 / size, u.forward.w, z);
}

fn cast_shadow(p: vec3<f32>) -> vec3<f32> {
    let ly = max(u.light.y, 0.001);
    let h = max(p.y - u.extra.x, 0.0);
    return vec3<f32>(
        p.x - u.light.x * (h / ly),
        u.extra.x + 0.004,
        p.z - u.light.z * (h / ly),
    );
}

fn ground_grid_factor(wp_xz: vec2<f32>, fw: vec2<f32>, spacing: f32) -> f32 {
    let s1 = max(spacing, 0.01);
    let denom = max(fw, vec2<f32>(1e-5));
    let g1 = abs(fract(wp_xz / s1 - 0.5) - 0.5) * s1 / denom;
    let l1 = 1.0 - min(min(g1.x, g1.y), 1.0);
    let fade1 = 1.0 - smoothstep(0.15, 0.6, max(fw.x, fw.y) / s1);

    let s5 = s1 * 5.0;
    let g5 = abs(fract(wp_xz / s5 - 0.5) - 0.5) * s5 / denom;
    let l5 = 1.0 - min(min(g5.x, g5.y), 1.0);
    let fade5 = 1.0 - smoothstep(0.15, 0.6, max(fw.x, fw.y) / s5);

    return clamp(max(l1 * fade1 * 0.22, l5 * fade5 * 0.38), 0.0, 1.0);
}

fn matte_color(g: u32) -> vec3<f32> {
    if (g == 0u || g == 11u) { return vec3<f32>(0.0, 0.0, 0.0); }
    if (g == 1u) { return vec3<f32>(0.10, 0.15, 0.20); }
    if (g == 2u || g == 3u) { return vec3<f32>(0.86, 0.28, 0.17); }
    if (g >= 4u && g <= 7u) { return vec3<f32>(1.0, 0.795, 0.425); }
    if (g == 8u) { return vec3<f32>(0.16, 0.85, 0.83); }
    if (g == 9u) { return vec3<f32>(0.18, 0.47, 0.74); }
    if (g == 10u || g == 14u) { return vec3<f32>(0.51, 0.30, 0.64); }
    if (g == 12u) { return vec3<f32>(0.32, 0.58, 0.67); }
    return vec3<f32>(0.94, 0.46, 0.13);
}

fn apply_guides(col: vec3<f32>, pos_xy: vec2<f32>) -> vec3<f32> {
    if ((u.settings.w & 1u) == 0u) {
        return col;
    }
    let w = u.horizon.w;
    let h = u.zenith.w;
    let x = i32(floor(pos_xy.x));
    let y = i32(floor(pos_xy.y));

    let x1 = i32(round(w / 3.0));
    let x2 = i32(round(2.0 * w / 3.0));
    let y1 = i32(round(h / 3.0));
    let y2 = i32(round(2.0 * h / 3.0));
    let sx0 = i32(round(w * 0.05));
    let sx1 = i32(round(w * 0.95));
    let sy0 = i32(round(h * 0.05));
    let sy1 = i32(round(h * 0.95));
    let cx = i32(round(w * 0.5));
    let cy = i32(round(h * 0.5));

    var out = col;
    let on_safe = ((x == sx0 || x == sx1) && y >= sy0 && y <= sy1)
        || ((y == sy0 || y == sy1) && x >= sx0 && x <= sx1);
    if (on_safe) {
        out = mix(out, vec3<f32>(0.95, 0.96, 0.98), 0.35);
    }
    let on_third = (x == x1 || x == x2 || y == y1 || y == y2);
    if (on_third) {
        out = mix(out, vec3<f32>(0.95, 0.96, 0.98), 0.45);
    }
    let on_cross = (abs(x - cx) <= 12 && y == cy) || (abs(y - cy) <= 12 && x == cx);
    if (on_cross) {
        out = mix(out, vec3<f32>(1.0, 0.45, 0.16), 0.85);
    }
    return clamp(out, vec3<f32>(0.0), vec3<f32>(1.0));
}

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = select(-1.0, 3.0, i == 2u);
    let y = select(-1.0, 3.0, i == 1u);
    return vec4<f32>(x, y, 0.0, 1.0);
}

@fragment
fn fs_sky(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let pass_id = u.settings.x;
    if (pass_id == 1u) {
        return vec4<f32>(apply_guides(vec3<f32>(0.043, 0.064, 0.081), pos.xy), 1.0);
    }
    if (pass_id == 4u) {
        return vec4<f32>(apply_guides(vec3<f32>(0.5, 0.5, 1.0), pos.xy), 1.0);
    }
    if (pass_id >= 2u) {
        return vec4<f32>(apply_guides(vec3<f32>(0.0, 0.0, 0.0), pos.xy), 1.0);
    }
    let size = vec2<f32>(u.horizon.w, u.zenith.w);
    let pix = pos.xy - 0.5 - 0.5 * size;
    let a = u.forward.y + (u.horizontal.y * pix.x - u.vertical.y * pix.y) / u.horizontal.w;
    let sky_rgb = floor(mix(u.horizon.rgb, u.zenith.rgb, clamp(a * 1.8, 0.0, 1.0))) / 255.0;
    let sky_alpha = select(1.0, 0.0, (u.settings.w & 8u) != 0u);
    return vec4<f32>(apply_guides(sky_rgb, pos.xy), sky_alpha);
}

@vertex
fn vs_shadow_surface(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> @builtin(position) vec4<f32> {
    let tri = triangles[iid];
    if (is_hidden_in_clean(tri.group) || !is_shadow_caster_group(tri.group)) {
        return vec4<f32>(0.0, 0.0, -2.0, 1.0);
    }
    var p = tri.a;
    if (vid == 1u) {
        p = tri.b;
    } else if (vid == 2u) {
        p = tri.c;
    }
    return shadow_u.light_vp * vec4<f32>(p, 1.0);
}

@vertex
fn vs_shadow_instanced(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> @builtin(position) vec4<f32> {
    let inst = instances[iid];
    if (is_hidden_in_clean(inst.group)
        || !is_shadow_caster_group(inst.group)
        || ((inst.flags & 2u) == 0u)) {
        return vec4<f32>(0.0, 0.0, -2.0, 1.0);
    }
    let local_tri = vid / 3u;
    let corner = vid % 3u;
    let tri = mesh_triangles[inst.tri_offset + local_tri];
    var lp = tri.a;
    if (corner == 1u) {
        lp = tri.b;
    } else if (corner == 2u) {
        lp = tri.c;
    }
    let wp = (inst.model * vec4<f32>(lp, 1.0)).xyz;
    return shadow_u.light_vp * vec4<f32>(wp, 1.0);
}

@vertex
fn vs_surface(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VsOut {
    let tri = triangles[iid];
    var out: VsOut;

    var p = tri.a;
    var w = vec3<f32>(1.0, 0.0, 0.0);
    if (vid == 1u) {
        p = tri.b;
        w = vec3<f32>(0.0, 1.0, 0.0);
    } else if (vid == 2u) {
        p = tri.c;
        w = vec3<f32>(0.0, 0.0, 1.0);
    }
    out.weights = w;
    out.group = tri.group;
    out.normal = vec3<f32>(0.0, 1.0, 0.0);
    out.geom_normal = vec3<f32>(0.0, 1.0, 0.0);
    out.world_pos = p;
    out.flags = 0u;

    // GPU-side clean-plate filter so multi-pass `--passes ...,clean` shares one geometry upload.
    if (is_hidden_in_clean(tri.group)) {
        out.position = vec4<f32>(0.0, 0.0, 0.0, -1.0);
        out.rgb = vec3<f32>(0.0);
        return out;
    }

    if (u.settings.y != 0u) {
        out.group = 0u;
        out.rgb = u.ground_color.rgb;
        out.flags = 2u | select(0u, 1u, u.ground_color.w > 0.5);
        if (should_reject_shadow_tri(tri.group, tri.a, tri.b, tri.c)) {
            out.position = vec4<f32>(0.0, 0.0, 0.0, -1.0);
        } else {
            let sp = cast_shadow(p);
            out.world_pos = sp;
            out.position = project(sp);
        }
    } else {
        out.position = project(p);
        out.world_pos = p;
        var n = cross(tri.b - tri.a, tri.c - tri.a);
        n = n / max(length(n), 1e-10);
        if (dot(n, tri.a - u.origin.xyz) > 0.0) {
            n = -n;
        }
        out.normal = n;
        out.geom_normal = n;
        out.rgb = unpack_color(tri.color);
        out.flags = select(0u, 1u, tri.color >= 0x01000000u);
    }
    return out;
}

@vertex
fn vs_instanced(
    @builtin(vertex_index) vid: u32,
    @builtin(instance_index) iid: u32,
) -> VsOut {
    let inst = instances[iid];
    let local_tri = vid / 3u;
    let corner = vid % 3u;
    let tri = mesh_triangles[inst.tri_offset + local_tri];

    var out: VsOut;
    var w = vec3<f32>(1.0, 0.0, 0.0);
    if (corner == 1u) {
        w = vec3<f32>(0.0, 1.0, 0.0);
    } else if (corner == 2u) {
        w = vec3<f32>(0.0, 0.0, 1.0);
    }
    out.weights = w;
    out.group = inst.group;
    out.normal = vec3<f32>(0.0, 1.0, 0.0);
    out.geom_normal = vec3<f32>(0.0, 1.0, 0.0);
    out.world_pos = vec3<f32>(0.0);
    out.flags = 0u;

    // GPU-side clean-plate filter so multi-pass `--passes ...,clean` shares one upload.
    if (is_hidden_in_clean(inst.group)) {
        out.position = vec4<f32>(0.0, 0.0, 0.0, -1.0);
        out.rgb = vec3<f32>(0.0);
        return out;
    }

    let wa = (inst.model * vec4<f32>(tri.a, 1.0)).xyz;
    let wb = (inst.model * vec4<f32>(tri.b, 1.0)).xyz;
    let wc = (inst.model * vec4<f32>(tri.c, 1.0)).xyz;
    var p = wa;
    var n_packed = tri.na;
    if (corner == 1u) {
        p = wb;
        n_packed = tri.nb;
    } else if (corner == 2u) {
        p = wc;
        n_packed = tri.nc;
    }

    if (u.settings.y != 0u) {
        out.group = 0u;
        out.rgb = u.ground_color.rgb;
        out.flags = 2u | select(0u, 1u, u.ground_color.w > 0.5);
        if (((inst.flags & 2u) == 0u) || should_reject_shadow_tri(inst.group, wa, wb, wc)) {
            out.position = vec4<f32>(0.0, 0.0, 0.0, -1.0);
        } else {
            let sp = cast_shadow(p);
            out.world_pos = sp;
            out.position = project(sp);
        }
    } else {
        out.position = project(p);
        out.world_pos = p;
        var fn_vec = cross(wb - wa, wc - wa);
        fn_vec = fn_vec / max(length(fn_vec), 1e-10);
        if (dot(fn_vec, wa - u.origin.xyz) > 0.0) {
            fn_vec = -fn_vec;
        }
        out.geom_normal = fn_vec;
        var n = fn_vec;
        if ((tri.flags & 1u) != 0u) {
            let vn = normal_mat3(inst.model) * decode_oct_normal(n_packed);
            let vn_len = length(vn);
            if (vn_len > 1e-8) {
                n = vn / vn_len;
                if (dot(n, fn_vec) < 0.0) {
                    n = -n;
                }
            }
        }
        out.normal = n;

        let tint_ink = inst.tint >= 0x01000000u;
        let override_col = (inst.flags & 1u) != 0u;
        let tint_rgb = unpack_color(inst.tint);
        var col = tint_rgb;
        if (!override_col && !tint_ink) {
            col = unpack_color(tri.color) * (tint_rgb / 255.0);
        }
        let is_ink = tint_ink || (!override_col && tri.color >= 0x01000000u);
        out.rgb = col;
        let pbr_bits = select(0u, inst.flags & 0xFFFF0004u, (inst.flags & 4u) != 0u);
        out.flags = select(0u, 1u, is_ink) | pbr_bits;
    }
    return out;
}

fn compute_depth_rgb(z: f32) -> vec3<f32> {
    var k: f32;
    if (u.extra.w > u.extra.z && u.extra.w > 0.0) {
        k = 1.0 - clamp((z - u.extra.z) / (u.extra.w - u.extra.z), 0.0, 1.0);
    } else {
        let ratio = abs(z / max(u.origin.w * 1.07, 0.001));
        k = 1.0 / (1.0 + pow(ratio, 2.4));
    }
    return vec3<f32>(k, k, k);
}

fn compute_normal_rgb(vn: vec3<f32>) -> vec3<f32> {
    let nv = vec3<f32>(
        dot(vn, u.horizontal.xyz),
        dot(vn, u.vertical.xyz),
        -dot(vn, u.forward.xyz),
    );
    return clamp(nv * 0.5 + vec3<f32>(0.5), vec3<f32>(0.0), vec3<f32>(1.0));
}

struct GBufferOut {
    @location(0) depth: vec4<f32>,
    @location(1) normal: vec4<f32>,
    @location(2) matte: vec4<f32>,
};

@fragment
fn fs_sky_gbuf() -> GBufferOut {
    var o: GBufferOut;
    o.depth = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    o.normal = vec4<f32>(0.5, 0.5, 1.0, 1.0);
    o.matte = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    return o;
}

@fragment
fn fs_surface_gbuf(v: VsOut) -> GBufferOut {
    let z = u.forward.w / max(v.position.z, 1e-12);
    let vn = v.normal / max(length(v.normal), 1e-10);
    var o: GBufferOut;
    o.depth = vec4<f32>(compute_depth_rgb(z), 1.0);
    o.normal = vec4<f32>(compute_normal_rgb(vn), 1.0);
    o.matte = vec4<f32>(matte_color(v.group), 1.0);
    return o;
}

@fragment
fn fs_surface_gbuf_f16(v: VsOut) -> GBufferOut {
    let z = u.forward.w / max(v.position.z, 1e-12);
    let vn = v.normal / max(length(v.normal), 1e-10);
    var o: GBufferOut;
    // .r = linear view-space depth in metres, .g = normalized depth [0..1], .b = geometry hit flag
    o.depth = vec4<f32>(z, compute_depth_rgb(z).r, 1.0, 1.0);
    o.normal = vec4<f32>(compute_normal_rgb(vn), 1.0);
    o.matte = vec4<f32>(matte_color(v.group), 1.0);
    return o;
}

@fragment
fn fs_surface(v: VsOut) -> @location(0) vec4<f32> {
    let z = u.forward.w / max(v.position.z, 1e-12);
    let pass_id = u.settings.x;
    let vn = v.normal / max(length(v.normal), 1e-10);
    let gn = v.geom_normal / max(length(v.geom_normal), 1e-10);
    let vis = sample_shadow_map(v.world_pos, gn, v.group, v.flags, v.position.xy);
    let sun_vis = mix(1.0 - shadow_u.params.z, 1.0, vis);
    let lit_rgb = shade_surface(v.rgb, vn, v.world_pos, v.flags, sun_vis);

    if (pass_id == 1u) {
        // Uniform control flow: fwidth only runs for the wireframe pass.
        let wire_fw = max(fwidth(v.weights), vec3<f32>(1e-6));
        let w = v.weights / wire_fw;
        let d = min(w.x, min(w.y, w.z));
        let actor = (v.group >= 2u) && (v.group <= 9u);
        let near_fade = 1.0 - smoothstep(1.5, 6.0, z / max(u.origin.w, 0.001));
        let edge_max = select(0.72, 1.15, actor);
        let a = (1.0 - smoothstep(0.10, edge_max, d)) * (0.06 + 0.94 * near_fade);
        let ink_col = mix(
            vec3<f32>(0.025, 0.049, 0.059),
            vec3<f32>(0.063, 0.109, 0.125),
            clamp(lit_rgb.r / 235.0, 0.0, 1.0),
        );
        let lines = select(
            vec3<f32>(0.28, 0.46, 0.53),
            mix(matte_color(v.group), vec3<f32>(0.93, 0.96, 1.0), 0.47),
            actor,
        );
        let alpha = select(0.58, 0.87, actor) * a;
        return vec4<f32>(apply_guides(mix(ink_col, lines, alpha), v.position.xy), 1.0);
    }

    if (pass_id == 2u) {
        return vec4<f32>(apply_guides(compute_depth_rgb(z), v.position.xy), 1.0);
    }

    if (pass_id == 3u) {
        return vec4<f32>(apply_guides(matte_color(v.group), v.position.xy), 1.0);
    }

    if (pass_id == 4u) {
        return vec4<f32>(apply_guides(compute_normal_rgb(vn), v.position.xy), 1.0);
    }

    var surf_rgb = lit_rgb;
    if (u.extra.y > 0.0) {
        // Compute derivatives in uniform control flow before branching on non-uniform `v.group`.
        let size = vec2<f32>(u.horizon.w, u.zenith.w);
        let pix = v.position.xy - 0.5 - 0.5 * size;
        let wp = u.origin.xyz
            + u.forward.xyz * z
            + u.horizontal.xyz * (pix.x * z / u.horizontal.w)
            - u.vertical.xyz * (pix.y * z / u.horizontal.w);
        let grid_fw = max(fwidth(wp.xz), vec2<f32>(1e-5));
        if (v.group == 0u) {
            let g = ground_grid_factor(wp.xz, grid_fw, u.extra.y);
            surf_rgb = mix(surf_rgb, surf_rgb * 0.62, g);
        }
    }
    var haze = z / (z + u.vertical.w);
    haze = haze * haze * (2.0 - haze);
    if (v.group == 0u) {
        haze = clamp(1.7 * haze, 0.0, 1.0);
    }
    let final_rgb = clamp(floor(mix(surf_rgb, u.horizon.rgb, haze)) / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(apply_guides(final_rgb, v.position.xy), 1.0);
}
