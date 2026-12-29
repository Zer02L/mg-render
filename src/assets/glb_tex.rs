//! Embedded PNG texture decoding, linear RGB averaging, base64 data-URI helpers, and color packing.

use anyhow::{Result, anyhow, bail};
use std::collections::HashMap;
use std::sync::Arc;

const MAX_TEXTURE_DIM: u32 = 4096;
const MAX_TEXTURE_DECODED_BYTES: usize = 16 * 1024 * 1024;

#[inline]
pub(super) fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.040_45 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

pub(super) fn average_png_linear_rgb(bytes: &[u8]) -> Option<[f32; 3]> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.width == 0
        || info.height == 0
        || info.width > MAX_TEXTURE_DIM
        || info.height > MAX_TEXTURE_DIM
    {
        return None;
    }
    let buf_size = reader.output_buffer_size()?;
    if buf_size > MAX_TEXTURE_DECODED_BYTES {
        return None;
    }
    let mut raw = vec![0u8; buf_size];
    let frame_info = reader.next_frame(&mut raw).ok()?;
    raw.truncate(frame_info.buffer_size());

    let mut sum_opaque = [0.0_f64; 3];
    let mut cnt_opaque = 0u64;
    let mut sum_all = [0.0_f64; 3];
    let mut cnt_all = 0u64;

    match frame_info.color_type {
        png::ColorType::Rgba => {
            for px in raw.as_chunks::<4>().0 {
                let r = srgb_u8_to_linear(px[0]) as f64;
                let g = srgb_u8_to_linear(px[1]) as f64;
                let b = srgb_u8_to_linear(px[2]) as f64;
                sum_all[0] += r;
                sum_all[1] += g;
                sum_all[2] += b;
                cnt_all += 1;
                if px[3] > 0 {
                    sum_opaque[0] += r;
                    sum_opaque[1] += g;
                    sum_opaque[2] += b;
                    cnt_opaque += 1;
                }
            }
        }
        png::ColorType::Rgb => {
            for px in raw.as_chunks::<3>().0 {
                let r = srgb_u8_to_linear(px[0]) as f64;
                let g = srgb_u8_to_linear(px[1]) as f64;
                let b = srgb_u8_to_linear(px[2]) as f64;
                sum_all[0] += r;
                sum_all[1] += g;
                sum_all[2] += b;
                cnt_all += 1;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.as_chunks::<2>().0 {
                let g = srgb_u8_to_linear(px[0]) as f64;
                sum_all[0] += g;
                sum_all[1] += g;
                sum_all[2] += g;
                cnt_all += 1;
                if px[1] > 0 {
                    sum_opaque[0] += g;
                    sum_opaque[1] += g;
                    sum_opaque[2] += g;
                    cnt_opaque += 1;
                }
            }
        }
        png::ColorType::Grayscale => {
            for &px in &raw {
                let g = srgb_u8_to_linear(px) as f64;
                sum_all[0] += g;
                sum_all[1] += g;
                sum_all[2] += g;
                cnt_all += 1;
            }
        }
        _ => return None,
    }

    let (sum, cnt) = if cnt_opaque > 0 {
        (sum_opaque, cnt_opaque)
    } else {
        (sum_all, cnt_all)
    };
    if cnt == 0 {
        return None;
    }
    let inv = 1.0 / (cnt as f64);
    Some([
        (sum[0] * inv) as f32,
        (sum[1] * inv) as f32,
        (sum[2] * inv) as f32,
    ])
}

pub(super) fn image_linear_avg<'s>(
    img: &gltf::Image<'_>,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    cache: &mut HashMap<usize, Option<[f32; 3]>>,
) -> Option<[f32; 3]> {
    let idx = img.index();
    if let Some(&cached) = cache.get(&idx) {
        return cached;
    }
    let computed = match img.source() {
        gltf::image::Source::View { view, mime_type } => {
            let is_png = mime_type.eq_ignore_ascii_case("image/png") || mime_type.is_empty();
            if !is_png {
                None
            } else if let Some(buf) = get_buffer(view.buffer().index()) {
                let start = view.offset();
                let end = start.checked_add(view.length())?;
                buf.get(start..end).and_then(average_png_linear_rgb)
            } else {
                None
            }
        }
        gltf::image::Source::Uri { uri, mime_type } => {
            if uri.starts_with("data:")
                && mime_type.is_none_or(|m| m.eq_ignore_ascii_case("image/png"))
                && uri.starts_with("data:image/png;")
            {
                decode_data_uri(uri)
                    .ok()
                    .and_then(|bytes| average_png_linear_rgb(&bytes))
            } else {
                None
            }
        }
    };
    cache.insert(idx, computed);
    computed
}

#[inline]
pub(super) fn linear_to_srgb_u8(x: f32) -> u32 {
    let c = x.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u32
}

#[inline]
pub(super) fn pack_linear_rgb(rgb: [f32; 3]) -> u32 {
    (linear_to_srgb_u8(rgb[0]) << 16) | (linear_to_srgb_u8(rgb[1]) << 8) | linear_to_srgb_u8(rgb[2])
}

pub(super) fn decode_data_uri(uri: &str) -> Result<Vec<u8>> {
    let rest = uri
        .strip_prefix("data:")
        .ok_or_else(|| anyhow!("expected data URI"))?;
    let (meta, payload) = rest
        .split_once(',')
        .ok_or_else(|| anyhow!("malformed data URI in glTF buffer"))?;
    if !meta.ends_with(";base64") {
        bail!("unsupported non-base64 data URI in glTF buffer");
    }
    decode_base64(payload)
}

pub(super) fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = [0u8; 4];
    let mut len = 0usize;
    let mut pad = 0usize;

    for &b in input.as_bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                0
            }
            other => bail!("invalid base64 byte {other:#x} in glTF data URI"),
        };
        buf[len] = val;
        len += 1;
        if len == 4 {
            out.push((buf[0] << 2) | (buf[1] >> 4));
            if pad < 2 {
                out.push((buf[1] << 4) | (buf[2] >> 2));
            }
            if pad < 1 {
                out.push((buf[2] << 6) | buf[3]);
            }
            len = 0;
            if pad > 0 {
                break;
            }
        }
    }
    if len != 0 {
        bail!("truncated base64 payload in glTF data URI");
    }
    Ok(out)
}

pub(super) fn draco_error(display_path: &str) -> anyhow::Error {
    anyhow!(
        "{display_path}: uses `KHR_draco_mesh_compression`, which is not supported by gltf 1.x; \
         decompress the model first (e.g. `gltf-transform optimize in.glb out.glb --compress false` \
         or re-export from Blender with Draco compression disabled)"
    )
}

#[derive(Clone, Debug)]
pub(super) struct DecodedPng {
    width: usize,
    height: usize,
    rgb: Vec<[f32; 3]>,
}

impl DecodedPng {
    #[inline]
    pub(super) fn sample_repeat(&self, u: f32, v: f32) -> [f32; 3] {
        let uu = u.rem_euclid(1.0);
        let vv = v.rem_euclid(1.0);
        let x = ((uu * self.width as f32).floor() as usize).min(self.width - 1);
        let y = ((vv * self.height as f32).floor() as usize).min(self.height - 1);
        self.rgb[y * self.width + x]
    }
}

pub(super) fn decode_png_linear_rgb(bytes: &[u8]) -> Option<DecodedPng> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    if info.width == 0
        || info.height == 0
        || info.width > MAX_TEXTURE_DIM
        || info.height > MAX_TEXTURE_DIM
    {
        return None;
    }
    let buf_size = reader.output_buffer_size()?;
    if buf_size > MAX_TEXTURE_DECODED_BYTES {
        return None;
    }
    let mut raw = vec![0u8; buf_size];
    let frame_info = reader.next_frame(&mut raw).ok()?;
    raw.truncate(frame_info.buffer_size());

    let w = frame_info.width as usize;
    let h = frame_info.height as usize;
    let mut rgb = Vec::with_capacity(w * h);
    match frame_info.color_type {
        png::ColorType::Rgba => {
            for px in raw.as_chunks::<4>().0 {
                rgb.push([
                    srgb_u8_to_linear(px[0]),
                    srgb_u8_to_linear(px[1]),
                    srgb_u8_to_linear(px[2]),
                ]);
            }
        }
        png::ColorType::Rgb => {
            for px in raw.as_chunks::<3>().0 {
                rgb.push([
                    srgb_u8_to_linear(px[0]),
                    srgb_u8_to_linear(px[1]),
                    srgb_u8_to_linear(px[2]),
                ]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in raw.as_chunks::<2>().0 {
                let g = srgb_u8_to_linear(px[0]);
                rgb.push([g, g, g]);
            }
        }
        png::ColorType::Grayscale => {
            for &px in &raw {
                let g = srgb_u8_to_linear(px);
                rgb.push([g, g, g]);
            }
        }
        _ => return None,
    }
    if rgb.len() != w * h || rgb.is_empty() {
        return None;
    }
    Some(DecodedPng {
        width: w,
        height: h,
        rgb,
    })
}

pub(super) fn image_decoded_png<'s>(
    img: &gltf::Image<'_>,
    get_buffer: &dyn Fn(usize) -> Option<&'s [u8]>,
    cache: &mut HashMap<usize, Option<Arc<DecodedPng>>>,
) -> Option<Arc<DecodedPng>> {
    let idx = img.index();
    if let Some(cached) = cache.get(&idx) {
        return cached.clone();
    }
    let computed = match img.source() {
        gltf::image::Source::View { view, mime_type } => {
            let is_png = mime_type.eq_ignore_ascii_case("image/png") || mime_type.is_empty();
            if !is_png {
                None
            } else if let Some(buf) = get_buffer(view.buffer().index()) {
                let start = view.offset();
                let end = start.checked_add(view.length())?;
                buf.get(start..end).and_then(decode_png_linear_rgb)
            } else {
                None
            }
        }
        gltf::image::Source::Uri { uri, mime_type } => {
            if uri.starts_with("data:")
                && mime_type.is_none_or(|m| m.eq_ignore_ascii_case("image/png"))
                && uri.starts_with("data:image/png;")
            {
                decode_data_uri(uri)
                    .ok()
                    .and_then(|bytes| decode_png_linear_rgb(&bytes))
            } else {
                None
            }
        }
    }
    .map(Arc::new);
    cache.insert(idx, computed.clone());
    computed
}
