// Packs an Rgba8Unorm frame (even height, width divisible by 4) directly into a tightly-packed
// little-endian NV12 u32 storage buffer (Y plane + interleaved CbCr), avoiding 256-byte row padding
// during GPU -> CPU readback. Uses BT.709 limited-range (TV swing).

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> out_words: array<u32>;

fn clamp_coord(p: vec2<i32>, dims: vec2<i32>) -> vec2<i32> {
    return clamp(p, vec2<i32>(0), dims - vec2<i32>(1));
}

fn to_u8(v: f32) -> u32 {
    return u32(round(clamp(v, 0.0, 255.0)));
}

fn pack4(a: u32, b: u32, c: u32, d: u32) -> u32 {
    return (a & 0xffu) | ((b & 0xffu) << 8u) | ((c & 0xffu) << 16u) | ((d & 0xffu) << 24u);
}

fn load_y(p: vec2<i32>, dims: vec2<i32>) -> u32 {
    let rgb = textureLoad(src_tex, clamp_coord(p, dims), 0).rgb;
    return to_u8(16.0 + 219.0 * dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722)));
}

fn load_cbcr(cx: i32, cy: i32, dims: vec2<i32>) -> vec2<u32> {
    let c00 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx, cy), dims), 0).rgb;
    let c10 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx + 1, cy), dims), 0).rgb;
    let c01 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx, cy + 1), dims), 0).rgb;
    let c11 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx + 1, cy + 1), dims), 0).rgb;
    let avg = (c00 + c10 + c01 + c11) * 0.25;
    let cb = to_u8(128.0 + 224.0 * dot(avg, vec3<f32>(-0.1145721, -0.3854279, 0.5)));
    let cr = to_u8(128.0 + 224.0 * dot(avg, vec3<f32>(0.5, -0.4541529, -0.0458471)));
    return vec2<u32>(cb, cr);
}

@compute @workgroup_size(16, 16, 1)
fn cs_nv12_pack(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = vec2<i32>(textureDimensions(src_tex, 0));
    let w_div4 = u32(dims.x) / 4u;
    let nv12_h = u32(dims.y) + u32(dims.y) / 2u;
    if (gid.x >= w_div4 || gid.y >= nv12_h) {
        return;
    }

    let word_idx = gid.y * w_div4 + gid.x;
    if (gid.y < u32(dims.y)) {
        let px = i32(gid.x * 4u);
        let py = i32(gid.y);
        let y0 = load_y(vec2<i32>(px, py), dims);
        let y1 = load_y(vec2<i32>(px + 1, py), dims);
        let y2 = load_y(vec2<i32>(px + 2, py), dims);
        let y3 = load_y(vec2<i32>(px + 3, py), dims);
        out_words[word_idx] = pack4(y0, y1, y2, y3);
    } else {
        let cx = i32(gid.x * 4u);
        let cy = i32((gid.y - u32(dims.y)) * 2u);
        let uv0 = load_cbcr(cx, cy, dims);
        let uv1 = load_cbcr(cx + 2, cy, dims);
        out_words[word_idx] = pack4(uv0.x, uv0.y, uv1.x, uv1.y);
    }
}
