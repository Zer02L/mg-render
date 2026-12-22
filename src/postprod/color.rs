use anyhow::{Result, bail};
use serde::Serialize;

/// Exact IEC 61966-2-1 sRGB-to-linear transfer matching `POSTPROD_WGSL_PRELUDE`.
#[inline]
pub fn srgb_to_linear_f32(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Exact IEC 61966-2-1 linear-to-sRGB transfer matching `POSTPROD_WGSL_PRELUDE`.
#[cfg(test)]
#[inline]
pub fn linear_to_srgb_f32(c: f32) -> f32 {
    let c = c.max(0.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Fast Rec.709 integer luma for 8-bit sRGB pixels.
#[inline]
pub fn srgb_u8_to_luma_u8(r: u8, g: u8, b: u8) -> u8 {
    ((54 * r as u32 + 183 * g as u32 + 19 * b as u32 + 128) >> 8) as u8
}

/// Björn Ottosson linear sRGB -> OKLab conversion.
#[inline]
pub fn linear_rgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let l = 0.412_221_46 * rgb[0] + 0.536_332_55 * rgb[1] + 0.051_445_995 * rgb[2];
    let m = 0.211_903_5 * rgb[0] + 0.680_699_5 * rgb[1] + 0.107_396_96 * rgb[2];
    let s = 0.088_302_46 * rgb[0] + 0.281_718_85 * rgb[1] + 0.629_978_7 * rgb[2];

    let l_ = l.max(0.0).cbrt();
    let m_ = m.max(0.0).cbrt();
    let s_ = s.max(0.0).cbrt();

    [
        0.210_454_26 * l_ + 0.793_617_8 * m_ - 0.004_072_047 * s_,
        1.977_998_5 * l_ - 2.428_592_2 * m_ + 0.450_593_7 * s_,
        0.025_904_037 * l_ + 0.782_771_77 * m_ - 0.808_675_77 * s_,
    ]
}

/// Björn Ottosson OKLab -> linear sRGB conversion.
#[cfg(test)]
#[inline]
pub fn oklab_to_linear_rgb(lab: [f32; 3]) -> [f32; 3] {
    let l_ = lab[0] + 0.396_337_78 * lab[1] + 0.215_803_76 * lab[2];
    let m_ = lab[0] - 0.105_561_346 * lab[1] - 0.063_854_17 * lab[2];
    let s_ = lab[0] - 0.089_484_18 * lab[1] - 1.291_485_5 * lab[2];

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// Convert OKLab to OKLCH `[L, C, H_deg]` where `H_deg` is in `[0.0, 360.0)`.
#[inline]
pub fn oklab_to_oklch(lab: [f32; 3]) -> [f32; 3] {
    let c = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
    let h_deg = if c < 1e-6 {
        0.0
    } else {
        let deg = lab[2].atan2(lab[1]).to_degrees();
        if deg < 0.0 { deg + 360.0 } else { deg }
    };
    [lab[0], c, h_deg]
}

/// Shortest signed angular distance between two hues in degrees `[-180, 180]`.
#[inline]
fn hue_dist_deg(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(360.0);
    if d > 180.0 { 360.0 - d } else { d }
}

fn percentile_sorted(sorted: &[f32], q: f32) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f32 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[derive(Copy, Clone, Debug, Serialize)]
pub struct SampleBox {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecommendedParams {
    pub params0: [f32; 4],
    pub params1: [f32; 4],
    pub params2: [f32; 4],
    pub params3: [f32; 4],
}

#[derive(Clone, Debug, Serialize)]
pub struct SampleReport {
    pub image_width: u32,
    pub image_height: u32,
    pub region: SampleBox,
    pub pixel_count: usize,
    pub mean_rgb: [u8; 3],
    pub hex: String,
    pub achromatic: bool,
    pub mean_l: f32,
    pub min_l: f32,
    pub max_l: f32,
    pub mean_chroma: f32,
    pub mean_hue_deg: f32,
    pub p90_hue_spread_deg: f32,
    pub recommended_params: RecommendedParams,
}

fn round3(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

fn round2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

/// Sample an RGBA8 region and compute OKLab/OKLCH statistics plus recommended `selective-recolor` params.
pub fn sample_rgba_region(
    width: u32,
    height: u32,
    rgba: &[u8],
    bx: SampleBox,
    target_hue_deg: f32,
) -> Result<SampleReport> {
    if width == 0 || height == 0 {
        bail!("cannot sample empty image ({width}x{height})");
    }
    let expected = (width as usize) * (height as usize) * 4;
    if rgba.len() != expected {
        bail!(
            "RGBA buffer size mismatch for sampling (got {}, expected {expected})",
            rgba.len()
        );
    }
    if bx.w == 0 || bx.h == 0 {
        bail!(
            "sample box width and height must be > 0 (got {}x{})",
            bx.w,
            bx.h
        );
    }
    if bx.x >= width || bx.y >= height {
        bail!(
            "sample box origin ({}, {}) outside image bounds ({width}x{height})",
            bx.x,
            bx.y
        );
    }
    let x1 = bx.x.saturating_add(bx.w).min(width);
    let y1 = bx.y.saturating_add(bx.h).min(height);
    let clamped = SampleBox {
        x: bx.x,
        y: bx.y,
        w: x1 - bx.x,
        h: y1 - bx.y,
    };
    if !target_hue_deg.is_finite() {
        bail!("--target-hue must be finite (got {target_hue_deg})");
    }
    let target_hue = target_hue_deg.rem_euclid(360.0);

    let count = (clamped.w as usize) * (clamped.h as usize);
    let mut r_sum = 0u64;
    let mut g_sum = 0u64;
    let mut b_sum = 0u64;
    let mut l_sum = 0.0_f64;
    let mut c_sum = 0.0_f64;
    let mut l_min = f32::INFINITY;
    let mut l_max = f32::NEG_INFINITY;
    let mut sin_sum = 0.0_f64;
    let mut cos_sum = 0.0_f64;

    let mut ls = Vec::with_capacity(count);
    let mut cs = Vec::with_capacity(count);
    let mut hues = Vec::with_capacity(count);

    for y in clamped.y..y1 {
        let row_base = (y as usize) * (width as usize) * 4;
        for x in clamped.x..x1 {
            let off = row_base + (x as usize) * 4;
            let r = rgba[off];
            let g = rgba[off + 1];
            let b = rgba[off + 2];
            r_sum += r as u64;
            g_sum += g as u64;
            b_sum += b as u64;

            let lin = [
                srgb_to_linear_f32(r as f32 / 255.0),
                srgb_to_linear_f32(g as f32 / 255.0),
                srgb_to_linear_f32(b as f32 / 255.0),
            ];
            let lch = oklab_to_oklch(linear_rgb_to_oklab(lin));
            let l = lch[0];
            let c = lch[1];
            let h = lch[2];
            l_sum += l as f64;
            c_sum += c as f64;
            l_min = l_min.min(l);
            l_max = l_max.max(l);
            let rad = (h as f64).to_radians();
            sin_sum += (c as f64) * rad.sin();
            cos_sum += (c as f64) * rad.cos();
            ls.push(l);
            cs.push(c);
            hues.push(h);
        }
    }

    let mean_rgb = [
        ((r_sum + (count as u64) / 2) / count as u64).min(255) as u8,
        ((g_sum + (count as u64) / 2) / count as u64).min(255) as u8,
        ((b_sum + (count as u64) / 2) / count as u64).min(255) as u8,
    ];
    let hex = format!("#{:02x}{:02x}{:02x}", mean_rgb[0], mean_rgb[1], mean_rgb[2]);
    let mean_l = (l_sum / count as f64) as f32;
    let mean_c = (c_sum / count as f64) as f32;
    let mean_hue_deg = if mean_c < 1e-5 || (sin_sum.abs() < 1e-12 && cos_sum.abs() < 1e-12) {
        0.0
    } else {
        let deg = sin_sum.atan2(cos_sum).to_degrees() as f32;
        if deg < 0.0 { deg + 360.0 } else { deg }
    };

    ls.sort_by(f32::total_cmp);
    cs.sort_by(f32::total_cmp);
    let p10_l = percentile_sorted(&ls, 0.10);
    let p10_c = percentile_sorted(&cs, 0.10);

    let mut hue_dists: Vec<f32> = hues
        .iter()
        .map(|&h| hue_dist_deg(h, mean_hue_deg))
        .collect();
    hue_dists.sort_by(f32::total_cmp);
    let p90_hue_spread_deg = percentile_sorted(&hue_dists, 0.90);

    let achromatic = mean_c < 0.025;
    let (key_hue_tol, min_chroma, min_luma) = if achromatic {
        (180.0, 0.0, (p10_l - 0.12).clamp(0.15, 0.85))
    } else {
        (
            (p90_hue_spread_deg * 1.5 + 12.0).clamp(18.0, 90.0),
            (p10_c * 0.55).clamp(0.01, 0.18),
            (p10_l * 0.65).clamp(0.0, 0.85),
        )
    };

    let cx_norm = (clamped.x as f32 + clamped.w as f32 * 0.5) / width as f32;
    let cy_norm = (clamped.y as f32 + clamped.h as f32 * 0.5) / height as f32;
    let rx_norm = ((clamped.w as f32 * 0.5) * 1.5 / width as f32).clamp(0.02, 1.0);
    let ry_norm = ((clamped.h as f32 * 0.5) * 1.5 / height as f32).clamp(0.02, 1.0);

    let recommended_params = RecommendedParams {
        params0: [
            round2(mean_hue_deg),
            round2(key_hue_tol),
            round3(min_chroma),
            round3(min_luma),
        ],
        params1: [round2(target_hue), 1.25, 1.0, 0.75],
        params2: [
            round3(cx_norm),
            round3(cy_norm),
            round3(rx_norm),
            round3(ry_norm),
        ],
        params3: [0.92, 0.0, 0.0, 2.2],
    };

    Ok(SampleReport {
        image_width: width,
        image_height: height,
        region: clamped,
        pixel_count: count,
        mean_rgb,
        hex,
        achromatic,
        mean_l: round3(mean_l),
        min_l: round3(l_min),
        max_l: round3(l_max),
        mean_chroma: round3(mean_c),
        mean_hue_deg: round2(mean_hue_deg),
        p90_hue_spread_deg: round2(p90_hue_spread_deg),
        recommended_params,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_oklab_oklch_roundtrip() {
        for rgb in [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.9, 0.7, 0.15],
            [0.1, 0.4, 0.95],
            [0.85, 0.2, 0.25],
        ] {
            let lin = [
                srgb_to_linear_f32(rgb[0]),
                srgb_to_linear_f32(rgb[1]),
                srgb_to_linear_f32(rgb[2]),
            ];
            let lab = linear_rgb_to_oklab(lin);
            let lin_rt = oklab_to_linear_rgb(lab);
            for i in 0..3 {
                let srgb_rt = linear_to_srgb_f32(lin_rt[i]);
                assert!(
                    (srgb_rt - rgb[i]).abs() < 1e-4,
                    "roundtrip mismatch for {rgb:?} at channel {i}: got {srgb_rt}"
                );
            }
            let lch = oklab_to_oklch(lab);
            assert!(lch[0] >= 0.0 && lch[0] <= 1.01);
            assert!(lch[1] >= 0.0);
            assert!((0.0..360.0).contains(&lch[2]));
        }
    }

    #[test]
    fn circular_hue_mean_handles_red_wraparound() {
        // Construct two vivid red-ish colors straddling 0/360 degrees in OKLCH (~355 deg and ~5 deg).
        let mk_rgb = |h_deg: f32| -> [u8; 4] {
            let c = 0.2;
            let rad = h_deg.to_radians();
            let lin = oklab_to_linear_rgb([0.65, c * rad.cos(), c * rad.sin()]);
            [
                (linear_to_srgb_f32(lin[0]).clamp(0.0, 1.0) * 255.0).round() as u8,
                (linear_to_srgb_f32(lin[1]).clamp(0.0, 1.0) * 255.0).round() as u8,
                (linear_to_srgb_f32(lin[2]).clamp(0.0, 1.0) * 255.0).round() as u8,
                255,
            ]
        };
        let p0 = mk_rgb(355.0);
        let p1 = mk_rgb(5.0);
        let rgba = [p0, p1].concat();
        let rep = sample_rgba_region(
            2,
            1,
            &rgba,
            SampleBox {
                x: 0,
                y: 0,
                w: 2,
                h: 1,
            },
            240.0,
        )
        .unwrap();
        let dist_from_zero = hue_dist_deg(rep.mean_hue_deg, 0.0);
        assert!(
            dist_from_zero < 3.0,
            "expected wrapped hue mean near 0 deg, got {} deg",
            rep.mean_hue_deg
        );
        assert!(!rep.achromatic);
    }

    #[test]
    fn achromatic_white_recommends_full_hue_tolerance() {
        let rgba = [250u8, 250, 250, 255].repeat(4);
        let rep = sample_rgba_region(
            2,
            2,
            &rgba,
            SampleBox {
                x: 0,
                y: 0,
                w: 2,
                h: 2,
            },
            235.0,
        )
        .unwrap();
        assert!(rep.achromatic);
        assert_eq!(rep.recommended_params.params0[1], 180.0);
        assert_eq!(rep.recommended_params.params0[2], 0.0);
        assert!(rep.recommended_params.params0[3] > 0.5);
    }
}
