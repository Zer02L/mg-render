use font8x8::{BASIC_FONTS, UnicodeFonts};

pub(crate) const BORDER: u32 = 2;
pub(crate) const BG_COLOR: [u8; 4] = [14, 18, 24, 255];
const BAR_COLOR: [u8; 4] = [10, 14, 20, 220];
const TEXT_COLOR: [u8; 4] = [240, 245, 250, 255];
pub(crate) const ACCENT_COLOR: [u8; 4] = [255, 118, 42, 255];

pub(crate) fn draw_hud_label(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    x0: u32,
    y0: u32,
    text: &str,
) {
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

pub(crate) fn blit_tile(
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

pub(crate) fn fill_canvas(canvas: &mut [u8], color: [u8; 4]) {
    for px in canvas.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&color);
    }
}
