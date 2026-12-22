// Packs an even-dimension Rgba8Unorm frame into a single R8Unorm NV12 buffer (Y plane + interleaved CbCr).
// Uses BT.709 limited-range (TV swing: Y 16..235, Cb/Cr 16..240) to match H.264 bt709 tags directly.

@group(0) @binding(0) var src_tex: texture_2d<f32>;

@vertex
fn vs_nv12(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = select(-1.0, 3.0, i == 2u);
    let y = select(-1.0, 3.0, i == 1u);
    return vec4<f32>(x, y, 0.0, 1.0);
}

fn clamp_coord(p: vec2<i32>, dims: vec2<i32>) -> vec2<i32> {
    return clamp(p, vec2<i32>(0), dims - vec2<i32>(1));
}

@fragment
fn fs_nv12(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(src_tex, 0));
    let px = i32(floor(pos.x));
    let py = i32(floor(pos.y));

    if (py < dims.y) {
        let rgb = textureLoad(src_tex, clamp_coord(vec2<i32>(px, py), dims), 0).rgb;
        let y_val = (16.0 + 219.0 * dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722))) / 255.0;
        return vec4<f32>(clamp(y_val, 0.0, 1.0), 0.0, 0.0, 1.0);
    }

    let cx = (px / 2) * 2;
    let cy = (py - dims.y) * 2;
    let c00 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx, cy), dims), 0).rgb;
    let c10 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx + 1, cy), dims), 0).rgb;
    let c01 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx, cy + 1), dims), 0).rgb;
    let c11 = textureLoad(src_tex, clamp_coord(vec2<i32>(cx + 1, cy + 1), dims), 0).rgb;
    let avg = (c00 + c10 + c01 + c11) * 0.25;

    let cb = (128.0 + 224.0 * dot(avg, vec3<f32>(-0.1145721, -0.3854279, 0.5))) / 255.0;
    let cr = (128.0 + 224.0 * dot(avg, vec3<f32>(0.5, -0.4541529, -0.0458471))) / 255.0;
    let uv_val = select(cr, cb, (px & 1) == 0);
    return vec4<f32>(clamp(uv_val, 0.0, 1.0), 0.0, 0.0, 1.0);
}
