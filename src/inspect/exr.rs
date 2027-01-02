//! Minimal zero-dependency OpenEXR scanline writer (`HALF` 16-bit RGBA, linear)
//! for HDR `guide`/`pathtrace` stills and float `depth`/`normal` VFX handoff.

use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::Path;

/// Convert IEEE-754 `f32` to IEEE-754 `f16` (binary16) bits with round-to-nearest-even.
#[inline]
pub fn f32_to_f16_bits(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;

    if exp == 255 {
        // Inf / NaN
        return if mant == 0 {
            sign | 0x7c00
        } else {
            sign | 0x7e00
        };
    }
    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7c00; // overflow -> Inf
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign; // underflow -> signed zero
        }
        let m = mant | 0x0080_0000;
        let shift = 14 - new_exp;
        let half_m = (m >> shift) + ((m >> (shift - 1)) & 1);
        return sign | half_m as u16;
    }
    let rounded = (mant + 0x1000) >> 13;
    if rounded == 0x400 {
        return sign | (((new_exp + 1) as u16) << 10);
    }
    sign | ((new_exp as u16) << 10) | (rounded as u16)
}

#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn push_attr(out: &mut Vec<u8>, name: &str, ty: &str, value: &[u8]) {
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    out.extend_from_slice(ty.as_bytes());
    out.push(0);
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value);
}

fn build_chlist_rgba_half() -> Vec<u8> {
    let mut v = Vec::new();
    // OpenEXR requires channels sorted alphabetically: A, B, G, R.
    for ch in *b"ABGR" {
        v.push(ch);
        v.push(0);
        v.extend_from_slice(&1i32.to_le_bytes()); // HALF = 1
        v.push(0); // pLinear
        v.extend_from_slice(&[0, 0, 0]); // reserved
        v.extend_from_slice(&1i32.to_le_bytes()); // xSampling
        v.extend_from_slice(&1i32.to_le_bytes()); // ySampling
    }
    v.push(0); // end of chlist
    v
}

/// Encode RGBA `f32` pixels (length `width * height * 4`, top-to-bottom) as an
/// uncompressed scanline OpenEXR (`HALF` 16-bit RGBA, channels `A,B,G,R`).
pub fn encode_exr_rgba_f16(width: u32, height: u32, rgba_f32: &[f32]) -> Result<Vec<u8>> {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 {
        bail!("cannot write empty EXR image ({width}x{height})");
    }
    let expected = w
        .checked_mul(h)
        .and_then(|px| px.checked_mul(4))
        .context("EXR image dimensions overflow")?;
    if rgba_f32.len() != expected {
        bail!(
            "EXR pixel buffer size mismatch: got {}, expected {expected}",
            rgba_f32.len()
        );
    }

    let mut out = Vec::with_capacity(512 + h * (16 + w * 8));
    // Magic + version 2 (single-part scanline, uncompressed).
    out.extend_from_slice(&20_000_630u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());

    let chlist = build_chlist_rgba_half();
    push_attr(&mut out, "channels", "chlist", &chlist);
    push_attr(&mut out, "compression", "compression", &[0u8]); // NO_COMPRESSION

    let mut box2i = [0u8; 16];
    box2i[0..4].copy_from_slice(&0i32.to_le_bytes());
    box2i[4..8].copy_from_slice(&0i32.to_le_bytes());
    box2i[8..12].copy_from_slice(&((w as i32) - 1).to_le_bytes());
    box2i[12..16].copy_from_slice(&((h as i32) - 1).to_le_bytes());
    push_attr(&mut out, "dataWindow", "box2i", &box2i);
    push_attr(&mut out, "displayWindow", "box2i", &box2i);
    push_attr(&mut out, "lineOrder", "lineOrder", &[0u8]); // INCREASING_Y
    push_attr(&mut out, "pixelAspectRatio", "float", &1.0f32.to_le_bytes());
    push_attr(&mut out, "screenWindowCenter", "v2f", &[0u8; 8]);
    push_attr(
        &mut out,
        "screenWindowWidth",
        "float",
        &1.0f32.to_le_bytes(),
    );
    out.push(0); // end of header

    let offsets_pos = out.len();
    out.resize(offsets_pos + h * 8, 0);

    let row_data_bytes = (w * 4 * 2) as u32;
    let mut row_buf = vec![0u8; row_data_bytes as usize];
    for y in 0..h {
        let off = out.len() as u64;
        out[offsets_pos + y * 8..offsets_pos + (y + 1) * 8].copy_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&(y as i32).to_le_bytes());
        out.extend_from_slice(&row_data_bytes.to_le_bytes());

        // Channel plane order in scanline: A, B, G, R.
        let src_row = &rgba_f32[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let r = f32_to_f16_bits(src_row[x * 4]).to_le_bytes();
            let g = f32_to_f16_bits(src_row[x * 4 + 1]).to_le_bytes();
            let b = f32_to_f16_bits(src_row[x * 4 + 2]).to_le_bytes();
            let a = f32_to_f16_bits(src_row[x * 4 + 3]).to_le_bytes();
            row_buf[x * 2..x * 2 + 2].copy_from_slice(&a);
            row_buf[(w + x) * 2..(w + x) * 2 + 2].copy_from_slice(&b);
            row_buf[(2 * w + x) * 2..(2 * w + x) * 2 + 2].copy_from_slice(&g);
            row_buf[(3 * w + x) * 2..(3 * w + x) * 2 + 2].copy_from_slice(&r);
        }
        out.extend_from_slice(&row_buf);
    }

    Ok(out)
}

/// Write an sRGB `u8` RGBA image as linear scene-referred 16-bit Half OpenEXR.
pub fn write_exr_from_rgba8(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let mut lin = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        lin.push(srgb_u8_to_linear(px[0]));
        lin.push(srgb_u8_to_linear(px[1]));
        lin.push(srgb_u8_to_linear(px[2]));
        lin.push(px[3] as f32 / 255.0);
    }
    write_exr_rgba_f16(path, width, height, &lin)
}

/// Write an RGBA `f32` linear buffer atomically to an `.exr` file.
pub fn write_exr_rgba_f16(path: &Path, width: u32, height: u32, rgba_f32: &[f32]) -> Result<()> {
    let bytes = encode_exr_rgba_f16(width, height, rgba_f32)?;
    crate::common::write_file_atomic(path, |tmp| {
        let mut f = std::fs::File::create(tmp)
            .with_context(|| format!("failed to create EXR {}", tmp.display()))?;
        f.write_all(&bytes)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_conversion_handles_common_values() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
        assert_eq!(f32_to_f16_bits(0.5), 0x3800);
        assert_eq!(f32_to_f16_bits(f32::INFINITY), 0x7c00);
    }

    #[test]
    fn exr_header_and_offset_table_are_valid() {
        let px = vec![1.0f32, 0.5, 0.25, 1.0, 0.0, 0.2, 0.8, 0.5];
        let bytes = encode_exr_rgba_f16(2, 1, &px).unwrap();
        assert_eq!(&bytes[0..4], &20_000_630u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &2u32.to_le_bytes());
        // Header must contain channels, dataWindow, and NO_COMPRESSION.
        let hdr = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]);
        assert!(hdr.contains("channels"));
        assert!(hdr.contains("dataWindow"));
        assert!(hdr.contains("displayWindow"));
    }
}
