//! `taffy`-backed flexbox/grid 2D overlay tree and `tiny-skia` rasterizer.

use anyhow::Result;
use taffy::prelude::*;
use tiny_skia::{Paint, PathBuilder, Pixmap, PixmapPaint, Transform};

use crate::assets::AssetRegistry;

use super::OverlayAssets;
use super::subtitles::SubtitleTrack;
use super::svg::build_rounded_rect;
use super::text::{TextAlign, TextStyle, draw_text_in_box, measure_wrapped};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SubtitleStyleMode {
    #[default]
    Line,
    Karaoke,
    Box,
}

#[derive(Clone, Debug)]
pub struct PanelStyle {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub w: Option<f32>,
    pub h: Option<f32>,
    pub pad: f32,
    pub gap: f32,
    pub row: bool,
    pub bg: Option<[u8; 4]>,
    pub border: Option<[u8; 4]>,
    pub border_width: f32,
    pub radius: f32,
    pub align: Align,
    pub justify: Justify,
}

impl Default for PanelStyle {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            w: None,
            h: None,
            pad: 0.0,
            gap: 8.0,
            row: false,
            bg: None,
            border: None,
            border_width: 0.0,
            radius: 0.0,
            align: Align::Start,
            justify: Justify::Start,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BarChartItem {
    pub label: String,
    pub value: f32,
    pub color: [u8; 4],
}

#[derive(Clone, Debug)]
pub enum OverlayNode {
    Panel {
        style: PanelStyle,
        children: Vec<OverlayNode>,
    },
    Text {
        content: String,
        font: Option<String>,
        style: TextStyle,
        x: Option<f32>,
        y: Option<f32>,
        w: Option<f32>,
    },
    Svg {
        source: String,
        x: Option<f32>,
        y: Option<f32>,
        w: f32,
        h: f32,
        tint: Option<[u8; 4]>,
    },
    Image {
        path: String,
        x: Option<f32>,
        y: Option<f32>,
        w: f32,
        h: f32,
        opacity: f32,
    },
    Video {
        path: String,
        x: Option<f32>,
        y: Option<f32>,
        w: f32,
        h: f32,
        time_override: Option<f64>,
        trim_start_sec: f64,
        duration_sec: Option<f64>,
        loop_clip: bool,
        playback_rate: f64,
        fit_cover: bool,
        fit_stretch: bool,
        radius: f32,
        opacity: f32,
    },
    Subtitles {
        path: String,
        font: Option<String>,
        size: f32,
        y_ratio: f32,
        color: [u8; 4],
        active_color: [u8; 4],
        bg_color: Option<[u8; 4]>,
        mode: SubtitleStyleMode,
    },
    Progress {
        value: f32,
        x: Option<f32>,
        y: Option<f32>,
        w: f32,
        h: f32,
        fg: [u8; 4],
        bg: [u8; 4],
        radius: f32,
    },
    BarChart {
        items: Vec<BarChartItem>,
        x: Option<f32>,
        y: Option<f32>,
        w: f32,
        h: f32,
        font: Option<String>,
        label_color: [u8; 4],
    },
    Callout {
        label: String,
        target: [f32; 2],
        label_pos: [f32; 2],
        color: [u8; 4],
        bg: [u8; 4],
        font: Option<String>,
        size: f32,
    },
}

#[derive(Clone, Debug, Default)]
pub struct OverlayDoc {
    pub nodes: Vec<OverlayNode>,
}

impl OverlayDoc {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

fn to_align(a: Align) -> Option<AlignItems> {
    match a {
        Align::Start => Some(AlignItems::FLEX_START),
        Align::Center => Some(AlignItems::CENTER),
        Align::End => Some(AlignItems::FLEX_END),
        Align::Stretch => Some(AlignItems::STRETCH),
    }
}

fn to_justify(j: Justify) -> Option<JustifyContent> {
    match j {
        Justify::Start => Some(JustifyContent::FLEX_START),
        Justify::Center => Some(JustifyContent::CENTER),
        Justify::End => Some(JustifyContent::FLEX_END),
        Justify::SpaceBetween => Some(JustifyContent::SPACE_BETWEEN),
        Justify::SpaceAround => Some(JustifyContent::SPACE_AROUND),
    }
}

fn build_taffy_node(
    tree: &mut TaffyTree<usize>,
    node: &OverlayNode,
    nodes_flat: &mut Vec<OverlayNode>,
    assets: &mut OverlayAssets,
    registry: &AssetRegistry,
    viewport_w: f32,
) -> Result<NodeId> {
    let idx = nodes_flat.len();
    nodes_flat.push(node.clone());
    match node {
        OverlayNode::Panel { style, children } => {
            let mut child_ids = Vec::with_capacity(children.len());
            for ch in children {
                child_ids.push(build_taffy_node(
                    tree, ch, nodes_flat, assets, registry, viewport_w,
                )?);
            }
            let t_style = Style {
                display: Display::Flex,
                flex_direction: if style.row {
                    FlexDirection::Row
                } else {
                    FlexDirection::Column
                },
                position: if style.x.is_some() || style.y.is_some() {
                    Position::Absolute
                } else {
                    Position::Relative
                },
                inset: Rect {
                    left: style
                        .x
                        .map(LengthPercentageAuto::length)
                        .unwrap_or(LengthPercentageAuto::auto()),
                    top: style
                        .y
                        .map(LengthPercentageAuto::length)
                        .unwrap_or(LengthPercentageAuto::auto()),
                    right: LengthPercentageAuto::auto(),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: style.w.map(Dimension::length).unwrap_or(Dimension::auto()),
                    height: style.h.map(Dimension::length).unwrap_or(Dimension::auto()),
                },
                padding: Rect {
                    left: LengthPercentage::length(style.pad),
                    right: LengthPercentage::length(style.pad),
                    top: LengthPercentage::length(style.pad),
                    bottom: LengthPercentage::length(style.pad),
                },
                gap: Size {
                    width: LengthPercentage::length(style.gap),
                    height: LengthPercentage::length(style.gap),
                },
                align_items: to_align(style.align),
                justify_content: to_justify(style.justify),
                ..Style::default()
            };
            let id = tree.new_with_children(t_style, &child_ids)?;
            tree.set_node_context(id, Some(idx))?;
            Ok(id)
        }
        OverlayNode::Text {
            content,
            font,
            style,
            x,
            y,
            w,
        } => {
            let mut meas_style = style.clone();
            if meas_style.max_width.is_none() {
                meas_style.max_width = (*w).or(Some(viewport_w * 0.9));
            }
            let (mw, mh) = match assets.font(font.as_deref(), Some(registry)) {
                Ok(f) => measure_wrapped(&f, content, &meas_style),
                Err(_) => (0.0, 0.0),
            };
            let t_style = Style {
                position: if x.is_some() || y.is_some() {
                    Position::Absolute
                } else {
                    Position::Relative
                },
                inset: Rect {
                    left: x
                        .map(LengthPercentageAuto::length)
                        .unwrap_or(LengthPercentageAuto::auto()),
                    top: y
                        .map(LengthPercentageAuto::length)
                        .unwrap_or(LengthPercentageAuto::auto()),
                    right: LengthPercentageAuto::auto(),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: Dimension::length(w.unwrap_or(mw)),
                    height: Dimension::length(mh),
                },
                ..Style::default()
            };
            Ok(tree.new_leaf_with_context(t_style, idx)?)
        }
        OverlayNode::Svg { x, y, w, h, .. }
        | OverlayNode::Image { x, y, w, h, .. }
        | OverlayNode::Video { x, y, w, h, .. }
        | OverlayNode::Progress { x, y, w, h, .. }
        | OverlayNode::BarChart { x, y, w, h, .. } => {
            let t_style = Style {
                position: if x.is_some() || y.is_some() {
                    Position::Absolute
                } else {
                    Position::Relative
                },
                inset: Rect {
                    left: x
                        .map(LengthPercentageAuto::length)
                        .unwrap_or(LengthPercentageAuto::auto()),
                    top: y
                        .map(LengthPercentageAuto::length)
                        .unwrap_or(LengthPercentageAuto::auto()),
                    right: LengthPercentageAuto::auto(),
                    bottom: LengthPercentageAuto::auto(),
                },
                size: Size {
                    width: Dimension::length(*w),
                    height: Dimension::length(*h),
                },
                ..Style::default()
            };
            Ok(tree.new_leaf_with_context(t_style, idx)?)
        }
        OverlayNode::Subtitles { .. } | OverlayNode::Callout { .. } => {
            let t_style = Style {
                position: Position::Absolute,
                size: Size {
                    width: Dimension::length(0.0),
                    height: Dimension::length(0.0),
                },
                ..Style::default()
            };
            Ok(tree.new_leaf_with_context(t_style, idx)?)
        }
    }
}

fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, radius: f32, color: [u8; 4]) {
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

#[allow(clippy::too_many_arguments)]
fn stroke_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: [u8; 4],
    width: f32,
) {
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

#[allow(clippy::too_many_arguments)]
fn paint_taffy_node(
    tree: &TaffyTree<usize>,
    node_id: NodeId,
    ox: f32,
    oy: f32,
    nodes_flat: &[OverlayNode],
    pixmap: &mut Pixmap,
    assets: &mut OverlayAssets,
    registry: &AssetRegistry,
    time_sec: f64,
) -> Result<()> {
    let layout = tree.layout(node_id)?;
    let x = ox + layout.location.x;
    let y = oy + layout.location.y;
    let w = layout.size.width;
    let h = layout.size.height;

    if let Some(&idx) = tree.get_node_context(node_id) {
        match &nodes_flat[idx] {
            OverlayNode::Panel { style, .. } => {
                if let Some(bg) = style.bg {
                    fill_rect(pixmap, x, y, w, h, style.radius, bg);
                }
                if let Some(bc) = style.border {
                    stroke_rect(
                        pixmap,
                        x,
                        y,
                        w,
                        h,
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
                    bx,
                    by,
                    mw + pad_x * 2.0,
                    mh + pad_y * 2.0,
                    6.0,
                    *color,
                    1.5,
                );
                draw_text_in_box(pixmap, &f, label, bx + pad_x, by + pad_y, mw, &st);
            }
        }
    }

    for child_id in tree.children(node_id)? {
        paint_taffy_node(
            tree, child_id, x, y, nodes_flat, pixmap, assets, registry, time_sec,
        )?;
    }
    Ok(())
}

pub fn render_overlay_doc(
    doc: &OverlayDoc,
    width: u32,
    height: u32,
    time_sec: f64,
    assets: &mut OverlayAssets,
    registry: &AssetRegistry,
) -> Result<Pixmap> {
    let mut pixmap = Pixmap::new(width.max(1), height.max(1))
        .ok_or_else(|| anyhow::anyhow!("failed to allocate overlay pixmap {width}x{height}"))?;
    if doc.is_empty() {
        return Ok(pixmap);
    }

    let mut tree: TaffyTree<usize> = TaffyTree::new();
    let mut nodes_flat = Vec::new();
    let mut child_ids = Vec::with_capacity(doc.nodes.len());
    for node in &doc.nodes {
        child_ids.push(build_taffy_node(
            &mut tree,
            node,
            &mut nodes_flat,
            assets,
            registry,
            width as f32,
        )?);
    }
    let root = tree.new_with_children(
        Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            size: Size {
                width: Dimension::length(width as f32),
                height: Dimension::length(height as f32),
            },
            ..Style::default()
        },
        &child_ids,
    )?;
    tree.compute_layout(
        root,
        Size {
            width: AvailableSpace::Definite(width as f32),
            height: AvailableSpace::Definite(height as f32),
        },
    )?;
    paint_taffy_node(
        &tree,
        root,
        0.0,
        0.0,
        &nodes_flat,
        &mut pixmap,
        assets,
        registry,
        time_sec,
    )?;
    Ok(pixmap)
}
