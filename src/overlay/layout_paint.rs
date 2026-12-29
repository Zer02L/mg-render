//! `tiny-skia` rasterization of laid-out `taffy` overlay nodes.

use anyhow::Result;
use taffy::prelude::*;
use tiny_skia::{Paint, PathBuilder, Pixmap, PixmapPaint, Transform};

use crate::assets::AssetRegistry;

use super::OverlayAssets;
use super::layout::{OverlayNode, SubtitleStyleMode};
use super::subtitles::SubtitleTrack;
use super::svg::build_rounded_rect;
use super::text::{TextAlign, TextStyle, draw_text_in_box, measure_wrapped};

pub(super) struct PaintCtx<'a> {
    pub(super) tree: &'a TaffyTree<usize>,
    pub(super) nodes_flat: &'a [OverlayNode],
    pub(super) pixmap: &'a mut Pixmap,
    pub(super) assets: &'a mut OverlayAssets,
    pub(super) registry: &'a AssetRegistry,
    pub(super) time_sec: f64,
}

pub(super) fn fill_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: [u8; 4],
) {
    if color[3] == 0 {
        return;
    }
    let Some(path) = build_rounded_rect(x, y, w, h, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        tiny_skia::FillRule::Winding,
        Transform::identity(),
        None,
    );
}

pub(super) fn stroke_rect(
    pixmap: &mut Pixmap,
    rect: [f32; 4],
    radius: f32,
    color: [u8; 4],
    width: f32,
) {
    let [x, y, w, h] = rect;
    if color[3] == 0 || width <= 0.0 {
        return;
    }
    let Some(path) = build_rounded_rect(x, y, w, h, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = true;
    let stroke = tiny_skia::Stroke {
        width,
        ..tiny_skia::Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

pub(super) fn paint_taffy_node(
    ctx: &mut PaintCtx<'_>,
    node_id: NodeId,
    ox: f32,
    oy: f32,
) -> Result<()> {
    let tree = ctx.tree;
    let nodes_flat = ctx.nodes_flat;
    let registry = ctx.registry;
    let time_sec = ctx.time_sec;
    let (x, y) = {
        let layout = tree.layout(node_id)?;
        let x = ox + layout.location.x;
        let y = oy + layout.location.y;
        let w = layout.size.width;
        let h = layout.size.height;
        let pixmap = &mut *ctx.pixmap;
        let assets = &mut *ctx.assets;

        if let Some(&idx) = tree.get_node_context(node_id) {
            match &nodes_flat[idx] {
                OverlayNode::Panel { style, .. } => {
                    if let Some(bg) = style.bg {
                        fill_rect(pixmap, x, y, w, h, style.radius, bg);
                    }
                    if let Some(bc) = style.border {
                        stroke_rect(
                            pixmap,
                            [x, y, w, h],
                            style.radius,
                            bc,
                            style.border_width.max(1.0),
                        );
                    }
                }
                OverlayNode::Text {
                    content,
                    font,
                    style,
                    ..
                } => {
                    let f = assets.font(font.as_deref(), Some(registry))?;
                    let mut st = style.clone();
                    if st.max_width.is_none() {
                        st.max_width = Some(w.max(1.0));
                    }
                    draw_text_in_box(pixmap, &f, content, x, y, w, &st);
                }
                OverlayNode::Svg { source, tint, .. } => {
                    let pw = w.max(1.0).round() as u32;
                    let ph = h.max(1.0).round() as u32;
                    let pm = assets.svg(source, pw, ph, *tint, registry)?;
                    pixmap.draw_pixmap(
                        x.round() as i32,
                        y.round() as i32,
                        pm.as_ref().as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
                }
                OverlayNode::Image { path, opacity, .. } => {
                    let pm = assets.image(path, registry)?;
                    let sx = w.max(1.0) / pm.width().max(1) as f32;
                    let sy = h.max(1.0) / pm.height().max(1) as f32;
                    let paint = PixmapPaint {
                        opacity: opacity.clamp(0.0, 1.0),
                        quality: tiny_skia::FilterQuality::Bilinear,
                        ..PixmapPaint::default()
                    };
                    pixmap.draw_pixmap(
                        0,
                        0,
                        pm.as_ref().as_ref(),
                        &paint,
                        Transform::from_row(sx, 0.0, 0.0, sy, x, y),
                        None,
                    );
                }
                OverlayNode::Video {
                    path,
                    time_override,
                    trim_start_sec,
                    duration_sec,
                    loop_clip,
                    playback_rate,
                    fit_cover,
                    fit_stretch,
                    radius,
                    opacity,
                    ..
                } => {
                    let eff_t = time_override.unwrap_or(time_sec);
                    let dst_w = w.max(2.0).round() as u32;
                    let dst_h = h.max(2.0).round() as u32;
                    if let Some(pm) = assets.video_frame(
                        path,
                        eff_t,
                        *trim_start_sec,
                        *duration_sec,
                        *loop_clip,
                        *playback_rate,
                        dst_w,
                        dst_h,
                        registry,
                    )? {
                        let sw = pm.width().max(1) as f32;
                        let sh = pm.height().max(1) as f32;
                        let (sx, sy, ox, oy) = if *fit_stretch {
                            (w / sw, h / sh, x, y)
                        } else {
                            let s = if *fit_cover {
                                (w / sw).max(h / sh)
                            } else {
                                (w / sw).min(h / sh)
                            };
                            (s, s, x + (w - sw * s) * 0.5, y + (h - sh * s) * 0.5)
                        };
                        let paint = PixmapPaint {
                            opacity: opacity.clamp(0.0, 1.0),
                            quality: tiny_skia::FilterQuality::Bilinear,
                            ..PixmapPaint::default()
                        };
                        if let Some(clip_path) = build_rounded_rect(x, y, w, h, radius.max(0.0))
                            && let Some(mut mask) =
                                tiny_skia::Mask::new(pixmap.width(), pixmap.height())
                        {
                            mask.fill_path(
                                &clip_path,
                                tiny_skia::FillRule::Winding,
                                true,
                                Transform::identity(),
                            );
                            pixmap.draw_pixmap(
                                0,
                                0,
                                pm.as_ref().as_ref(),
                                &paint,
                                Transform::from_row(sx, 0.0, 0.0, sy, ox, oy),
                                Some(&mask),
                            );
                        } else {
                            pixmap.draw_pixmap(
                                0,
                                0,
                                pm.as_ref().as_ref(),
                                &paint,
                                Transform::from_row(sx, 0.0, 0.0, sy, ox, oy),
                                None,
                            );
                        }
                    }
                }
                OverlayNode::Subtitles {
                    path,
                    font,
                    size,
                    y_ratio,
                    color,
                    active_color,
                    bg_color,
                    mode,
                } => {
                    let track = assets.subtitles(path, registry)?;
                    if let Some(cue) = track.cue_at(time_sec) {
                        let f = assets.font(font.as_deref(), Some(registry))?;
                        let highlight = match mode {
                            SubtitleStyleMode::Karaoke => {
                                SubtitleTrack::active_word_index(cue, time_sec)
                            }
                            _ => None,
                        };
                        let vw = pixmap.width() as f32;
                        let vh = pixmap.height() as f32;
                        let st = TextStyle {
                            size: *size,
                            color: *color,
                            align: TextAlign::Center,
                            max_width: Some(vw * 0.84),
                            outline_color: Some([0, 0, 0, 220]),
                            outline_px: (*size * 0.07).clamp(1.0, 3.0),
                            shadow_color: Some([0, 0, 0, 160]),
                            shadow_offset: [0.0, 2.0],
                            bold: true,
                            highlight_word: highlight,
                            highlight_color: *active_color,
                            ..TextStyle::default()
                        };
                        let (mw, mh) = measure_wrapped(&f, &cue.text, &st);
                        let box_w = mw.min(vw * 0.88);
                        let bx = (vw - box_w) * 0.5;
                        let by = (vh * y_ratio.clamp(0.05, 0.95) - mh * 0.5)
                            .clamp(8.0, (vh - mh - 8.0).max(8.0));
                        if *mode == SubtitleStyleMode::Box || bg_color.is_some() {
                            let bg = bg_color.unwrap_or([12, 16, 24, 195]);
                            fill_rect(
                                pixmap,
                                bx - 18.0,
                                by - 10.0,
                                box_w + 36.0,
                                mh + 20.0,
                                10.0,
                                bg,
                            );
                        }
                        draw_text_in_box(pixmap, &f, &cue.text, bx, by, box_w, &st);
                    }
                }
                OverlayNode::Progress {
                    value,
                    fg,
                    bg,
                    radius,
                    ..
                } => {
                    fill_rect(pixmap, x, y, w, h, *radius, *bg);
                    let fill_w = w * value.clamp(0.0, 1.0);
                    if fill_w > 0.5 {
                        fill_rect(pixmap, x, y, fill_w, h, *radius, *fg);
                    }
                }
                OverlayNode::BarChart {
                    items,
                    font,
                    label_color,
                    ..
                } => {
                    if !items.is_empty() {
                        let max_v = items
                            .iter()
                            .map(|i| i.value.max(0.0))
                            .fold(0.0001f32, f32::max);
                        let gap = (w * 0.04).clamp(4.0, 18.0);
                        let n = items.len() as f32;
                        let bar_w = ((w - gap * (n - 1.0)) / n).max(2.0);
                        let label_h = (h * 0.18).clamp(16.0, 30.0);
                        let chart_h = (h - label_h).max(4.0);
                        let f = assets.font(font.as_deref(), Some(registry)).ok();
                        for (i, item) in items.iter().enumerate() {
                            let bx = x + i as f32 * (bar_w + gap);
                            let bh = chart_h * (item.value.max(0.0) / max_v).clamp(0.0, 1.0);
                            let by = y + (chart_h - bh);
                            fill_rect(pixmap, bx, by, bar_w, bh, 4.0, item.color);
                            if let Some(ref font_arc) = f {
                                let st = TextStyle {
                                    size: (label_h * 0.65).clamp(10.0, 20.0),
                                    color: *label_color,
                                    align: TextAlign::Center,
                                    max_width: Some(bar_w + gap * 0.5),
                                    ..TextStyle::default()
                                };
                                draw_text_in_box(
                                    pixmap,
                                    font_arc,
                                    &item.label,
                                    bx,
                                    y + chart_h + 4.0,
                                    bar_w,
                                    &st,
                                );
                            }
                        }
                    }
                }
                OverlayNode::Callout {
                    label,
                    target,
                    label_pos,
                    color,
                    bg,
                    font,
                    size,
                } => {
                    // Leader line
                    let mut pb = PathBuilder::new();
                    pb.move_to(target[0], target[1]);
                    pb.line_to(label_pos[0], label_pos[1]);
                    if let Some(line) = pb.finish() {
                        let mut paint = Paint::default();
                        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
                        paint.anti_alias = true;
                        let stroke = tiny_skia::Stroke {
                            width: 2.0,
                            ..tiny_skia::Stroke::default()
                        };
                        pixmap.stroke_path(&line, &paint, &stroke, Transform::identity(), None);
                    }
                    if let Some(dot) = PathBuilder::from_circle(target[0], target[1], 5.0) {
                        let mut paint = Paint::default();
                        paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
                        paint.anti_alias = true;
                        pixmap.fill_path(
                            &dot,
                            &paint,
                            tiny_skia::FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                    let f = assets.font(font.as_deref(), Some(registry))?;
                    let st = TextStyle {
                        size: *size,
                        color: [255, 255, 255, 255],
                        align: TextAlign::Center,
                        bold: true,
                        ..TextStyle::default()
                    };
                    let (mw, mh) = measure_wrapped(&f, label, &st);
                    let pad_x = 12.0;
                    let pad_y = 6.0;
                    let bx = label_pos[0] - mw * 0.5 - pad_x;
                    let by = label_pos[1] - mh * 0.5 - pad_y;
                    fill_rect(pixmap, bx, by, mw + pad_x * 2.0, mh + pad_y * 2.0, 6.0, *bg);
                    stroke_rect(
                        pixmap,
                        [bx, by, mw + pad_x * 2.0, mh + pad_y * 2.0],
                        6.0,
                        *color,
                        1.5,
                    );
                    draw_text_in_box(pixmap, &f, label, bx + pad_x, by + pad_y, mw, &st);
                }
            }
        }

        (x, y)
    };

    for child_id in ctx.tree.children(node_id)? {
        paint_taffy_node(ctx, child_id, x, y)?;
    }
    Ok(())
}
