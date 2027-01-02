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

impl PostPreset {
    /// Returns `true` when any pass samples G-buffer bindings (`depth_tex`, `normal_tex`, `matte_tex`),
    /// which are only available in `mg-render render --post-preset` (direct VRAM handoff).
    pub fn requires_gbuffer(&self) -> bool {
        self.passes.iter().any(|pass| {
            pass.wgsl.contains("depth_tex")
                || pass.wgsl.contains("normal_tex")
                || pass.wgsl.contains("matte_tex")
        })
    }

    /// Returns `true` when any pass samples the temporal history texture (`prev_tex` at `@binding(7)`),
    /// which is maintained as an `Rgba16Float` feedback buffer in `mg-render postprod`.
    pub fn requires_history(&self) -> bool {
        self.passes
            .iter()
            .any(|pass| pass.wgsl.contains("prev_tex"))
    }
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
const GTAO: &str = include_str!("../shader/presets/gtao.wgsl");
const SSR: &str = include_str!("../shader/presets/ssr.wgsl");
const SDF_RAYMARCH: &str = include_str!("../shader/presets/sdf_raymarch.wgsl");
const VOLUMETRIC_FOG: &str = include_str!("../shader/presets/volumetric_fog.wgsl");
const SOFT_SMOKE: &str = include_str!("../shader/presets/soft_smoke.wgsl");
const STYLIZED_FIRE: &str = include_str!("../shader/presets/stylized_fire.wgsl");
const GOD_RAYS: &str = include_str!("../shader/presets/god_rays.wgsl");
const MOTION_TRAILS: &str = include_str!("../shader/presets/motion_trails.wgsl");
const DEFLICKER: &str = include_str!("../shader/presets/deflicker.wgsl");
const SSGI_RAW: &str = include_str!("../shader/presets/ssgi_raw.wgsl");
const SSGI_COMPOSITE: &str = include_str!("../shader/presets/ssgi_composite.wgsl");
const DOF: &str = include_str!("../shader/presets/dof.wgsl");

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
    PostPreset {
        name: "gtao",
        category: "lighting",
        signature: "Stateless G-buffer ambient occlusion (golden-angle spiral) with short sun contact shadows.",
        optics: "8-tap camera-depth horizon occlusion weighted by normal agreement plus 4-step sun contact shadow rays over depth_tex and normal_tex (GPU-only inline G-buffer).",
        risk: "High strength or large radius darkens flat grazing walls and broad interior planes.",
        check: "Verify foot/wheel ground contact shadows brighten silhouettes without dirtying open skies or walls.",
        bypass: "Unprocessed guide frame (no AO).",
        params_doc: &["params0 = [strength, radius_px, bias, contact_strength]"],
        default_params_json: r#"{
  "params0": [0.72, 18.0, 0.06, 0.5]
}"#,
        tags: &[
            "gtao",
            "ao",
            "ambient",
            "occlusion",
            "contact",
            "gbuffer",
            "lighting",
        ],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "gtao.wgsl",
            wgsl: GTAO,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "ssr",
        category: "lighting",
        signature: "Lightweight stateless screen-space reflections with Fresnel gating over G-buffer depth and normals.",
        optics: "14-step screen-space ray march with sky fallback and grazing Fresnel blend using depth_tex and normal_tex.",
        risk: "Large step sizes miss thin geometry or show reflections of off-screen foreground objects fading at frame edges.",
        check: "Inspect glossy floors or wet road angles during camera pans for smooth edge fadeout.",
        bypass: "Unprocessed guide frame.",
        params_doc: &["params0 = [strength, step_px, thickness, fresnel_power]"],
        default_params_json: r#"{
  "params0": [0.42, 12.0, 1.6, 3.0]
}"#,
        tags: &["ssr", "reflection", "glossy", "wet", "gbuffer", "lighting"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "ssr.wgsl",
            wgsl: SSR,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "sdf-raymarch",
        category: "stylized",
        signature: "Analytical stateless SDF raymarcher (smooth union metaballs + torus) occluded by scene depth_tex.",
        optics: "48-step sphere tracing with polynomial smooth union (smin), central-difference normals, Blinn-Phong specular, and hard depth test against real 3D geometry.",
        risk: "Center coordinates live in camera-relative space; verify composition across shots with different lenses.",
        check: "Confirm SDF sculpture hides cleanly behind closer foreground meshes via depth_tex.",
        bypass: "Unprocessed guide frame.",
        params_doc: &[
            "params0 = [blend_strength, smooth_k, scale, orbit_speed]",
            "params1 = [center_x, center_y, center_z, hue_shift]",
        ],
        default_params_json: r#"{
  "params0": [1.0, 0.42, 1.0, 1.0],
  "params1": [0.0, 0.0, 5.2, 0.0]
}"#,
        tags: &["sdf", "raymarch", "metaball", "smooth", "gbuffer", "3d"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "sdf_raymarch.wgsl",
            wgsl: SDF_RAYMARCH,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "volumetric-fog",
        category: "atmosphere",
        signature: "Depth-aware animated FBM ground fog layered cleanly across real 3D distances (O(1) seek).",
        optics: "Exponential depth extinction from depth_tex modulated by vertical falloff and 4-octave scrolling FBM noise.",
        risk: "Overly dense fog washes out distant landmarks and reduces silhouette contrast on wide shots.",
        check: "Verify foreground actors remain crisp while background planes separate naturally.",
        bypass: "Unprocessed guide frame.",
        params_doc: &[
            "params0 = [density, max_dist_m, height_falloff, scroll_speed]",
            "params1 = [tint_r, tint_g, tint_b, noise_scale]",
        ],
        default_params_json: r#"{
  "params0": [0.55, 28.0, 1.35, 0.14],
  "params1": [0.68, 0.74, 0.82, 3.6]
}"#,
        tags: &["fog", "volumetric", "fbm", "atmosphere", "depth", "gbuffer"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "volumetric_fog.wgsl",
            wgsl: VOLUMETRIC_FOG,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "soft-smoke",
        category: "atmosphere",
        signature: "Stateless rising curl-FBM smoke plume with soft depth fading against scene geometry.",
        optics: "Single-pass analytical rising plume shaped with exponential falloff, animated sway, 4-octave FBM erosion, and depth_tex soft fade.",
        risk: "Bright plumes behind white actors lower legibility; keep opacity moderate on guide passes.",
        check: "Jump to two distant frames (`--still`) to confirm deterministic stateless motion.",
        bypass: "Unprocessed guide frame.",
        params_doc: &[
            "params0 = [opacity, origin_x, origin_y, width]",
            "params1 = [rise_speed, scale, warmth, fade_depth_m]",
        ],
        default_params_json: r#"{
  "params0": [0.72, 0.5, 0.88, 0.16],
  "params1": [0.75, 6.0, 0.35, 12.0]
}"#,
        tags: &["smoke", "plume", "fx", "fbm", "volumetric", "gbuffer"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "soft_smoke.wgsl",
            wgsl: SOFT_SMOKE,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "stylized-fire",
        category: "atmosphere",
        signature: "Additive stateless FBM fire plume with hot yellow-white core and red-orange outer tongues.",
        optics: "Tapered analytical flame envelope eroded by rising 4-octave FBM noise mapped through a 3-stop thermal ramp.",
        risk: "High intensity can clip nearby highlights unless paired with bloom or gentle shoulder rolloff.",
        check: "Verify flame anchors cleanly to the intended prop UV coordinates across camera cuts.",
        bypass: "Unprocessed frame.",
        params_doc: &[
            "params0 = [intensity, origin_x, origin_y, width]",
            "params1 = [height, speed, scale, core_heat]",
        ],
        default_params_json: r#"{
  "params0": [1.25, 0.5, 0.88, 0.14],
  "params1": [0.46, 2.2, 7.5, 1.15]
}"#,
        tags: &["fire", "flame", "fx", "glow", "fbm", "stylized"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "stylized_fire.wgsl",
            wgsl: STYLIZED_FIRE,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "god-rays",
        category: "lighting",
        signature: "Radial volumetric light shafts radiating from a configurable sun position.",
        optics: "16-tap radial luminance occlusion march weighted by exponential decay and warm-to-cool tint.",
        risk: "Low luminance threshold floods bright skies with milky streaks.",
        check: "Keep threshold above midtone ground luminance so shafts carve cleanly behind silhouettes.",
        bypass: "Unprocessed frame.",
        params_doc: &[
            "params0 = [intensity, sun_x, sun_y, decay]",
            "params1 = [threshold, density, tint_warmth, unused]",
        ],
        default_params_json: r#"{
  "params0": [0.42, 0.72, 0.22, 0.92],
  "params1": [0.58, 0.85, 0.65, 0.0]
}"#,
        tags: &["god-rays", "shafts", "sun", "volumetric", "lighting"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "god_rays.wgsl",
            wgsl: GOD_RAYS,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "motion-trails",
        category: "vfx",
        signature: "Long-exposure temporal light trails and highlight echoes using an Rgba16Float history buffer (auto-resets on hard cuts).",
        optics: "Decays previous output from prev_tex (@binding(7)), gates by luminance threshold, applies RGB tint and optional vertical drift, and composites with max/screen blend while ignoring cleared (alpha=0) history frames.",
        risk: "High decay values (>= 0.92) on bright moving backgrounds can wash out dark subjects and obscure silhouettes.",
        check: "Scrub across a hard cut to confirm history resets cleanly with zero ghost bleed, and check fast-moving highlights.",
        bypass: "Unprocessed input frame (or params0.z = 0.0).",
        params_doc: &[
            "params0 = [decay, threshold, blend, drift_px_y]",
            "params1 = [tint_r, tint_g, tint_b, mix_mode (0=max+add, 1=max)]",
        ],
        default_params_json: r#"{
  "params0": [0.84, 0.35, 0.9, 0.0],
  "params1": [0.95, 0.85, 1.0, 0.0]
}"#,
        tags: &[
            "temporal", "trails", "motion", "blur", "echo", "light", "vfx",
        ],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "motion_trails.wgsl",
            wgsl: MOTION_TRAILS,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "deflicker",
        category: "restore",
        signature: "Motion-aware temporal deflicker and subtle denoise stabilizing static regions via prev_tex without ghosting on motion.",
        optics: "Compares current frame against prev_tex (@binding(7)) in linear space; blends only where per-channel delta falls below motion_threshold, with optional luma-only mode.",
        risk: "Setting motion_threshold too high causes trailing ghosts on subtle camera pans or low-contrast textures.",
        check: "Compare a static textured wall and a fast-moving silhouette side-by-side across consecutive frames.",
        bypass: "Unprocessed input frame (or params0.x = 0.0).",
        params_doc: &["params0 = [strength, motion_threshold, luma_only (0=rgb, 1=luma), unused]"],
        default_params_json: r#"{
  "params0": [0.55, 0.08, 0.0, 0.0]
}"#,
        tags: &["temporal", "deflicker", "denoise", "stabilize", "restore"],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "deflicker.wgsl",
            wgsl: DEFLICKER,
            scale_div: 1,
        }],
    },
    PostPreset {
        name: "ssgi",
        category: "lighting",
        signature: "Stateless half-resolution screen-space global illumination (color bounce) with bilateral depth/normal upsample.",
        optics: "Pass 1 (half-res) marches 4 golden-angle rays x 3 steps over depth_tex/normal_tex/src_tex; pass 2 performs a 5-tap depth/normal bilateral upsample and adds indirect bounce onto orig_tex.",
        risk: "High intensity can lift dark ambient shadows or introduce subtle screen-edge color drop when bright walls leave the frustum.",
        check: "Compare colored ground bounce near hero walls against the dry guide render with `mg-render diff`.",
        bypass: "Unprocessed input frame (or params0.x = 0.0).",
        params_doc: &["params0 = [intensity, radius_px, bias, thickness]"],
        default_params_json: r#"{
  "params0": [0.65, 44.0, 0.08, 2.5]
}"#,
        tags: &["ssgi", "gi", "bounce", "lighting", "gbuffer", "render-only"],
        consumes_mask: false,
        passes: &[
            PresetPass {
                file_name: "ssgi_raw.wgsl",
                wgsl: SSGI_RAW,
                scale_div: 2,
            },
            PresetPass {
                file_name: "ssgi_composite.wgsl",
                wgsl: SSGI_COMPOSITE,
                scale_div: 1,
            },
        ],
    },
    PostPreset {
        name: "dof",
        category: "optics",
        signature: "Stateless Circle-of-Confusion depth-of-field bokeh blur over scene G-buffer depth_tex.",
        optics: "12-tap golden-angle disk gather weighted by per-sample CoC derived from linear metre depth (@binding(4) depth_tex).",
        risk: "Large aperture radii can soften fine silhouettes or hero text if focus_dist_m drifts from the subject.",
        check: "Verify the hero subject stays tack-sharp at focus_dist_m while background blurs smoothly.",
        bypass: "Unprocessed input frame (or params0.y = 0.0).",
        params_doc: &["params0 = [focus_dist_m, aperture_radius_px, focal_range_m, max_blur_px]"],
        default_params_json: r#"{
  "params0": [6.0, 5.0, 3.5, 10.0]
}"#,
        tags: &[
            "dof",
            "bokeh",
            "depth",
            "lens",
            "optics",
            "gbuffer",
            "render-only",
        ],
        consumes_mask: false,
        passes: &[PresetPass {
            file_name: "dof.wgsl",
            wgsl: DOF,
            scale_div: 1,
        }],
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
        assert_eq!(all_presets().len(), 24);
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

        let gbuf: Vec<&str> = all_presets()
            .iter()
            .filter(|p| p.requires_gbuffer())
            .map(|p| p.name)
            .collect();
        assert_eq!(
            gbuf,
            vec![
                "gtao",
                "ssr",
                "sdf-raymarch",
                "volumetric-fog",
                "soft-smoke",
                "ssgi",
                "dof"
            ]
        );

        let temp: Vec<&str> = all_presets()
            .iter()
            .filter(|p| p.requires_history())
            .map(|p| p.name)
            .collect();
        assert_eq!(temp, vec!["motion-trails", "deflicker"]);

        assert!(find_preset("FILM_PRINT").is_some());
    }
}
