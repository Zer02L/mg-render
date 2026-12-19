// Unified headless motion-guide shader (5 passes: guide, wire, depth, matte, clean).
// Uses vertex pulling from a flat storage buffer of 48-byte triangles + reversed-Z depth.

struct CameraUniforms {
    origin: vec4<f32>,     // cam.xyz, focus_dist
    forward: vec4<f32>,    // forward.xyz, near
    horizontal: vec4<f32>, // right.xyz, focal_px
    vertical: vec4<f32>,   // up.xyz, far_fog
    light: vec4<f32>,      // sun_dir.xyz, shadow_enabled
    horizon: vec4<f32>,    // low_rgb (0..255), width
    zenith: vec4<f32>,     // high_rgb (0..255), height
    settings: vec4<u32>,   // pass_id, is_shadow, tri_count, flags
};

struct Triangle {
    a: vec3<f32>,
    color: u32,
    b: vec3<f32>,
    group: u32,
    c: vec3<f32>,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> u: CameraUniforms;
@group(0) @binding(1) var<storage, read> triangles: array<Triangle>;

struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) rgb: vec3<f32>,
    @location(1) @interpolate(flat) group: u32,
    @location(2) weights: vec3<f32>,
};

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
    return p - u.light.xyz * (p.y / ly) + vec3<f32>(0.0, 0.004, 0.0);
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
    if (pass_id >= 2u) {
        return vec4<f32>(apply_guides(vec3<f32>(0.0, 0.0, 0.0), pos.xy), 1.0);
    }
    let size = vec2<f32>(u.horizon.w, u.zenith.w);
    let pix = pos.xy - 0.5 - 0.5 * size;
    let a = u.forward.y + (u.horizontal.y * pix.x - u.vertical.y * pix.y) / u.horizontal.w;
    let sky_rgb = floor(mix(u.horizon.rgb, u.zenith.rgb, clamp(a * 1.8, 0.0, 1.0))) / 255.0;
    return vec4<f32>(apply_guides(sky_rgb, pos.xy), 1.0);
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

    if (u.settings.y != 0u) {
        out.group = 0u;
        out.rgb = vec3<f32>(74.0, 73.0, 76.0);
        let sa = cast_shadow(tri.a);
        let sb = cast_shadow(tri.b);
        let sc = cast_shadow(tri.c);
        var reject = (tri.group <= 1u) || (tri.group == 10u) || (tri.group == 11u) || (tri.group == 13u)
            || (tri.a.y > 12.0) || (tri.a.y < 0.015);
        reject = reject
            || (dot(sa - u.origin.xyz, u.forward.xyz) < u.forward.w)
            || (dot(sb - u.origin.xyz, u.forward.xyz) < u.forward.w)
            || (dot(sc - u.origin.xyz, u.forward.xyz) < u.forward.w);
        if (reject) {
            out.position = vec4<f32>(0.0, 0.0, 0.0, -1.0);
        } else {
            out.position = project(cast_shadow(p));
        }
    } else {
        out.position = project(p);
        var col = unpack_color(tri.color);
        if (tri.color < 0x01000000u) {
            var n = cross(tri.b - tri.a, tri.c - tri.a);
            n = n / max(length(n), 1e-10);
            if (dot(n, tri.a - u.origin.xyz) > 0.0) {
                n = -n;
            }
            let shade = 0.52 + 0.14 * n.y + 0.47 * max(0.0, dot(n, u.light.xyz));
            col = col * shade + vec3<f32>(3.0, 5.0, 8.0);
        }
        out.rgb = col;
    }
    return out;
}

@fragment
fn fs_surface(v: VsOut) -> @location(0) vec4<f32> {
    let z = u.forward.w / max(v.position.z, 1e-12);
    var haze = z / (z + u.vertical.w);
    haze = haze * haze * (2.0 - haze);
    if (v.group == 0u) {
        haze = clamp(1.7 * haze, 0.0, 1.0);
    }

    let pass_id = u.settings.x;
    if (pass_id == 1u) {
        // Screen-space anti-aliased wireframe with hidden-line removal.
        let fw = max(fwidth(v.weights), vec3<f32>(1e-6));
        let w = v.weights / fw;
        let d = min(w.x, min(w.y, w.z));
        let actor = (v.group >= 2u) && (v.group <= 9u);
        let near_fade = 1.0 - smoothstep(1.5, 6.0, z / max(u.origin.w, 0.001));
        let edge_max = select(0.72, 1.15, actor);
        let a = (1.0 - smoothstep(0.10, edge_max, d)) * (0.06 + 0.94 * near_fade);
        let ink_col = mix(
            vec3<f32>(0.025, 0.049, 0.059),
            vec3<f32>(0.063, 0.109, 0.125),
            clamp(v.rgb.r / 235.0, 0.0, 1.0),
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
        let ratio = abs(z / max(u.origin.w * 1.07, 0.001));
        let k = 1.0 / (1.0 + pow(ratio, 2.4));
        return vec4<f32>(apply_guides(vec3<f32>(k, k, k), v.position.xy), 1.0);
    }

    if (pass_id == 3u) {
        return vec4<f32>(apply_guides(matte_color(v.group), v.position.xy), 1.0);
    }

    let final_rgb = clamp(floor(mix(v.rgb, u.horizon.rgb, haze)) / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(apply_guides(final_rgb, v.position.xy), 1.0);
}
