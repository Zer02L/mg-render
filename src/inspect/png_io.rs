use anyhow::{Context, Result, bail};
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, Resizer};
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

pub const TILE_LONG_EDGE: u32 = 480;

/// Compute aspect-ratio-preserving tile dimensions with long edge 480 (exact 480x270 for 16:9).
pub fn tile_dimensions(src_w: u32, src_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (480, 270);
    }
    if (src_w as u64) * 9 == (src_h as u64) * 16 {
        return (480, 270);
    }
    let (w, h) = if src_w >= src_h {
        let h = ((src_h as f64) * (TILE_LONG_EDGE as f64) / (src_w as f64)).round() as u32;
        (TILE_LONG_EDGE, h)
    } else {
        let w = ((src_w as f64) * (TILE_LONG_EDGE as f64) / (src_h as f64)).round() as u32;
        (w, TILE_LONG_EDGE)
    };
    let even = |v: u32| (v.max(64) + 1) & !1;
    (even(w), even(h))
}

pub fn read_png_rgba(path: &Path) -> Result<(u32, u32, Vec<u8>)> {
    let file =
        File::open(path).with_context(|| format!("failed to open PNG file {}", path.display()))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .with_context(|| format!("failed to read PNG header {}", path.display()))?;
    let buf_size = reader
        .output_buffer_size()
        .with_context(|| format!("failed to compute PNG buffer size {}", path.display()))?;
    let mut raw = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut raw)
        .with_context(|| format!("failed to decode PNG {}", path.display()))?;
    raw.truncate(info.buffer_size());

    let rgba = match info.color_type {
        png::ColorType::Rgba => raw,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for px in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for px in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in &raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        other => bail!("unsupported PNG color type {other:?} in {}", path.display()),
    };
    Ok((info.width, info.height, rgba))
}

pub fn write_png_rgba(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let file = File::create(path)
        .with_context(|| format!("failed to create PNG file {}", path.display()))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder
        .write_header()
        .with_context(|| format!("failed to write PNG header {}", path.display()))?;
    writer
        .write_image_data(rgba)
        .with_context(|| format!("failed to write PNG pixel data {}", path.display()))?;
    Ok(())
}

pub(crate) fn resize_rgba(
    resizer: &mut Resizer,
    src_w: u32,
    src_h: u32,
    src: &[u8],
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>> {
    let src_img = ImageRef::new(src_w, src_h, src, PixelType::U8x4)
        .context("failed to wrap source frame for resize")?;
    let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
    resizer
        .resize(&src_img, &mut dst_img, None)
        .context("failed to resize frame tile")?;
    Ok(dst_img.into_vec())
}
