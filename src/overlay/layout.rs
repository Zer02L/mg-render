//! `taffy`-backed flexbox/grid 2D overlay tree and `tiny-skia` rasterizer.

use anyhow::Result;
use taffy::prelude::*;
use tiny_skia::Pixmap;

use crate::assets::AssetRegistry;

use super::OverlayAssets;
use super::text::{TextStyle, measure_wrapped};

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

use super::layout_paint::{PaintCtx, paint_taffy_node};
use super::qa::{AuditItem, OverlayQaFinding, audit_layout_items};

fn compute_overlay_layout(
    doc: &OverlayDoc,
    width: u32,
    height: u32,
    assets: &mut OverlayAssets,
    registry: &AssetRegistry,
) -> Result<(TaffyTree<usize>, Vec<OverlayNode>, NodeId)> {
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
    Ok((tree, nodes_flat, root))
}

fn collect_audit_items(
    tree: &TaffyTree<usize>,
    nodes_flat: &[OverlayNode],
    node_id: NodeId,
    offset_x: f32,
    offset_y: f32,
    inherited_bg: Option<[u8; 4]>,
    out: &mut Vec<AuditItem>,
) {
    let Ok(layout) = tree.layout(node_id) else {
        return;
    };
    let x = offset_x + layout.location.x;
    let y = offset_y + layout.location.y;
    let w = layout.size.width;
    let h = layout.size.height;
    let mut child_bg = inherited_bg;

    if let Some(&idx) = tree.get_node_context(node_id)
        && let Some(node) = nodes_flat.get(idx)
    {
        match node {
            OverlayNode::Panel { style, .. } => {
                if let Some(bg) = style.bg
                    && bg[3] >= 120
                {
                    child_bg = Some(bg);
                }
                if style.bg.is_some() || style.border.is_some() {
                    out.push(AuditItem {
                        kind: "panel",
                        text: None,
                        x,
                        y,
                        w,
                        h,
                        fg: None,
                        bg: style.bg,
                        font_size: 0.0,
                    });
                }
            }
            OverlayNode::Text { content, style, .. } => {
                out.push(AuditItem {
                    kind: "text",
                    text: Some(content.clone()),
                    x,
                    y,
                    w,
                    h,
                    fg: Some(style.color),
                    bg: inherited_bg,
                    font_size: style.size,
                });
            }
            _ => {}
        }
    }

    if let Ok(children) = tree.children(node_id) {
        for ch in children {
            collect_audit_items(tree, nodes_flat, ch, x, y, child_bg, out);
        }
    }
}

/// Static layout QA audit over a computed `taffy` overlay tree (no pixel readback).
pub fn audit_overlay_doc(
    doc: &OverlayDoc,
    shot: usize,
    frame: usize,
    width: u32,
    height: u32,
    assets: &mut OverlayAssets,
    registry: &AssetRegistry,
) -> Result<Vec<OverlayQaFinding>> {
    if doc.is_empty() {
        return Ok(Vec::new());
    }
    let (tree, nodes_flat, root) = compute_overlay_layout(doc, width, height, assets, registry)?;
    let mut items = Vec::new();
    collect_audit_items(&tree, &nodes_flat, root, 0.0, 0.0, None, &mut items);
    Ok(audit_layout_items(
        shot,
        frame,
        width as f32,
        height as f32,
        &items,
    ))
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
    let (tree, nodes_flat, root) = compute_overlay_layout(doc, width, height, assets, registry)?;
    let mut ctx = PaintCtx {
        tree: &tree,
        nodes_flat: &nodes_flat,
        pixmap: &mut pixmap,
        assets,
        registry,
        time_sec,
    };
    paint_taffy_node(&mut ctx, root, 0.0, 0.0)?;
    Ok(pixmap)
}
