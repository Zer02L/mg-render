//! Linear-light sub-frame shutter motion-blur accumulator (opt-in, zero deps).

use std::sync::OnceLock;

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = [0.0f32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let x = i as f32 / 255.0;
            *slot = if x <= 0.04045 {
                x / 12.92
            } else {
                ((x + 0.055) / 1.055).powf(2.4)
            };
        }
        t
    })
}

const LIN_TO_SRGB_LUT_SIZE: usize = 4096;

fn linear_to_srgb_lut() -> &'static [u8; LIN_TO_SRGB_LUT_SIZE] {
    static LUT: OnceLock<[u8; LIN_TO_SRGB_LUT_SIZE]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = [0u8; LIN_TO_SRGB_LUT_SIZE];
        let denom = (LIN_TO_SRGB_LUT_SIZE - 1) as f32;
        for (i, slot) in t.iter_mut().enumerate() {
            let x = i as f32 / denom;
            let s = if x <= 0.003_130_8 {
                x * 12.92
            } else {
                1.055 * x.powf(1.0 / 2.4) - 0.055
            };
            *slot = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
        t
    })
}

#[inline]
fn linear_to_srgb_u8(v: f32) -> u8 {
    let lut = linear_to_srgb_lut();
    let idx = (v.clamp(0.0, 1.0) * (LIN_TO_SRGB_LUT_SIZE - 1) as f32 + 0.5) as usize;
    lut[idx.min(LIN_TO_SRGB_LUT_SIZE - 1)]
}

/// Centered shutter sub-frame offset in frames for sample `idx` of `samples`.
///
/// With `angle_deg = 180.0`, samples span `(-0.25, +0.25)` frames around center.
#[inline]
pub(super) fn subframe_offset(idx: u32, samples: u32, angle_deg: f32) -> f64 {
    if samples <= 1 {
        return 0.0;
    }
    let frac = (idx as f64 + 0.5) / (samples as f64) - 0.5;
    frac * (angle_deg as f64 / 360.0)
}

/// Reusable linear-light RGBA accumulator for one visual frame.
pub(super) struct ShutterAccum {
    linear: Vec<f32>,
}

impl ShutterAccum {
    pub(super) fn new(byte_len: usize) -> Self {
        Self {
            linear: vec![0.0; byte_len],
        }
    }

    pub(super) fn clear(&mut self, byte_len: usize) {
        if self.linear.len() != byte_len {
            self.linear.resize(byte_len, 0.0);
        } else {
            self.linear.fill(0.0);
        }
    }

    pub(super) fn accumulate_rgba(&mut self, rgba: &[u8]) {
        let lut = srgb_to_linear_lut();
        debug_assert_eq!(rgba.len(), self.linear.len());
        for (dst, src) in self
            .linear
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0.iter())
        {
            dst[0] += lut[src[0] as usize];
            dst[1] += lut[src[1] as usize];
            dst[2] += lut[src[2] as usize];
            dst[3] += src[3] as f32 * (1.0 / 255.0);
        }
    }

    pub(super) fn resolve_into(&self, samples: u32, out: &mut Vec<u8>) {
        let inv = 1.0 / samples.max(1) as f32;
        out.clear();
        out.reserve_exact(self.linear.len());
        for px in self.linear.as_chunks::<4>().0 {
            out.push(linear_to_srgb_u8(px[0] * inv));
            out.push(linear_to_srgb_u8(px[1] * inv));
            out.push(linear_to_srgb_u8(px[2] * inv));
            out.push((px[3] * inv * 255.0 + 0.5).clamp(0.0, 255.0) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subframe_offsets_are_centered_and_bounded() {
        assert_eq!(subframe_offset(0, 1, 180.0), 0.0);
        let offs: Vec<f64> = (0..4).map(|i| subframe_offset(i, 4, 180.0)).collect();
        assert!((offs[0] + offs[3]).abs() < 1e-12);
        assert!((offs[1] + offs[2]).abs() < 1e-12);
        assert!(offs.iter().all(|&o| o.abs() < 0.25));
    }

    #[test]
    fn linear_accumulation_averages_black_and_white_correctly() {
        let mut acc = ShutterAccum::new(4);
        acc.accumulate_rgba(&[0, 0, 0, 255]);
        acc.accumulate_rgba(&[255, 255, 255, 255]);
        let mut out = Vec::new();
        acc.resolve_into(2, &mut out);
        // Linear 0.5 encodes to sRGB ~188 (not gamma-biased 128).
        assert!((out[0] as i32 - 188).abs() <= 1, "got {}", out[0]);
        assert_eq!(out[3], 255);
    }

    #[test]
    fn constant_color_roundtrips_within_one_lsb() {
        let src = [42u8, 128, 200, 255];
        let mut acc = ShutterAccum::new(4);
        for _ in 0..4 {
            acc.accumulate_rgba(&src);
        }
        let mut out = Vec::new();
        acc.resolve_into(4, &mut out);
        for c in 0..4 {
            assert!((out[c] as i32 - src[c] as i32).abs() <= 1);
        }
    }
}
