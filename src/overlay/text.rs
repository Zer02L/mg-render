//! Pure-Rust Unicode/Cyrillic text measurement, wrapping, and rasterization via `ab_glyph`.

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use tiny_skia::Pixmap;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug)]
pub struct TextStyle {
    pub size: f32,
    pub color: [u8; 4],
    pub line_height: f32,
    pub align: TextAlign,
    pub max_width: Option<f32>,
    pub outline_color: Option<[u8; 4]>,
    pub outline_px: f32,
    pub shadow_color: Option<[u8; 4]>,
    pub shadow_offset: [f32; 2],
    pub bold: bool,
    pub highlight_word: Option<usize>,
    pub highlight_color: [u8; 4],
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            size: 36.0,
            color: [255, 255, 255, 255],
            line_height: 1.22,
            align: TextAlign::Left,
            max_width: None,
            outline_color: None,
            outline_px: 0.0,
            shadow_color: None,
            shadow_offset: [0.0, 2.0],
            bold: false,
            highlight_word: None,
            highlight_color: [255, 210, 64, 255],
        }
    }
}

#[derive(Clone, Debug)]
pub struct WrappedLine {
    pub words: Vec<(String, Option<usize>)>,
    pub width: f32,
}

pub fn measure_text_width(font: &FontArc, text: &str, size: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size.max(1.0)));
    let mut w = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            w += scaled.kern(p, gid);
        }
        w += scaled.h_advance(gid);
        prev = Some(gid);
    }
    w
}

pub fn wrap_text(font: &FontArc, text: &str, style: &TextStyle) -> Vec<WrappedLine> {
    let space_w = measure_text_width(font, " ", style.size).max(style.size * 0.25);
    let max_w = style.max_width.filter(|w| w.is_finite() && *w > 0.0);
    let mut lines = Vec::new();
    let mut global_word_idx = 0usize;

    for raw_line in text.split('\n') {
        let words: Vec<&str> = raw_line.split_whitespace().collect();
        if words.is_empty() {
            lines.push(WrappedLine {
                words: Vec::new(),
                width: 0.0,
            });
            continue;
        }
        let mut cur_words: Vec<(String, Option<usize>)> = Vec::new();
        let mut cur_w = 0.0f32;

        for word in words {
            let ww = measure_text_width(font, word, style.size);
            let widx = global_word_idx;
            global_word_idx += 1;
            let next_w = if cur_words.is_empty() {
                ww
            } else {
                cur_w + space_w + ww
            };
            if let Some(limit) = max_w
                && !cur_words.is_empty()
                && next_w > limit
            {
                lines.push(WrappedLine {
                    words: cur_words,
                    width: cur_w,
                });
                cur_words = vec![(word.to_string(), Some(widx))];
                cur_w = ww;
            } else {
                cur_words.push((word.to_string(), Some(widx)));
                cur_w = next_w;
            }
        }
        lines.push(WrappedLine {
            words: cur_words,
            width: cur_w,
        });
    }
    lines
}

pub fn measure_wrapped(font: &FontArc, text: &str, style: &TextStyle) -> (f32, f32) {
    let lines = wrap_text(font, text, style);
    let max_w = lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
    let lh = style.size.max(1.0) * style.line_height.max(0.8);
    let pad = style.outline_px.max(0.0) * 2.0;
    let h = lines.len().max(1) as f32 * lh;
    (max_w + pad, h + pad)
}

#[inline]
fn blend_px_premul(pixmap: &mut Pixmap, x: i32, y: i32, color: [u8; 4], cov: f32) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    if x < 0 || y < 0 || x >= w || y >= h {
        return;
    }
    let sa = (color[3] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if sa <= 0.0005 {
        return;
    }
    let idx = (y as usize * pixmap.width() as usize + x as usize) * 4;
    let data = pixmap.data_mut();
    let dr = data[idx] as f32 / 255.0;
    let dg = data[idx + 1] as f32 / 255.0;
    let db = data[idx + 2] as f32 / 255.0;
    let da = data[idx + 3] as f32 / 255.0;
    let sr = (color[0] as f32 / 255.0) * sa;
    let sg = (color[1] as f32 / 255.0) * sa;
    let sb = (color[2] as f32 / 255.0) * sa;
    let inv = 1.0 - sa;
    data[idx] = ((sr + dr * inv).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    data[idx + 1] = ((sg + dg * inv).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    data[idx + 2] = ((sb + db * inv).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    data[idx + 3] = ((sa + da * inv).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
}

#[allow(clippy::too_many_arguments)]
fn draw_glyph_pass(
    pixmap: &mut Pixmap,
    font: &FontArc,
    text: &str,
    x: f32,
    baseline_y: f32,
    size: f32,
    color: [u8; 4],
    bold: bool,
) {
    let scaled = font.as_scaled(PxScale::from(size.max(1.0)));
    let mut pen_x = x;
    let mut prev = None;
    for ch in text.chars() {
        let gid = scaled.glyph_id(ch);
        if let Some(p) = prev {
            pen_x += scaled.kern(p, gid);
        }
        let glyph = gid.with_scale_and_position(
            PxScale::from(size.max(1.0)),
            ab_glyph::point(pen_x, baseline_y),
        );
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bounds = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                blend_px_premul(pixmap, px, py, color, cov);
                if bold {
                    blend_px_premul(pixmap, px + 1, py, color, cov * 0.7);
                }
            });
        }
        pen_x += scaled.h_advance(gid);
        prev = Some(gid);
    }
}

pub fn draw_text_in_box(
    pixmap: &mut Pixmap,
    font: &FontArc,
    text: &str,
    box_x: f32,
    box_y: f32,
    box_w: f32,
    style: &TextStyle,
) {
    let lines = wrap_text(font, text, style);
    let scaled = font.as_scaled(PxScale::from(style.size.max(1.0)));
    let ascent = scaled.ascent();
    let lh = style.size.max(1.0) * style.line_height.max(0.8);
    let space_w = measure_text_width(font, " ", style.size).max(style.size * 0.25);

    for (li, line) in lines.iter().enumerate() {
        let lx_start = match style.align {
            TextAlign::Left => box_x,
            TextAlign::Center => box_x + (box_w - line.width) * 0.5,
            TextAlign::Right => box_x + (box_w - line.width),
        };
        let baseline_y = box_y + ascent + li as f32 * lh;

        // Shadow pass
        if let Some(sc) = style.shadow_color {
            let mut pen = lx_start + style.shadow_offset[0];
            for (wi, (word, _)) in line.words.iter().enumerate() {
                if wi > 0 {
                    pen += space_w;
                }
                draw_glyph_pass(
                    pixmap,
                    font,
                    word,
                    pen,
                    baseline_y + style.shadow_offset[1],
                    style.size,
                    sc,
                    style.bold,
                );
                pen += measure_text_width(font, word, style.size);
            }
        }

        // Outline pass (8-direction crisp ring)
        if let Some(oc) = style.outline_color
            && style.outline_px > 0.25
        {
            let r = style.outline_px.clamp(0.5, 6.0);
            let offsets = [
                (-r, 0.0),
                (r, 0.0),
                (0.0, -r),
                (0.0, r),
                (-r * 0.7, -r * 0.7),
                (r * 0.7, -r * 0.7),
                (-r * 0.7, r * 0.7),
                (r * 0.7, r * 0.7),
            ];
            for (ox, oy) in offsets {
                let mut pen = lx_start + ox;
                for (wi, (word, _)) in line.words.iter().enumerate() {
                    if wi > 0 {
                        pen += space_w;
                    }
                    draw_glyph_pass(
                        pixmap,
                        font,
                        word,
                        pen,
                        baseline_y + oy,
                        style.size,
                        oc,
                        style.bold,
                    );
                    pen += measure_text_width(font, word, style.size);
                }
            }
        }

        // Foreground pass (with optional karaoke word highlight)
        let mut pen = lx_start;
        for (wi, (word, widx)) in line.words.iter().enumerate() {
            if wi > 0 {
                pen += space_w;
            }
            let c = if widx.is_some() && *widx == style.highlight_word {
                style.highlight_color
            } else {
                style.color
            };
            draw_glyph_pass(
                pixmap, font, word, pen, baseline_y, style.size, c, style.bold,
            );
            pen += measure_text_width(font, word, style.size);
        }
    }
}
