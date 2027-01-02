//! Zero-cost static 2D overlay QA checks (safe-area, text overlap, WCAG contrast)
//! executed only during `mg-render validate` (zero impact on hot `render` path).

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverlayQaFinding {
    pub severity: String,
    pub code: String,
    pub shot: usize,
    pub frame: usize,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contrast_ratio: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct AuditItem {
    pub(crate) kind: &'static str,
    pub(crate) text: Option<String>,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) w: f32,
    pub(crate) h: f32,
    pub(crate) fg: Option<[u8; 4]>,
    pub(crate) bg: Option<[u8; 4]>,
    pub(crate) font_size: f32,
}

const MAX_QA_FINDINGS: usize = 64;

fn srgb_to_linear(c: u8) -> f32 {
    let s = c as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.1 relative luminance for an sRGB color.
pub fn relative_luminance(rgb: [u8; 3]) -> f32 {
    0.2126 * srgb_to_linear(rgb[0])
        + 0.7152 * srgb_to_linear(rgb[1])
        + 0.0722 * srgb_to_linear(rgb[2])
}

/// WCAG 2.1 contrast ratio (`1.0..=21.0`).
pub fn wcag_contrast_ratio(fg: [u8; 3], bg: [u8; 3]) -> f32 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Suggest a high-contrast hex text color (`#f8fafc` or `#111827`) for a background.
pub fn suggest_contrast_color(bg: [u8; 3]) -> String {
    let light = [0xf8, 0xfa, 0xfc];
    let dark = [0x11, 0x18, 0x27];
    if wcag_contrast_ratio(light, bg) >= wcag_contrast_ratio(dark, bg) {
        "#f8fafc".to_string()
    } else {
        "#111827".to_string()
    }
}

fn short_label(text: Option<&str>) -> String {
    let s = text.unwrap_or("").trim();
    if s.is_empty() {
        return "(empty)".to_string();
    }
    let truncated: String = s.chars().take(28).collect();
    if s.chars().count() > 28 {
        format!("{truncated}...")
    } else {
        truncated
    }
}

fn rect_overlap_ratio(a: &AuditItem, b: &AuditItem) -> f32 {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    if x1 <= x0 || y1 <= y0 {
        return 0.0;
    }
    let inter = (x1 - x0) * (y1 - y0);
    let min_area = (a.w * a.h).min(b.w * b.h).max(1.0);
    inter / min_area
}

pub(crate) fn audit_layout_items(
    shot: usize,
    frame: usize,
    viewport_w: f32,
    viewport_h: f32,
    items: &[AuditItem],
) -> Vec<OverlayQaFinding> {
    let mut findings = Vec::new();
    let title_x0 = viewport_w * 0.10 - 2.0;
    let title_x1 = viewport_w * 0.90 + 2.0;
    let title_y0 = viewport_h * 0.10 - 2.0;
    let title_y1 = viewport_h * 0.90 + 2.0;

    let act_x0 = viewport_w * 0.05 - 2.0;
    let act_x1 = viewport_w * 0.95 + 2.0;
    let act_y0 = viewport_h * 0.05 - 2.0;
    let act_y1 = viewport_h * 0.95 + 2.0;

    let mut text_items = Vec::new();

    for it in items {
        if findings.len() >= MAX_QA_FINDINGS {
            break;
        }
        if it.w <= 0.5 || it.h <= 0.5 {
            continue;
        }
        let x1 = it.x + it.w;
        let y1 = it.y + it.h;
        match it.kind {
            "text" => {
                if let Some(fg) = it.fg
                    && fg[3] < 20
                {
                    continue;
                }
                text_items.push(it);
                if it.x < title_x0 || x1 > title_x1 || it.y < title_y0 || y1 > title_y1 {
                    findings.push(OverlayQaFinding {
                        severity: "warn".to_string(),
                        code: "outside_title_safe".to_string(),
                        shot,
                        frame,
                        message: format!(
                            "text '{}' ({:.0},{:.0}..{:.0},{:.0}) extends outside 80% title-safe zone ({:.0}x{:.0})",
                            short_label(it.text.as_deref()),
                            it.x,
                            it.y,
                            x1,
                            y1,
                            viewport_w,
                            viewport_h
                        ),
                        contrast_ratio: None,
                        suggested_color: None,
                        fix: Some("Increase padding/margin by >= 10% of frame size or scale layout with ui:scale().".to_string()),
                    });
                }
                if let (Some(fg), Some(bg)) = (it.fg, it.bg)
                    && fg[3] >= 128
                    && bg[3] >= 180
                {
                    let ratio = wcag_contrast_ratio([fg[0], fg[1], fg[2]], [bg[0], bg[1], bg[2]]);
                    let threshold = if it.font_size >= 24.0 { 3.0 } else { 4.5 };
                    if ratio < threshold {
                        let suggested = suggest_contrast_color([bg[0], bg[1], bg[2]]);
                        let fix = format!(
                            "Change text color to {suggested} (or darken/lighten the panel background) to reach WCAG {threshold:.1}:1."
                        );
                        findings.push(OverlayQaFinding {
                            severity: "warn".to_string(),
                            code: "low_contrast".to_string(),
                            shot,
                            frame,
                            message: format!(
                                "text '{}' contrast {:.2}:1 is below WCAG {:.1}:1 (size {:.0}px)",
                                short_label(it.text.as_deref()),
                                ratio,
                                threshold,
                                it.font_size
                            ),
                            contrast_ratio: Some((ratio * 100.0).round() / 100.0),
                            suggested_color: Some(suggested),
                            fix: Some(fix),
                        });
                    }
                }
            }
            "panel" if it.x < act_x0 || x1 > act_x1 || it.y < act_y0 || y1 > act_y1 => {
                findings.push(OverlayQaFinding {
                    severity: "info".to_string(),
                    code: "outside_action_safe".to_string(),
                    shot,
                    frame,
                    message: format!(
                        "panel ({:.0},{:.0}..{:.0},{:.0}) extends outside 90% action-safe zone",
                        it.x, it.y, x1, y1
                    ),
                    contrast_ratio: None,
                    suggested_color: None,
                    fix: Some("Keep panels within 5%..95% of frame bounds so players/TV overscan do not crop them.".to_string()),
                });
            }
            _ => {}
        }
    }

    for i in 0..text_items.len() {
        for j in (i + 1)..text_items.len() {
            if findings.len() >= MAX_QA_FINDINGS {
                break;
            }
            let ratio = rect_overlap_ratio(text_items[i], text_items[j]);
            if ratio > 0.04 {
                findings.push(OverlayQaFinding {
                    severity: "warn".to_string(),
                    code: "text_overlap".to_string(),
                    shot,
                    frame,
                    message: format!(
                        "texts '{}' and '{}' overlap ({:.0}%)",
                        short_label(text_items[i].text.as_deref()),
                        short_label(text_items[j].text.as_deref()),
                        ratio * 100.0
                    ),
                    contrast_ratio: None,
                    suggested_color: None,
                    fix: Some("Stack text blocks in a flex column/row, adjust position, or shorten copy so bboxes do not intersect.".to_string()),
                });
            }
        }
    }
    findings
}

pub fn dedup_overlay_findings(findings: &mut Vec<OverlayQaFinding>) {
    let mut seen = std::collections::HashSet::new();
    findings.retain(|f| seen.insert((f.shot, f.code.clone(), f.message.clone())));
    findings.truncate(MAX_QA_FINDINGS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wcag_and_suggested_color_work() {
        let bw = wcag_contrast_ratio([255, 255, 255], [0, 0, 0]);
        assert!(bw > 20.9);
        assert_eq!(suggest_contrast_color([15, 23, 42]), "#f8fafc");
        assert_eq!(suggest_contrast_color([245, 245, 245]), "#111827");
    }

    #[test]
    fn detects_title_safe_overlap_and_low_contrast() {
        let items = vec![
            AuditItem {
                kind: "text",
                text: Some("Edge title".into()),
                x: 10.0,
                y: 20.0,
                w: 300.0,
                h: 40.0,
                fg: Some([120, 120, 120, 255]),
                bg: Some([100, 100, 100, 255]),
                font_size: 20.0,
            },
            AuditItem {
                kind: "text",
                text: Some("Overlapping".into()),
                x: 40.0,
                y: 25.0,
                w: 220.0,
                h: 35.0,
                fg: Some([255, 255, 255, 255]),
                bg: Some([0, 0, 0, 255]),
                font_size: 20.0,
            },
        ];
        let out = audit_layout_items(1, 0, 1920.0, 1080.0, &items);
        let codes: Vec<&str> = out.iter().map(|f| f.code.as_str()).collect();
        assert!(codes.contains(&"outside_title_safe"));
        assert!(codes.contains(&"low_contrast"));
        assert!(codes.contains(&"text_overlap"));
        let low = out.iter().find(|f| f.code == "low_contrast").unwrap();
        assert!(low.suggested_color.is_some());
        assert!(out.iter().all(|f| f.fix.is_some()));
    }
}
