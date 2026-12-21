use anyhow::Result;
use clap::ValueEnum;
use fast_image_resize::Resizer;
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;

use super::hud::{ACCENT_COLOR, BG_COLOR, BORDER, blit_tile, draw_hud_label, fill_canvas};
use super::png_io::{resize_rgba, tile_dimensions, write_png_rgba};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SheetMode {
    #[default]
    Auto,
    Shots,
    Uniform,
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
        self.targets.binary_search(&frame_idx).is_ok()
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
    captured: HashMap<usize, Vec<u8>>,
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
            captured: HashMap::new(),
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
