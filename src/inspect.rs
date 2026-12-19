use anyhow::{Context, Result};
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, Resizer};
use font8x8::{BASIC_FONTS, UnicodeFonts};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

pub const TILE_W: u32 = 480;
pub const TILE_H: u32 = 270;
const BORDER: u32 = 2;
const BG_COLOR: [u8; 4] = [14, 18, 24, 255];
const BAR_COLOR: [u8; 4] = [10, 14, 20, 220];
const TEXT_COLOR: [u8; 4] = [240, 245, 250, 255];
const ACCENT_COLOR: [u8; 4] = [255, 118, 42, 255];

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

fn resize_rgba(src_w: u32, src_h: u32, src: &[u8], dst_w: u32, dst_h: u32) -> Result<Vec<u8>> {
    let src_img = ImageRef::new(src_w, src_h, src, PixelType::U8x4)
        .context("failed to wrap source frame for resize")?;
    let mut dst_img = Image::new(dst_w, dst_h, PixelType::U8x4);
    let mut resizer = Resizer::new();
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
    for px in canvas.chunks_exact_mut(4) {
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
}

impl ContactSheetCollector {
    pub fn new(start_frame: usize, count: usize, src_w: u32, src_h: u32) -> Self {
        let n = count.clamp(1, 9);
        let mut targets = Vec::with_capacity(n);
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
        Self {
            targets,
            tiles: Vec::with_capacity(9),
            src_w,
            src_h,
        }
    }

    pub fn wants(&self, frame_idx: usize) -> bool {
        self.targets.contains(&frame_idx)
    }

    pub fn capture(&mut self, frame_idx: usize, rgba: &[u8], shot_num: usize, fps: u32, lens_mm: f32) -> Result<()> {
        if !self.wants(frame_idx) {
            return Ok(());
        }
        let tile = resize_rgba(self.src_w, self.src_h, rgba, TILE_W, TILE_H)?;
        let secs = frame_idx as f64 / fps as f64;
        let label = format!("S{shot_num:02} F{frame_idx:04} {secs:.2}s {:.0}mm", lens_mm);
        self.tiles.push(CapturedTile { label, pixels: tile });
        Ok(())
    }

    pub fn finish(self, path: &Path) -> Result<()> {
        if self.tiles.is_empty() {
            return Ok(());
        }
        let cols = 3u32;
        let rows = ((self.tiles.len() as u32) + cols - 1) / cols;
        let canvas_w = cols * TILE_W + (cols + 1) * BORDER;
        let canvas_h = rows * TILE_H + (rows + 1) * BORDER;
        let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
        fill_canvas(&mut canvas, BG_COLOR);

        for (i, tile) in self.tiles.iter().enumerate() {
            let col = (i as u32) % cols;
            let row = (i as u32) / cols;
            let dx = BORDER + col * (TILE_W + BORDER);
            let dy = BORDER + row * (TILE_H + BORDER);
            blit_tile(&mut canvas, canvas_w, &tile.pixels, TILE_W, TILE_H, dx, dy);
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
        Self {
            cut_pairs,
            captured: std::collections::HashMap::new(),
            src_w,
            src_h,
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
        let tile = resize_rgba(self.src_w, self.src_h, rgba, TILE_W, TILE_H)?;
        self.captured.insert(frame_idx, tile);
        Ok(())
    }

    pub fn finish(self, path: &Path) -> Result<bool> {
        if self.cut_pairs.is_empty() {
            return Ok(false);
        }
        let divider = 4u32;
        let rows = self.cut_pairs.len() as u32;
        let canvas_w = TILE_W * 2 + divider + BORDER * 2;
        let canvas_h = rows * TILE_H + (rows + 1) * BORDER;
        let mut canvas = vec![0u8; (canvas_w * canvas_h * 4) as usize];
        fill_canvas(&mut canvas, BG_COLOR);

        for (r, &(out_f, out_s, in_f, in_s)) in self.cut_pairs.iter().enumerate() {
            let dy = BORDER + (r as u32) * (TILE_H + BORDER);
            if let Some(left) = self.captured.get(&out_f) {
                blit_tile(&mut canvas, canvas_w, left, TILE_W, TILE_H, BORDER, dy);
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
            let div_x0 = BORDER + TILE_W;
            for y in dy..dy + TILE_H {
                for x in div_x0..div_x0 + divider {
                    let idx = ((y * canvas_w + x) * 4) as usize;
                    canvas[idx..idx + 4].copy_from_slice(&ACCENT_COLOR);
                }
            }
            let right_x = div_x0 + divider;
            if let Some(right) = self.captured.get(&in_f) {
                blit_tile(&mut canvas, canvas_w, right, TILE_W, TILE_H, right_x, dy);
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
