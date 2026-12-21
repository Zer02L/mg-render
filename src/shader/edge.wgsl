// Screen-space silhouette and crease lineart pass driven by depth, normal, and matte IDs.
// Uses textureLoad without filtering so GPU and CPU rasterizers match tightly.

@group(0) @binding(0) var tex_depth: texture_2d<f32>;
@group(0) @binding(1) var tex_normal: texture_2d<f32>;
@group(0) @binding(2) var tex_matte: texture_2d<f32>;

@vertex
fn vs_edge(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = select(-1.0, 3.0, i == 2u);
    let y = select(-1.0, 3.0, i == 1u);
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn clamp_coord(p: vec2<i32>, dims: vec2<i32>) -> vec2<i32> {
    return clamp(p, vec2<i32>(0), dims - vec2<i32>(1));
}

@fragment
fn fs_edge(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(tex_depth, 0));
    let p = vec2<i32>(floor(pos.xy));

    // 4-neighbor matte RGB discontinuity (object/group silhouette edges).
    let mc = textureLoad(tex_matte, clamp_coord(p, dims), 0).rgb;
    var e_matte = 0.0;
    let m_l = abs(mc - textureLoad(tex_matte, clamp_coord(p + vec2<i32>(-1, 0), dims), 0).rgb);
    let m_r = abs(mc - textureLoad(tex_matte, clamp_coord(p + vec2<i32>( 1, 0), dims), 0).rgb);
    let m_u = abs(mc - textureLoad(tex_matte, clamp_coord(p + vec2<i32>( 0, -1), dims), 0).rgb);
    let m_d = abs(mc - textureLoad(tex_matte, clamp_coord(p + vec2<i32>( 0,  1), dims), 0).rgb);
    let m_max = max(
        max(max(m_l.x, max(m_l.y, m_l.z)), max(m_r.x, max(m_r.y, m_r.z))),
        max(max(m_u.x, max(m_u.y, m_u.z)), max(m_d.x, max(m_d.y, m_d.z))),
    );
    if (m_max > 0.02) {
        e_matte = 1.0;
    }

    // 3x3 Sobel on depth R channel.
    let d00 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>(-1, -1), dims), 0).r;
    let d10 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>( 0, -1), dims), 0).r;
    let d20 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>( 1, -1), dims), 0).r;
    let d01 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>(-1,  0), dims), 0).r;
    let d21 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>( 1,  0), dims), 0).r;
    let d02 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>(-1,  1), dims), 0).r;
    let d12 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>( 0,  1), dims), 0).r;
    let d22 = textureLoad(tex_depth, clamp_coord(p + vec2<i32>( 1,  1), dims), 0).r;
    let dg_x = -d00 + d20 - 2.0 * d01 + 2.0 * d21 - d02 + d22;
    let dg_y = -d00 - 2.0 * d10 - d20 + d02 + 2.0 * d12 + d22;
    let e_depth = smoothstep(0.03, 0.12, sqrt(dg_x * dg_x + dg_y * dg_y));

    // 3x3 Sobel on normal RGB vector.
    let n00 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>(-1, -1), dims), 0).rgb;
    let n10 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>( 0, -1), dims), 0).rgb;
    let n20 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>( 1, -1), dims), 0).rgb;
    let n01 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>(-1,  0), dims), 0).rgb;
    let n21 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>( 1,  0), dims), 0).rgb;
    let n02 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>(-1,  1), dims), 0).rgb;
    let n12 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>( 0,  1), dims), 0).rgb;
    let n22 = textureLoad(tex_normal, clamp_coord(p + vec2<i32>( 1,  1), dims), 0).rgb;
    let ng_x = -n00 + n20 - 2.0 * n01 + 2.0 * n21 - n02 + n22;
    let ng_y = -n00 - 2.0 * n10 - n20 + n02 + 2.0 * n12 + n22;
    let e_norm = smoothstep(0.28, 0.70, sqrt(dot(ng_x, ng_x) + dot(ng_y, ng_y)));

    let edge = clamp(max(e_matte, max(e_depth, e_norm)), 0.0, 1.0);
    return vec4<f32>(edge, edge, edge, 1.0);
}
