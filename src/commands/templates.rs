//! Built-in scene templates for `mg-render new <name> --template <template>`.

use anyhow::{Result, bail};

pub const TEMPLATE_NAMES: &[&str] = &[
    "3d-guide",
    "explainer",
    "reel-9x16",
    "storyboard",
    "product-showcase",
];

pub fn resolve_template(name: &str) -> Result<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "3d-guide" | "guide" | "default" => Ok(GUIDE_TEMPLATE),
        "explainer" => Ok(EXPLAINER_TEMPLATE),
        "reel-9x16" | "reel" | "shorts" => Ok(REEL_9X16_TEMPLATE),
        "storyboard" => Ok(STORYBOARD_TEMPLATE),
        "product-showcase" | "product" => Ok(PRODUCT_SHOWCASE_TEMPLATE),
        other => bail!(
            "unknown template {other:?}; expected one of: {}",
            TEMPLATE_NAMES.join(", ")
        ),
    }
}

const GUIDE_TEMPLATE: &str = r#"-- 3D motion-guide template (1920x1080 @ 24 fps).
-- Units: metres, Y up, right-handed. All durations are whole frames.
return {
    fps = 24,
    shots = {
        {
            name = "establish",
            frames = 48,
            stage = function(scene, beat)
                local t = ease_in_out(beat.u)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0, 1.0)

                scene:group(SET)
                scene:box(vec(0, 1.0, -5), vec(6, 2, 1.2), 0x4b5c6b)

                scene:group(LEAD)
                local x = mix(-4.5, 4.5, t)
                local y = 0.7 + math.abs(math.sin(beat.shot_time * 4.5)) * 0.9
                scene:ball(vec(x, y, 0), 0.7, 0xff511b, 16)

                scene:camera(vec(0, 2.8, 10.5), vec(x * 0.35, 1.0, -0.5), 35)
            end,
        },
        {
            name = "close-track",
            frames = 48,
            stage = function(scene, beat)
                local t = ease_in_out(beat.u)
                scene:sky(0xe8e1ce, 0x758596, vec(0.65, 0.83, 0.42), 90)
                scene:ground(80, 0x8d959b, 0, 1.0)

                scene:group(SET)
                scene:box(vec(0, 1.0, -5), vec(6, 2, 1.2), 0x4b5c6b)

                scene:group(LEAD)
                local x = mix(4.5, 1.0, t)
                scene:ball(vec(x, 0.7, 0), 0.7, 0xff511b, 16)

                scene:camera(vec(x - 2.6, 1.1, 3.6), vec(x, 0.8, 0), 50)
            end,
        },
    },
}
"#;

const EXPLAINER_TEMPLATE: &str = r#"-- Explainer template combining 3D hero backdrop + flexbox 2D cards, chart, and transitions.
return {
    fps = 30,
    width = 1920,
    height = 1080,
    shots = {
        {
            name = "intro",
            frames = 60,
            stage = function(scene, beat)
                scene:sky(0x101828, 0x1e293b, vec(0.6, 0.8, 0.5), 60)
                scene:ground(60, 0x1f2937, 0, 2.0)
                scene:group(LEAD)
                scene:box(vec(0, 1.2, 0), vec(1.8, 2.4, 1.8), 0x3b82f6)
                scene:camera(cam_orbit(vec(0, 1.0, 0), 8.5, 2.6, beat.u * 0.8), vec(0, 1.2, 0), 40)
            end,
            overlay = function(ui, beat)
                title_card(ui, "mg-render v2", "Programmatic 2D + 3D + WGSL Video Engine", {
                    bg = 0x990B1120,
                })
                ui:progress(beat.u, { x = 660, y = 940, w = 600, h = 8 })
            end,
        },
        {
            name = "metrics",
            frames = 90,
            transition = { type = "crossfade", frames = 15 },
            stage = function(scene, beat)
                scene:sky(0x0f172a, 0x1e3a5f, vec(0.5, 0.9, 0.4), 60)
                scene:ground(60, 0x172033, 0, 2.0)
                scene:group(PROP)
                scene:cylinder(vec(-2.5, 1.0, -2.0), 0.7, 2.0, 0x10b981)
                scene:cylinder(vec(0.0, 1.6, -2.0), 0.7, 3.2, 0x3b82f6)
                scene:cylinder(vec(2.5, 2.1, -2.0), 0.7, 4.2, 0xf97316)
                scene:camera(cam_dolly(vec(-1.0, 3.2, 10.0), vec(1.0, 3.0, 9.5), beat.u), vec(0, 1.8, -2.0), 38)
            end,
            overlay = function(ui, beat)
                local p = ease_in_out(math.min(1, beat.u * 1.4))
                ui:panel({ x = 80, y = 70, pad = 24, gap = 14, radius = 14, bg = 0xCC0F172A, border = 0x663B82F6, border_width = 2 }, function()
                    ui:text("Throughput (FPS)", { size = 34, bold = true, color = 0xFFFFFF })
                    ui:bar_chart({
                        { label = "CPU", value = 24 * p, color = 0x64748B },
                        { label = "x264", value = 131 * p, color = 0x3B82F6 },
                        { label = "NVENC", value = 234 * p, color = 0xF97316 },
                    }, { w = 480, h = 220 })
                end)
                lower_third(ui, "Benchmark Suite", "1080p RTX 3060 Vulkan • Zero-copy NV12")
            end,
        },
    },
}
"#;

const REEL_9X16_TEMPLATE: &str = r#"-- Vertical 9:16 Shorts/Reels template (1080x1920 @ 30 fps).
return {
    fps = 30,
    width = 1080,
    height = 1920,
    shots = {
        {
            name = "hook",
            frames = 90,
            stage = function(scene, beat)
                scene:sky(0x111827, 0x312e81, vec(0.5, 0.85, 0.45), 60)
                scene:ground(50, 0x1f2937, 0, 1.0)
                scene:group(LEAD)
                local bounce = math.abs(math.sin(beat.shot_time * 4.0)) * 1.2
                scene:ball(vec(0, 0.85 + bounce, 0), 0.85, 0xff511b, 20)
                scene:camera(cam_orbit(vec(0, 1.0, 0), 6.2, 2.2, beat.u * 1.6), vec(0, 1.1, 0), 32)
            end,
            overlay = function(ui, beat)
                ui:panel({ x = 60, y = 140, w = 960, align = "center", gap = 10 }, function()
                    ui:text("3D VIDEO IN PURE RUST", { size = 56, bold = true, color = 0xFFFFFF, align = "center", outline = 0xEE000000 })
                    ui:text("No browser • No Skia • " .. counter(0, 234, beat.u) .. " FPS", { size = 34, color = 0xFBBF24, align = "center" })
                end)
                caption_bar(ui, "Add ui:subtitles(\"captions.srt\") for karaoke captions", { y = 1520 })
                ui:progress(beat.u, { x = 80, y = 1800, w = 920, h = 10 })
            end,
        },
    },
}
"#;

const STORYBOARD_TEMPLATE: &str = r#"-- Multi-shot storyboard template with callouts and hard/wipe transitions.
return {
    fps = 24,
    shots = {
        {
            name = "shot-01-wide",
            frames = 48,
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.6, 0.8, 0.5), 90)
                scene:ground(80, 0x9ca3af, 0, 1.0)
                scene:group(SET)
                scene:box(vec(-4, 2, -6), vec(3, 4, 3), 0x475569)
                scene:group(LEAD)
                scene:mannequin(vec(0, 0, 0), { color = 0xe11d48 })
                scene:camera(vec(2.5, 2.4, 9.5), vec(-0.5, 1.2, -1.0), 32)
            end,
            overlay = function(ui, _beat)
                ui:callout("Hero (1.8 m)", vec(0, 1.6, 0), { 1260, 260 })
                lower_third(ui, "01 • WIDE ESTABLISH", "32mm lens • Left-to-right axis", { y = 840 })
            end,
        },
        {
            name = "shot-02-close",
            frames = 48,
            transition = { type = "wipe", frames = 10 },
            stage = function(scene, beat)
                scene:sky(0xe8e1ce, 0x758596, vec(0.6, 0.8, 0.5), 90)
                scene:ground(80, 0x9ca3af, 0, 1.0)
                scene:group(LEAD)
                scene:mannequin(vec(0, 0, 0), { color = 0xe11d48 })
                scene:camera(cam_dolly(vec(-1.8, 1.7, 3.8), vec(-1.2, 1.6, 3.2), beat.u), vec(0, 1.35, 0), 50)
            end,
            overlay = function(ui, _beat)
                lower_third(ui, "02 • CLOSE PUSH", "50mm lens • Wipe transition (10f)", { y = 840 })
            end,
        },
    },
}
"#;

const PRODUCT_SHOWCASE_TEMPLATE: &str = r##"-- Product showcase template with studio lighting, orbit camera, and clean SVG badge.
return {
    fps = 30,
    width = 1920,
    height = 1080,
    shots = {
        {
            name = "turntable",
            frames = 120,
            stage = function(scene, beat)
                scene:sky(0x18181b, 0x27272a, vec(0.55, 0.9, 0.45), 60)
                scene:ground(60, 0x202024, 0, 0.0)
                scene:group(PROP)
                scene:cylinder(vec(0, 0.12, 0), 2.2, 0.24, 0x3f3f46)
                scene:group(LEAD)
                scene:box(vec(0, 1.14, 0), vec(1.8, 1.8, 1.8), 0xf97316)
                scene:camera(cam_orbit(vec(0, 0.9, 0), 6.5, 2.5, beat.u * math.pi * 2), vec(0, 1.0, 0), 45)
            end,
            overlay = function(ui, beat)
                ui:panel({ x = 72, y = 64, row = true, align = "center", gap = 16 }, function()
                    ui:svg([[<svg viewBox="0 0 64 64"><circle cx="32" cy="32" r="28" fill="#f97316"/><path d="M22 32 L30 40 L44 24" fill="none" stroke="#ffffff" stroke-width="6" stroke-linecap="round"/></svg>]], { w = 52, h = 52 })
                    ui:text("PRODUCT DEMO", { size = 34, bold = true, color = 0xFFFFFF })
                end)
                lower_third(ui, "Model Alpha", "360° Turntable • Studio Key Light")
                ui:progress(beat.u, { x = 72, y = 1016, w = 1776, h = 6 })
            end,
        },
    },
}
"##;
