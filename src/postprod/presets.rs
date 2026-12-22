/// Single fragment shader pass belonging to a built-in `postprod` preset.
#[derive(Copy, Clone, Debug)]
pub struct PresetPass {
    pub file_name: &'static str,
    pub wgsl: &'static str,
    pub scale_div: u32,
}

/// Curated, self-contained `postprod` WGSL preset inspired by the concise recipe format
/// (`signature`, `optics`, `risk`, `check`, `bypass`).
#[derive(Copy, Clone, Debug)]
pub struct PostPreset {
    pub name: &'static str,
    pub category: &'static str,
    pub signature: &'static str,
    pub optics: &'static str,
    pub risk: &'static str,
    pub check: &'static str,
    pub bypass: &'static str,
    pub params_doc: &'static [&'static str],
    pub default_params_json: &'static str,
    pub tags: &'static [&'static str],
    pub consumes_mask: bool,
    pub passes: &'static [PresetPass],
}

const PRINT_HALO_H: &str = include_str!("../shader/presets/print_halo_h.wgsl");
const PRINT_HALO_V: &str = include_str!("../shader/presets/print_halo_v.wgsl");
const PRINT_FINISH: &str = include_str!("../shader/presets/print_finish.wgsl");
const CINEMATIC_GRADE: &str = include_str!("../shader/presets/cinematic_grade.wgsl");
const BLOOM_H: &str = include_str!("../shader/presets/bloom_h.wgsl");
const BLOOM_V: &str = include_str!("../shader/presets/bloom_v.wgsl");
const BLOOM_COMPOSITE: &str = include_str!("../shader/presets/bloom_composite.wgsl");
const ANAMORPHIC_H: &str = include_str!("../shader/presets/anamorphic_h.wgsl");
const ANAMORPHIC_H2: &str = include_str!("../shader/presets/anamorphic_h2.wgsl");
const ANAMORPHIC_COMPOSITE: &str = include_str!("../shader/presets/anamorphic_composite.wgsl");
const NEON_NIGHT_COMPOSITE: &str = include_str!("../shader/presets/neon_night_composite.wgsl");
const NOIR_SILVER: &str = include_str!("../shader/presets/noir_silver.wgsl");
const RISOGRAPH: &str = include_str!("../shader/presets/risograph.wgsl");
const WOODBLOCK_INK: &str = include_str!("../shader/presets/woodblock_ink.wgsl");
const PASTEL_MATTE: &str = include_str!("../shader/presets/pastel_matte.wgsl");
const CRT_SCANLINES: &str = include_str!("../shader/presets/crt_scanlines.wgsl");
const CHROMATIC_LENS: &str = include_str!("../shader/presets/chromatic_lens.wgsl");
const FOG_HAZE: &str = include_str!("../shader/presets/fog_haze.wgsl");
const RECOLOR_BLOOM_H: &str = include_str!("../shader/presets/recolor_bloom_h.wgsl");
const RECOLOR_BLOOM_V: &str = include_str!("../shader/presets/recolor_bloom_v.wgsl");
const RECOLOR_COMPOSITE: &str = include_str!("../shader/presets/recolor_composite.wgsl");

static BUILTIN_PRESETS: &[PostPreset] = &[
    PostPreset {
        name: "film-print",
        category: "film",
        signature: "Optical print finish with warm highlight halation, paper black lift, soft rolloff, and animated film grain.",
        optics: "Separable 9-tap linear highlight bloom composited onto orig_tex with warm tint, soft shoulder rolloff, lifted blacks, vignette, midtone grain, and optional frame fades.",
        risk: "Halation or lifted paper black can wash out silhouette contrast or hide foot-to-ground contact shadows in dark scenes.",
        check: "Compare a bright edge and a grounded shadow against the ungraded input with `mg-render diff` across a short moving segment.",
        bypass: "Unprocessed input frame (dry render before postprod).",
        params_doc: &[
            "params0 = [exposure_stops, contrast, saturation, halation]",
            "params1 = [grain_amount, paper_black, warmth, vignette]",
            "params2 = [fade_in_frames, fade_out_frames, halo_threshold, halo_radius]",
        ],
        default_params_json: r#"{
  "params0": [0.0, 1.06, 1.04, 0.28],
  "params1": [0.032, 0.015, 0.12, 0.32],
  "params2": [0.0, 0.0, 0.42, 2.2]
}"#,
        tags: &["film", "print", "halation", "grain", "rolloff", "cinema"],
        consumes_mask: false,
        passes: &[
            PresetPass {
                file_name: "print_halo_h.wgsl",
                wgsl: PRINT_HALO_H,
                scale_div: 2,
            },
            PresetPass {
                file_name: "print_halo_v.wgsl",
                wgsl: PRINT_HALO_V,
                scale_div: 2,
            },
            PresetPass {
                file_name: "print_finish.wgsl",
                wgsl: PRINT_FINISH,
                scale_div: 1,
            },
        ],
    },
    PostPreset {
        name: "cinematic-grade",
        category: "film",
        signature: "Clean linear filmic grade with subtle cool shadows, warm highlights, and soft shoulder compression.",
        optics: "Single-pass linear exposure, mid-pivot contrast, shadow/highlight split tint masks, rolloff curve, and smooth radial vignette.",
        risk: "Aggressive contrast or saturation can crush shadow detail or shift semantic colors away from lookdev intent.",
        check: "Inspect midtone skin/hero tones and deep shadows on the darkest and brightest shots.",
        bypass: "Unprocessed input frame.",
        params_doc: &[
            "params0 = [exposure_stops, contrast, saturation, vignette]",
            "params1 = [shadow_cool, highlight_warm, rolloff, unused]",
        ],
        default_params_json: r#"{
  "params0": [0.0, 1.1, 1.1, 0.34],
  "params1": [0.14, 0.12, 0.25, 0.0]
}"#,
        tags: &["grade", "color", "split-tone", "filmic", "vignette"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "cinematic_grade.wgsl",
            wgsl: CINEMATIC_GRADE,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "bloom",
        category: "lighting",
        signature: "Soft linear glow blooming outward from highlights above a configurable luminance threshold.",
        optics: "Thresholded bright pass with smooth knee followed by separable 9-tap horizontal and vertical Gaussian blurs added back onto orig_tex.",
        risk: "Low threshold or high intensity floods sky and light-colored walls, erasing edges and depth cues.",
        check: "Confirm only intended emissive or sunlit highlights bloom while matte surfaces stay crisp.",
        bypass: "Unprocessed input frame (or params0.x = 0.0).",
        params_doc: &["params0 = [intensity, threshold, radius, knee]"],
        default_params_json: r#"{
  "params0": [0.85, 0.45, 2.0, 0.25]
}"#,
        tags: &["bloom", "glow", "highlights", "lighting", "soft"],
        consumes_mask: false,
        passes: &[
            PresetPass {
                file_name: "bloom_h.wgsl",
                wgsl: BLOOM_H,
                scale_div: 2,
            },
            PresetPass {
                file_name: "bloom_v.wgsl",
                wgsl: BLOOM_V,
                scale_div: 2,
            },
            PresetPass {
                file_name: "bloom_composite.wgsl",
                wgsl: BLOOM_COMPOSITE,
                scale_div: 1,
            },
        ],
    },
    PostPreset {
        name: "anamorphic-flare",
        category: "lighting",
        signature: "Cool cyan-blue horizontal streak flares radiating from bright specular highlights.",
        optics: "Two cascaded wide horizontal 9-tap blur passes on thresholded linear highlights tinted toward cyan-blue and added to orig_tex.",
        risk: "Bright skies or horizontal white walls trigger continuous banding streaks across the whole frame.",
        check: "Scrub through pans and cuts to ensure streaks pulse naturally with point highlights rather than turning the horizon milky.",
        bypass: "Unprocessed input frame.",
        params_doc: &["params0 = [intensity, threshold, streak_span, cool_tint]"],
        default_params_json: r#"{
  "params0": [1.15, 0.55, 6.0, 0.78]
}"#,
        tags: &["anamorphic", "flare", "streak", "sci-fi", "optics", "cyan"],
        consumes_mask: false,
        passes: &[
            PresetPass {
                file_name: "anamorphic_h.wgsl",
                wgsl: ANAMORPHIC_H,
                scale_div: 2,
            },
            PresetPass {
                file_name: "anamorphic_h2.wgsl",
                wgsl: ANAMORPHIC_H2,
                scale_div: 2,
            },
            PresetPass {
                file_name: "anamorphic_composite.wgsl",
                wgsl: ANAMORPHIC_COMPOSITE,
                scale_div: 1,
            },
        ],
    },
    PostPreset {
        name: "neon-night",
        category: "lighting",
        signature: "Moody night look pairing teal shadows, warm-magenta highlights, blooming signage, and subtle edge split.",
        optics: "Separable highlight bloom composited with shadow/highlight tint curves, mild radial RGB split, shoulder rolloff, and deeper vignette.",
        risk: "Heavy glow plus edge split blurs distant framing landmarks and darkens shadow actors beyond readability.",
        check: "Verify foreground silhouette separation and shadow legibility at `--draft` motion speed.",
        bypass: "Unprocessed input frame.",
        params_doc: &[
            "params0 = [glow_intensity, threshold, radius, edge_split]",
            "params1 = [shadow_teal, highlight_warmth, exposure_stops, vignette]",
        ],
        default_params_json: r#"{
  "params0": [1.05, 0.42, 2.2, 1.5],
  "params1": [0.35, 0.25, -0.1, 0.42]
}"#,
        tags: &["neon", "night", "cyberpunk", "teal", "glow", "bloom"],
        consumes_mask: false,
        passes: &[
            PresetPass {
                file_name: "bloom_h.wgsl",
                wgsl: BLOOM_H,
                scale_div: 2,
            },
            PresetPass {
                file_name: "bloom_v.wgsl",
                wgsl: BLOOM_V,
                scale_div: 2,
            },
            PresetPass {
                file_name: "neon_night_composite.wgsl",
                wgsl: NEON_NIGHT_COMPOSITE,
                scale_div: 1,
            },
        ],
    },
    PostPreset {
        name: "noir-silver",
        category: "film",
        signature: "High-contrast silver-gelatin monochrome with crushed blacks, cool selenium toning, and animated grain.",
        optics: "Red-weighted luminance conversion, black crush, linear mid-pivot contrast, rolloff, vignette, deterministic grain, and subtle selenium tint.",
        risk: "Crushed blacks merge dark actors with dark architecture when silhouettes overlap.",
        check: "Inspect rim separation and shadow readability across every cut in `cuts.png`.",
        bypass: "Unprocessed color frame.",
        params_doc: &[
            "params0 = [contrast, black_crush, grain_amount, vignette]",
            "params1 = [selenium_tint, exposure_stops, unused, unused]",
        ],
        default_params_json: r#"{
  "params0": [1.38, 0.04, 0.045, 0.48],
  "params1": [0.16, 0.0, 0.0, 0.0]
}"#,
        tags: &["noir", "bw", "monochrome", "silver", "grain", "contrast"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "noir_silver.wgsl",
            wgsl: NOIR_SILVER,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "risograph",
        category: "stylized",
        signature: "Two-ink indigo and vermilion halftone print with slight plate misregistration on warm paper.",
        optics: "Screen-space rotated dot matrices driven by cool/warm luminance masks over an off-white paper base with offset vermilion sampling.",
        risk: "Coarse dot scale or large misregistration obscures small moving props and breaks fine silhouette edges.",
        check: "Check small foreground subjects in motion for moire shimmer and dot-grid crawling.",
        bypass: "Unprocessed input frame.",
        params_doc: &["params0 = [dot_scale_px, misregister_px, contrast, paper_grain]"],
        default_params_json: r#"{
  "params0": [5.5, 2.2, 1.22, 0.035]
}"#,
        tags: &[
            "risograph",
            "halftone",
            "print",
            "dots",
            "stylized",
            "duotone",
        ],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "risograph.wgsl",
            wgsl: RISOGRAPH,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "woodblock-ink",
        category: "stylized",
        signature: "Graphic woodblock print look combining crisp Sobel ink contours with quantized linear tonal bands.",
        optics: "3x3 luminance Sobel gradient mapped to dark ink strokes over posterized linear tones, warm handmade paper tint, and directional fiber grain.",
        risk: "Hard quantization flickers across slow lighting gradients and low edge thresholds clutter noisy backgrounds.",
        check: "Step through consecutive frames of a smooth camera pan to inspect edge stability and banding crawl.",
        bypass: "Unprocessed input frame.",
        params_doc: &["params0 = [edge_strength, edge_threshold, quant_levels, paper_grain]"],
        default_params_json: r#"{
  "params0": [1.0, 0.14, 5.0, 0.032]
}"#,
        tags: &["woodblock", "ink", "engraving", "sobel", "cel", "stylized"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "woodblock_ink.wgsl",
            wgsl: WOODBLOCK_INK,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "pastel-matte",
        category: "stylized",
        signature: "Soft editorial pastel palette with lifted matte blacks, warm desaturation, and subtle paper tooth.",
        optics: "Partial desaturation, warm balance shift, gentle shoulder compression, raised black floor, and static dual-axis fiber grain.",
        risk: "Excessive black lift flattens depth contrast between foreground subjects and backdrop.",
        check: "Verify that figure-ground separation remains clear on the widest establishing shot.",
        bypass: "Unprocessed input frame.",
        params_doc: &["params0 = [black_lift, desaturation, warmth, tooth_amount]"],
        default_params_json: r#"{
  "params0": [0.075, 0.28, 0.14, 0.024]
}"#,
        tags: &["pastel", "matte", "editorial", "soft", "paper", "warm"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "pastel_matte.wgsl",
            wgsl: PASTEL_MATTE,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "crt-scanlines",
        category: "optics",
        signature: "Retro CRT monitor look with gentle barrel curvature, horizontal scanlines, and subpixel color fringing.",
        optics: "Uniform-flow barrel-warped UV sampling with horizontal RGB shift, sinusoidal scanlines, triad mask attenuation, and out-of-bounds black masking.",
        risk: "Scanlines alias into strong moire bands at downscaled viewing sizes or heavy zoom.",
        check: "Inspect the final target resolution (not only downscaled thumbnails) for moire and cropped corner framing.",
        bypass: "Unprocessed input frame.",
        params_doc: &["params0 = [curvature, scanline_strength, subpixel_px, vignette]"],
        default_params_json: r#"{
  "params0": [0.14, 0.28, 1.1, 0.38]
}"#,
        tags: &["crt", "vhs", "scanlines", "retro", "monitor", "tv"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "crt_scanlines.wgsl",
            wgsl: CRT_SCANLINES,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "chromatic-lens",
        category: "optics",
        signature: "Vintage wide-lens character with radial chromatic fringing, soft corners, and mild vignette.",
        optics: "Distance-squared lateral R/B offset, radial two-tap edge softening blended near corners, and smooth vignette.",
        risk: "High aberration smears high-contrast edges and weakens control-pass alignment if fed back to video models.",
        check: "Check center-frame sharpness vs corner edges against the bypass still.",
        bypass: "Unprocessed input frame.",
        params_doc: &["params0 = [aberration_px, corner_blur, vignette, unused]"],
        default_params_json: r#"{
  "params0": [3.2, 0.45, 0.28, 0.0]
}"#,
        tags: &["chromatic", "lens", "aberration", "vintage", "optics"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "chromatic_lens.wgsl",
            wgsl: CHROMATIC_LENS,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "fog-haze",
        category: "atmosphere",
        signature: "Screen-space horizon haze veil adding aerial perspective and softening distant shadow contrast.",
        optics: "Gaussian vertical band centered at `horizon_y` mixed slightly stronger over darker pixels in linear color space.",
        risk: "Because it has no depth buffer yet, bright foreground darks near the horizon also get veiled.",
        check: "Ensure foreground hero silhouettes passing near `horizon_y` keep readable contrast.",
        bypass: "Unprocessed input frame.",
        params_doc: &["params0 = [density, horizon_y, spread, warmth]"],
        default_params_json: r#"{
  "params0": [0.36, 0.48, 0.34, 0.1]
}"#,
        tags: &["fog", "haze", "atmosphere", "mist", "horizon", "aerial"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "fog_haze.wgsl",
            wgsl: FOG_HAZE,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "selective-recolor",
        category: "color",
        signature: "OKLab selective recolor (headlights, signage, props) with luma-guided 4:2:0 smoothing, white-core preservation, Power Window, external mask support, and colored bloom.",
        optics: "5-tap luma-guided bilateral mask over OKLab hue/chroma/luma qualifier + optional Power Window + orig_tex.a mask, preserving hot white highlight cores while spilling target-colored half-res bloom outward.",
        risk: "Wide hue tolerance without a Power Window or external --mask can shift nearby reflections, streetlamps, or warm skin tones.",
        check: "Inspect with `--show-mask` first, then compare recolored highlights against untouched regions on a moving clip.",
        bypass: "Unprocessed input frame (or params1.z = 0.0).",
        params_doc: &[
            "params0 = [key_hue_deg, key_hue_tol_deg, min_chroma, min_luma]",
            "params1 = [target_hue_deg, chroma_boost, strength, bloom_intensity]",
            "params2 = [win_cx, win_cy, win_rx, win_ry] (win_rx<=0 or win_ry<=0 disables window)",
            "params3 = [core_preserve, mask_only, show_mask, bloom_radius] (show_mask: 0=off, 1=ruby, 2=gray)",
        ],
        default_params_json: r#"{
  "params0": [85.0, 55.0, 0.04, 0.25],
  "params1": [235.0, 1.25, 1.0, 0.75],
  "params2": [0.5, 0.5, 0.0, 0.0],
  "params3": [0.92, 0.0, 0.0, 2.2]
}"#,
        tags: &[
            "recolor",
            "selective",
            "headlights",
            "qualifier",
            "oklab",
            "mask",
            "bloom",
        ],
        consumes_mask: true,
        passes: &[
            PresetPass {
                file_name: "recolor_bloom_h.wgsl",
                wgsl: RECOLOR_BLOOM_H,
                scale_div: 2,
            },
            PresetPass {
                file_name: "recolor_bloom_v.wgsl",
                wgsl: RECOLOR_BLOOM_V,
                scale_div: 2,
            },
            PresetPass {
                file_name: "recolor_composite.wgsl",
                wgsl: RECOLOR_COMPOSITE,
                scale_div: 1,
            },
        ],
    },
];

pub fn all_presets() -> &'static [PostPreset] {
    BUILTIN_PRESETS
}

fn normalize_name(s: &str) -> String {
    s.trim().to_ascii_lowercase().replace('_', "-")
}

pub fn find_preset(name: &str) -> Option<&'static PostPreset> {
    let key = normalize_name(name);
    BUILTIN_PRESETS.iter().find(|p| p.name == key)
}

pub fn search_presets(
    query: Option<&str>,
    tag: Option<&str>,
    limit: Option<usize>,
) -> Vec<&'static PostPreset> {
    let tag_lc = tag.map(normalize_name).filter(|s| !s.is_empty());
    let tokens: Vec<String> = query
        .map(|q| {
            q.to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|t| t.len() >= 2)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut scored: Vec<(i32, &'static PostPreset)> = Vec::new();
    for p in BUILTIN_PRESETS {
        if let Some(ref t) = tag_lc {
            let matches_tag = p.category.eq_ignore_ascii_case(t)
                || p.tags.iter().any(|pt| normalize_name(pt) == *t);
            if !matches_tag {
                continue;
            }
        }
        if tokens.is_empty() {
            scored.push((1, p));
            continue;
        }
        let name_lc = p.name.to_ascii_lowercase();
        let cat_lc = p.category.to_ascii_lowercase();
        let sig_lc = p.signature.to_ascii_lowercase();
        let opt_lc = p.optics.to_ascii_lowercase();
        let mut score = 0i32;
        for tok in &tokens {
            if name_lc == *tok {
                score += 10;
            } else if name_lc.contains(tok) {
                score += 6;
            }
            if cat_lc == *tok
                || p.tags
                    .iter()
                    .any(|pt| pt.to_ascii_lowercase().contains(tok))
            {
                score += 4;
            }
            if sig_lc.contains(tok) || opt_lc.contains(tok) {
                score += 2;
            }
        }
        if score > 0 {
            scored.push((score, p));
        }
    }

    if !tokens.is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(b.1.name)));
    }
    if let Some(lim) = limit {
        scored.truncate(lim);
    }
    scored.into_iter().map(|(_, p)| p).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{MAX_POSTPROD_PASSES, validate_postprod_shader_source};
    use crate::postprod::PostParams;
    use std::collections::HashSet;
    use std::time::Instant;

    #[test]
    fn all_builtin_presets_validate_and_have_complete_metadata() {
        assert_eq!(all_presets().len(), 13);
        let mut names = HashSet::new();
        for p in all_presets() {
            assert!(names.insert(p.name), "duplicate preset name: {}", p.name);
            assert!(!p.category.is_empty());
            assert!(!p.signature.is_empty());
            assert!(!p.optics.is_empty());
            assert!(!p.risk.is_empty());
            assert!(!p.check.is_empty());
            assert!(!p.bypass.is_empty());
            assert!(!p.params_doc.is_empty());
            assert!(!p.tags.is_empty());
            assert!(
                !p.passes.is_empty() && p.passes.len() <= MAX_POSTPROD_PASSES,
                "preset {} pass count out of range",
                p.name
            );
            PostParams::parse_json(p.default_params_json, p.name)
                .unwrap_or_else(|e| panic!("preset {} default params failed: {e}", p.name));
            for pass in p.passes {
                validate_postprod_shader_source(pass.file_name, pass.wgsl, Instant::now())
                    .unwrap_or_else(|e| {
                        panic!("preset {} shader {} invalid: {e}", p.name, pass.file_name)
                    });
            }
        }
    }

    #[test]
    fn search_presets_ranks_expected_matches() {
        let halo = search_presets(Some("halation grain"), None, None);
        assert_eq!(halo.first().map(|p| p.name), Some("film-print"));

        let half = search_presets(Some("halftone"), None, None);
        assert_eq!(half.first().map(|p| p.name), Some("risograph"));

        let crt = search_presets(Some("crt"), None, None);
        assert_eq!(crt.first().map(|p| p.name), Some("crt-scanlines"));

        let rec = search_presets(Some("headlights recolor"), None, None);
        assert_eq!(rec.first().map(|p| p.name), Some("selective-recolor"));
        assert!(find_preset("selective-recolor").unwrap().consumes_mask);

        assert!(find_preset("FILM_PRINT").is_some());
    }
}
