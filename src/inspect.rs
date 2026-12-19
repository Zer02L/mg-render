use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, Resizer};
use font8x8::{BASIC_FONTS, UnicodeFonts};
use serde::Serialize;
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::Path;

pub const TILE_LONG_EDGE: u32 = 480;
const BORDER: u32 = 2;
const BG_COLOR: [u8; 4] = [14, 18, 24, 255];
const BAR_COLOR: [u8; 4] = [10, 14, 20, 220];
const TEXT_COLOR: [u8; 4] = [240, 245, 250, 255];
const ACCENT_COLOR: [u8; 4] = [255, 118, 42, 255];

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SheetMode {
    #[default]
    Auto,
    Shots,
    Uniform,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiffReport {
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
    let mut heatmap = out_path.map(|_| vec![0u8; total_pixels * 4]);

    for (idx, (pa, pb)) in a
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0.iter())
        .enumerate()
    {
        let dr = (pa[0] as i32 - pb[0] as i32).unsigned_abs() as u8;
        let dg = (pa[1] as i32 - pb[1] as i32).unsigned_abs() as u8;
        let db = (pa[2] as i32 - pb[2] as i32).unsigned_abs() as u8;
        let pmax = dr.max(dg).max(db);
        max_diff = max_diff.max(pmax);
        sum_abs += (dr as u64) + (dg as u64) + (db as u64);
        sum_sq += (dr as u64) * (dr as u64) + (dg as u64) * (dg as u64) + (db as u64) * (db as u64);
        let changed = pmax > threshold;
        if changed {
            changed_pixels += 1;
        }
        if let Some(ref mut hm) = heatmap {
            let off = idx * 4;
            if changed {
                let t = (pmax as f32 / 48.0).clamp(0.25, 1.0);
                hm[off] = 255;
                hm[off + 1] = ((1.0 - t) * 200.0 + 40.0).round() as u8;
                hm[off + 2] = (t * 110.0).round() as u8;
                hm[off + 3] = 255;
            } else {
                let luma =
                    (0.299 * pa[0] as f32 + 0.587 * pa[1] as f32 + 0.114 * pa[2] as f32) * 0.35;
                let v = luma.round().clamp(0.0, 255.0) as u8;
                hm[off] = v;
                hm[off + 1] = v;
                hm[off + 2] = v;
                hm[off + 3] = 255;
            }
        }
    }

    if let (Some(path), Some(buf)) = (out_path, heatmap) {
        write_png_rgba(path, wa, ha, &buf)?;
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

pub fn write_quad_view_png(
    path: &Path,
    src_w: u32,
    src_h: u32,
    panels: &[(&str, &[u8]); 4],
) -> Result<()> {
    let (tile_w, tile_h) = tile_dimensions(src_w, src_h);
    let mut resizer = Resizer::new();
    let cols = 2u32;
    let rows = 2u32;
    let canvas_w = cols * tile_w + (cols + 1) * BORDER;
    let canvas_h = rows * tile_h + (rows + 1) * BORDER;
    let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
    fill_canvas(&mut canvas, BG_COLOR);

    for (i, &(label, rgba)) in panels.iter().enumerate() {
        let tile = resize_rgba(&mut resizer, src_w, src_h, rgba, tile_w, tile_h)?;
        let col = (i as u32) % cols;
        let row = (i as u32) / cols;
        let dx = BORDER + col * (tile_w + BORDER);
        let dy = BORDER + row * (tile_h + BORDER);
        blit_tile(&mut canvas, canvas_w, &tile, tile_w, tile_h, dx, dy);
        draw_hud_label(&mut canvas, canvas_w, canvas_h, dx + 6, dy + 6, label);
    }
    write_png_rgba(path, canvas_w, canvas_h, &canvas)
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

fn resize_rgba(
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

fn draw_hud_label(canvas: &mut [u8], canvas_w: u32, canvas_h: u32, x0: u32, y0: u32, text: &str) {
    let scale = 2u32;
    let glyph_w = 8 * scale;
    let glyph_h = 8 * scale;
    let pad_x = 6u32;
    let pad_y = 4u32;
    let box_w = (text.len() as u32) * glyph_w + pad_x * 2;
    let box_h = glyph_h + pad_y * 2;

    // Dark translucent backing bar for high legibility on any pass (guide/depth/matte/wire).
    for y in y0..(y0 + box_h).min(canvas_h) {
        for x in x0..(x0 + box_w).min(canvas_w) {
            let idx = ((y * canvas_w + x) * 4) as usize;
            let a = BAR_COLOR[3] as u32;
            let inv = 255 - a;
            for c in 0..3 {
                canvas[idx + c] =
                    ((canvas[idx + c] as u32 * inv + BAR_COLOR[c] as u32 * a) / 255) as u8;
            }
            canvas[idx + 3] = 255;
        }
    }

    for (ci, ch) in text.chars().enumerate() {
        let Some(glyph) = BASIC_FONTS.get(ch) else {
            continue;
        };
        let gx = x0 + pad_x + (ci as u32) * glyph_w;
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..8u32 {
                if (bits & (1 << col)) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    let py = y0 + pad_y + (row as u32) * scale + sy;
                    if py >= canvas_h {
                        continue;
                    }
                    for sx in 0..scale {
                        let px = gx + col * scale + sx;
                        if px >= canvas_w {
                            continue;
                        }
                        let idx = ((py * canvas_w + px) * 4) as usize;
                        canvas[idx..idx + 4].copy_from_slice(&TEXT_COLOR);
                    }
                }
            }
        }
    }
}

fn blit_tile(
    canvas: &mut [u8],
    canvas_w: u32,
    tile: &[u8],
    tile_w: u32,
    tile_h: u32,
    dst_x: u32,
    dst_y: u32,
) {
    let row_bytes = (tile_w * 4) as usize;
    for y in 0..tile_h {
        let src_off = (y * tile_w * 4) as usize;
        let dst_off = (((dst_y + y) * canvas_w + dst_x) * 4) as usize;
        canvas[dst_off..dst_off + row_bytes].copy_from_slice(&tile[src_off..src_off + row_bytes]);
    }
}

fn fill_canvas(canvas: &mut [u8], color: [u8; 4]) {
    for px in canvas.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&color);
    }
}

struct CapturedTile {
    label: String,
    pixels: Vec<u8>,
}

pub struct ContactSheetCollector {
    targets: Vec<usize>,
    tiles: Vec<CapturedTile>,
    src_w: u32,
    src_h: u32,
    tile_w: u32,
    tile_h: u32,
    resizer: Resizer,
}

impl ContactSheetCollector {
    pub fn new(
        start_frame: usize,
        count: usize,
        shots_in_range: &[(usize, usize)],
        mode: SheetMode,
        src_w: u32,
        src_h: u32,
    ) -> Self {
        let end = start_frame + count;
        let use_shots = match mode {
            SheetMode::Shots => !shots_in_range.is_empty(),
            SheetMode::Uniform => false,
            SheetMode::Auto => shots_in_range.len() >= 2 && shots_in_range.len() <= 16,
        };

        let mut targets = Vec::new();
        if use_shots {
            for &(s_first, s_end) in shots_in_range {
                let lo = s_first.max(start_frame);
                let hi = s_end.min(end);
                if lo >= hi {
                    continue;
                }
                let ideal_mid = s_first + (s_end - s_first) / 2;
                let pick = ideal_mid.clamp(lo, hi - 1);
                if !targets.contains(&pick) {
                    targets.push(pick);
                }
            }
            targets.sort_unstable();
        }
        if targets.is_empty() {
            let n = count.clamp(1, 9);
            if n == 1 {
                targets.push(start_frame);
            } else {
                for i in 0..n {
                    let f = start_frame + (i * (count - 1)) / (n - 1);
                    if targets.last().copied() != Some(f) {
                        targets.push(f);
                    }
                }
            }
        }
        let (tile_w, tile_h) = tile_dimensions(src_w, src_h);
        Self {
            targets,
            tiles: Vec::with_capacity(16),
            src_w,
            src_h,
            tile_w,
            tile_h,
            resizer: Resizer::new(),
        }
    }

    pub fn wants(&self, frame_idx: usize) -> bool {
        self.targets.contains(&frame_idx)
    }

    pub fn capture(
        &mut self,
        frame_idx: usize,
        rgba: &[u8],
        shot_num: usize,
        fps: u32,
        lens_mm: f32,
    ) -> Result<()> {
        if !self.wants(frame_idx) {
            return Ok(());
        }
        let tile = resize_rgba(
            &mut self.resizer,
            self.src_w,
            self.src_h,
            rgba,
            self.tile_w,
            self.tile_h,
        )?;
        let secs = frame_idx as f64 / fps as f64;
        let label = format!("S{shot_num:02} F{frame_idx:04} {secs:.2}s {:.0}mm", lens_mm);
        self.tiles.push(CapturedTile {
            label,
            pixels: tile,
        });
        Ok(())
    }

    pub fn finish(self, path: &Path) -> Result<()> {
        if self.tiles.is_empty() {
            return Ok(());
        }
        let cols: u32 = if self.tiles.len() <= 9 { 3 } else { 4 };
        let rows = (self.tiles.len() as u32).div_ceil(cols);
        let canvas_w = cols * self.tile_w + (cols + 1) * BORDER;
        let canvas_h = rows * self.tile_h + (rows + 1) * BORDER;
        let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
        fill_canvas(&mut canvas, BG_COLOR);

        for (i, tile) in self.tiles.iter().enumerate() {
            let col = (i as u32) % cols;
            let row = (i as u32) / cols;
            let dx = BORDER + col * (self.tile_w + BORDER);
            let dy = BORDER + row * (self.tile_h + BORDER);
            blit_tile(
                &mut canvas,
                canvas_w,
                &tile.pixels,
                self.tile_w,
                self.tile_h,
                dx,
                dy,
            );
            draw_hud_label(&mut canvas, canvas_w, canvas_h, dx + 6, dy + 6, &tile.label);
        }
        write_png_rgba(path, canvas_w, canvas_h, &canvas)
    }
}

pub struct CutStripCollector {
    cut_pairs: Vec<(usize, usize, usize, usize)>, // (out_frame, out_shot, in_frame, in_shot)
    captured: std::collections::HashMap<usize, Vec<u8>>,
    src_w: u32,
    src_h: u32,
    tile_w: u32,
    tile_h: u32,
    resizer: Resizer,
}

impl CutStripCollector {
    pub fn new(
        start_frame: usize,
        count: usize,
        cuts: &[(usize, usize, usize, usize)],
        src_w: u32,
        src_h: u32,
    ) -> Self {
        let end = start_frame + count;
        let cut_pairs = cuts
            .iter()
            .copied()
            .filter(|&(out_f, _, in_f, _)| out_f >= start_frame && in_f < end)
            .collect();
        let (tile_w, tile_h) = tile_dimensions(src_w, src_h);
        Self {
            cut_pairs,
            captured: std::collections::HashMap::new(),
            src_w,
            src_h,
            tile_w,
            tile_h,
            resizer: Resizer::new(),
        }
    }

    pub fn has_cuts(&self) -> bool {
        !self.cut_pairs.is_empty()
    }

    pub fn wants(&self, frame_idx: usize) -> bool {
        self.cut_pairs
            .iter()
            .any(|&(out_f, _, in_f, _)| out_f == frame_idx || in_f == frame_idx)
    }

    pub fn capture(&mut self, frame_idx: usize, rgba: &[u8]) -> Result<()> {
        if !self.wants(frame_idx) || self.captured.contains_key(&frame_idx) {
            return Ok(());
        }
        let tile = resize_rgba(
            &mut self.resizer,
            self.src_w,
            self.src_h,
            rgba,
            self.tile_w,
            self.tile_h,
        )?;
        self.captured.insert(frame_idx, tile);
        Ok(())
    }

    pub fn finish(self, path: &Path) -> Result<bool> {
        if self.cut_pairs.is_empty() {
            return Ok(false);
        }
        let divider = 4u32;
        let rows = self.cut_pairs.len() as u32;
        let canvas_w = self.tile_w * 2 + divider + BORDER * 2;
        let canvas_h = rows * self.tile_h + (rows + 1) * BORDER;
        let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
        fill_canvas(&mut canvas, BG_COLOR);

        for (r, &(out_f, out_s, in_f, in_s)) in self.cut_pairs.iter().enumerate() {
            let dy = BORDER + (r as u32) * (self.tile_h + BORDER);
            if let Some(left) = self.captured.get(&out_f) {
                blit_tile(
                    &mut canvas,
                    canvas_w,
                    left,
                    self.tile_w,
                    self.tile_h,
                    BORDER,
                    dy,
                );
                draw_hud_label(
                    &mut canvas,
                    canvas_w,
                    canvas_h,
                    BORDER + 6,
                    dy + 6,
                    &format!("OUT S{out_s:02} F{out_f:04}"),
                );
            }
            // Bright vertical cut divider line.
            let div_x0 = BORDER + self.tile_w;
            for y in dy..dy + self.tile_h {
                for x in div_x0..div_x0 + divider {
                    let idx = ((y * canvas_w + x) * 4) as usize;
                    canvas[idx..idx + 4].copy_from_slice(&ACCENT_COLOR);
                }
            }
            let right_x = div_x0 + divider;
            if let Some(right) = self.captured.get(&in_f) {
                blit_tile(
                    &mut canvas,
                    canvas_w,
                    right,
                    self.tile_w,
                    self.tile_h,
                    right_x,
                    dy,
                );
                draw_hud_label(
                    &mut canvas,
                    canvas_w,
                    canvas_h,
                    right_x + 6,
                    dy + 6,
                    &format!("IN  S{in_s:02} F{in_f:04}"),
                );
            }
        }
        write_png_rgba(path, canvas_w, canvas_h, &canvas)?;
        Ok(true)
    }
}
