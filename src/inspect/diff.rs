use anyhow::{Result, bail};
use serde::Serialize;
use std::path::Path;

use super::png_io::{read_png_rgba, write_png_rgba};

#[derive(Clone, Debug, Serialize)]
pub struct DiffReport {
    pub schema_version: u32,
    pub ok: bool,
    pub image_a: String,
    pub image_b: String,
    pub out_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub threshold: u8,
    pub total_pixels: usize,
    pub changed_pixels: usize,
    pub changed_percent: f64,
    pub mean_abs_diff: f64,
    pub max_diff: u8,
    pub psnr_db: Option<f64>,
}

pub fn diff_pngs(
    a_path: &Path,
    b_path: &Path,
    threshold: u8,
    out_path: Option<&Path>,
) -> Result<DiffReport> {
    let (wa, ha, a) = read_png_rgba(a_path)?;
    let (wb, hb, b) = read_png_rgba(b_path)?;
    if wa != wb || ha != hb {
        bail!(
            "cannot diff images of different sizes: {}x{} ({}) vs {}x{} ({})",
            wa,
            ha,
            a_path.display(),
            wb,
            hb,
            b_path.display()
        );
    }

    let total_pixels = (wa as usize) * (ha as usize);
    let mut changed_pixels = 0usize;
    let mut sum_abs = 0u64;
    let mut sum_sq = 0u64;
    let mut max_diff = 0u8;

    let a_px = a.as_chunks::<4>().0;
    let b_px = b.as_chunks::<4>().0;

    if let Some(path) = out_path {
        let mut heatmap = vec![0u8; total_pixels * 4];
        for ((pa, pb), hm) in a_px
            .iter()
            .zip(b_px.iter())
            .zip(heatmap.as_chunks_mut::<4>().0.iter_mut())
        {
            let dr = (pa[0] as i32 - pb[0] as i32).unsigned_abs() as u8;
            let dg = (pa[1] as i32 - pb[1] as i32).unsigned_abs() as u8;
            let db = (pa[2] as i32 - pb[2] as i32).unsigned_abs() as u8;
            let pmax = dr.max(dg).max(db);
            max_diff = max_diff.max(pmax);
            sum_abs += (dr as u64) + (dg as u64) + (db as u64);
            sum_sq +=
                (dr as u64) * (dr as u64) + (dg as u64) * (dg as u64) + (db as u64) * (db as u64);
            if pmax > threshold {
                changed_pixels += 1;
                let t = (pmax as f32 / 48.0).clamp(0.25, 1.0);
                hm[0] = 255;
                hm[1] = ((1.0 - t) * 200.0 + 40.0).round() as u8;
                hm[2] = (t * 110.0).round() as u8;
                hm[3] = 255;
            } else {
                let luma =
                    (0.299 * pa[0] as f32 + 0.587 * pa[1] as f32 + 0.114 * pa[2] as f32) * 0.35;
                let v = luma.round().clamp(0.0, 255.0) as u8;
                hm[0] = v;
                hm[1] = v;
                hm[2] = v;
                hm[3] = 255;
            }
        }
        write_png_rgba(path, wa, ha, &heatmap)?;
    } else {
        for (pa, pb) in a_px.iter().zip(b_px.iter()) {
            let dr = (pa[0] as i32 - pb[0] as i32).unsigned_abs() as u8;
            let dg = (pa[1] as i32 - pb[1] as i32).unsigned_abs() as u8;
            let db = (pa[2] as i32 - pb[2] as i32).unsigned_abs() as u8;
            let pmax = dr.max(dg).max(db);
            max_diff = max_diff.max(pmax);
            sum_abs += (dr as u64) + (dg as u64) + (db as u64);
            sum_sq +=
                (dr as u64) * (dr as u64) + (dg as u64) * (dg as u64) + (db as u64) * (db as u64);
            changed_pixels += usize::from(pmax > threshold);
        }
    }

    let denom = (total_pixels * 3).max(1) as f64;
    let mean_abs_diff = sum_abs as f64 / denom;
    let mse = sum_sq as f64 / denom;
    let psnr_db = if mse > 0.0 {
        Some(10.0 * ((255.0_f64 * 255.0) / mse).log10())
    } else {
        None
    };
    let changed_percent = if total_pixels > 0 {
        changed_pixels as f64 * 100.0 / total_pixels as f64
    } else {
        0.0
    };

    Ok(DiffReport {
        schema_version: crate::common::SCHEMA_VERSION,
        ok: true,
        image_a: a_path.display().to_string(),
        image_b: b_path.display().to_string(),
        out_path: out_path.map(|p| p.display().to_string()),
        width: wa,
        height: ha,
        threshold,
        total_pixels,
        changed_pixels,
        changed_percent,
        mean_abs_diff,
        max_diff,
        psnr_db,
    })
}
