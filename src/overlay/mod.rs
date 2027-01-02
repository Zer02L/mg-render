//! Pure-Rust 2D overlay layer (`overlay-2d` feature): typography (`ab_glyph`),
//! flexbox layout (`taffy`), vector panels & SVG (`tiny-skia` + `roxmltree`),
//! PNG image overlays, and `.srt`/`.vtt`/word-level JSON subtitles with karaoke highlight.

pub mod layout;
mod layout_paint;
pub mod luau;
pub mod qa;
pub mod subtitles;
pub mod svg;
pub mod text;

use ab_glyph::FontArc;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tiny_skia::Pixmap;

use crate::assets::AssetRegistry;
use crate::sha256::sha256_bytes;

pub use qa::OverlayQaFinding;
pub use subtitles::SubtitleTrack;

/// Maximum memory budget for cached rasterized SVG pixmaps (64 MiB).
const MAX_SVG_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum number of cached decoded `ui:video` frames (bounds memory & guarantees zero FD leaks).
const MAX_VIDEO_FRAME_CACHE: usize = 16;

/// Cache of loaded fonts, parsed subtitle tracks, rasterized SVGs, PNG images, and bounded `ui:video` frames.
pub struct OverlayAssets {
    fonts_dir: Option<PathBuf>,
    default_font: Option<FontArc>,
    fonts_by_key: HashMap<String, FontArc>,
    subtitles: HashMap<PathBuf, Arc<SubtitleTrack>>,
    svgs: HashMap<String, Arc<Pixmap>>,
    svg_bytes: usize,
    images: HashMap<PathBuf, Arc<Pixmap>>,
    video_metas: HashMap<PathBuf, crate::video::InputVideoMeta>,
    video_frames: HashMap<(PathBuf, usize, u32, u32), Arc<Pixmap>>,
    video_frame_order: std::collections::VecDeque<(PathBuf, usize, u32, u32)>,
}

impl Default for OverlayAssets {
    fn default() -> Self {
        Self::new(None)
    }
}

impl OverlayAssets {
    pub fn new(fonts_dir: Option<PathBuf>) -> Self {
        Self {
            fonts_dir,
            default_font: load_system_default_font(),
            fonts_by_key: HashMap::new(),
            subtitles: HashMap::new(),
            svgs: HashMap::new(),
            svg_bytes: 0,
            images: HashMap::new(),
            video_metas: HashMap::new(),
            video_frames: HashMap::new(),
            video_frame_order: std::collections::VecDeque::new(),
        }
    }

    pub fn font(
        &mut self,
        name_or_path: Option<&str>,
        registry: Option<&AssetRegistry>,
    ) -> Result<FontArc> {
        let Some(spec) = name_or_path.filter(|s| !s.trim().is_empty()) else {
            if let Some(ref f) = self.default_font {
                return Ok(f.clone());
            }
            bail!(
                "no system TrueType/OpenType font found; pass `font = \"path/to/font.ttf\"` or install DejaVu/Liberation/Noto fonts"
            );
        };
        if let Some(cached) = self.fonts_by_key.get(spec) {
            return Ok(cached.clone());
        }
        let resolved = resolve_font_path(spec, self.fonts_dir.as_deref(), registry)?;
        let bytes = std::fs::read(&resolved)
            .with_context(|| format!("failed to read font {}", resolved.display()))?;
        if let Some(reg) = registry {
            reg.record_dependency_bytes(&resolved, &bytes);
        }
        let font = FontArc::try_from_vec(bytes)
            .map_err(|e| anyhow::anyhow!("failed to parse font {}: {e}", resolved.display()))?;
        self.fonts_by_key.insert(spec.to_string(), font.clone());
        Ok(font)
    }

    pub fn subtitles(
        &mut self,
        rel_path: &str,
        registry: &AssetRegistry,
    ) -> Result<Arc<SubtitleTrack>> {
        let canon = resolve_sandboxed_overlay_file(registry, rel_path, "subtitles")?;
        if let Some(cached) = self.subtitles.get(&canon) {
            return Ok(Arc::clone(cached));
        }
        registry.record_dependency_file(&canon);
        let track = Arc::new(SubtitleTrack::load_file(&canon)?);
        self.subtitles.insert(canon, Arc::clone(&track));
        Ok(track)
    }

    pub fn svg(
        &mut self,
        markup_or_path: &str,
        width: u32,
        height: u32,
        tint: Option<[u8; 4]>,
        registry: &AssetRegistry,
    ) -> Result<Arc<Pixmap>> {
        let is_inline = markup_or_path.trim_start().starts_with('<');
        let xml = if is_inline {
            markup_or_path.to_string()
        } else {
            let canon = resolve_sandboxed_overlay_file(registry, markup_or_path, "svg")?;
            let text = std::fs::read_to_string(&canon)
                .with_context(|| format!("failed to read SVG {}", canon.display()))?;
            registry.record_dependency_bytes(&canon, text.as_bytes());
            text
        };
        let key = format!("{}:{width}x{height}:{tint:?}", sha256_bytes(xml.as_bytes()));
        if let Some(cached) = self.svgs.get(&key) {
            return Ok(Arc::clone(cached));
        }
        let pm = Arc::new(svg::render_svg_to_pixmap(&xml, width, height, tint)?);
        let cost = pm.data().len();
        if self.svg_bytes.saturating_add(cost) > MAX_SVG_CACHE_BYTES {
            self.svgs.clear();
            self.svg_bytes = 0;
        }
        self.svg_bytes += cost;
        self.svgs.insert(key, Arc::clone(&pm));
        Ok(pm)
    }

    pub fn image(&mut self, rel_path: &str, registry: &AssetRegistry) -> Result<Arc<Pixmap>> {
        let canon = resolve_sandboxed_overlay_file(registry, rel_path, "image")?;
        if let Some(cached) = self.images.get(&canon) {
            return Ok(Arc::clone(cached));
        }
        registry.record_dependency_file(&canon);
        let (w, h, rgba) = crate::inspect::read_png_rgba(&canon)?;
        let pm = Arc::new(straight_rgba_to_pixmap(w, h, &rgba)?);
        self.images.insert(canon, Arc::clone(&pm));
        Ok(pm)
    }

    /// Statelessly decode one frame of a sandboxed `ui:video` asset (`O(1)` seek, zero FD leaks).
    #[allow(
        clippy::too_many_arguments,
        reason = "overlay composition passes explicit frame/layout/media inputs"
    )]
    pub fn video_frame(
        &mut self,
        rel_path: &str,
        time_sec: f64,
        trim_start_sec: f64,
        duration_sec: Option<f64>,
        loop_clip: bool,
        playback_rate: f64,
        dst_w: u32,
        dst_h: u32,
        registry: &AssetRegistry,
    ) -> Result<Option<Arc<Pixmap>>> {
        if !time_sec.is_finite() || time_sec < 0.0 {
            return Ok(None);
        }
        if let Some(dur) = duration_sec
            && time_sec >= dur
        {
            return Ok(None);
        }
        let canon = resolve_sandboxed_overlay_file(registry, rel_path, "video")?;
        let (ffmpeg, ffprobe) = crate::video::find_ffmpeg_ffprobe()?;
        let meta = match self.video_metas.get(&canon) {
            Some(m) => m.clone(),
            None => {
                registry.record_dependency_file(&canon);
                let m = crate::video::probe_input_video(&ffprobe, &canon)?;
                self.video_metas.insert(canon.clone(), m.clone());
                m
            }
        };
        let src_frames = meta
            .nb_frames
            .map(|n| n as usize)
            .unwrap_or_else(|| (meta.duration * meta.fps).round().max(1.0) as usize)
            .max(1);
        let src_t = (trim_start_sec.max(0.0) + time_sec * playback_rate.max(0.01)).max(0.0);
        let mut frame_idx = (src_t * meta.fps.max(1.0)).floor() as usize;
        if loop_clip {
            frame_idx %= src_frames;
        } else if frame_idx >= src_frames {
            return Ok(None);
        }

        // Preserve source resolution capped reasonably, or decode directly to target box if smaller.
        let req_w = meta.width.min(dst_w.max(2).next_multiple_of(2)).max(2);
        let req_h = meta.height.min(dst_h.max(2).next_multiple_of(2)).max(2);
        let scale_needed = req_w != meta.width || req_h != meta.height;
        let key = (canon.clone(), frame_idx, req_w, req_h);
        if let Some(cached) = self.video_frames.get(&key) {
            return Ok(Some(Arc::clone(cached)));
        }

        let rgba = crate::video::decode_single_frame(
            &ffmpeg,
            &canon,
            frame_idx,
            req_w,
            req_h,
            scale_needed,
            meta.fps,
            meta.start_time,
        )?;
        let pm = Arc::new(straight_rgba_to_pixmap(req_w, req_h, &rgba)?);
        if self.video_frames.len() >= MAX_VIDEO_FRAME_CACHE
            && let Some(old_key) = self.video_frame_order.pop_front()
        {
            self.video_frames.remove(&old_key);
        }
        self.video_frame_order.push_back(key.clone());
        self.video_frames.insert(key, Arc::clone(&pm));
        Ok(Some(pm))
    }
}

fn straight_rgba_to_pixmap(w: u32, h: u32, rgba: &[u8]) -> Result<Pixmap> {
    let mut pm =
        Pixmap::new(w, h).ok_or_else(|| anyhow::anyhow!("failed to allocate pixmap {w}x{h}"))?;
    let dst = pm.data_mut();
    for (src_px, dst_px) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = src_px[3] as u16;
        dst_px[0] = ((src_px[0] as u16 * a + 127) / 255) as u8;
        dst_px[1] = ((src_px[1] as u16 * a + 127) / 255) as u8;
        dst_px[2] = ((src_px[2] as u16 * a + 127) / 255) as u8;
        dst_px[3] = src_px[3];
    }
    Ok(pm)
}

fn resolve_sandboxed_overlay_file(
    registry: &AssetRegistry,
    rel_path: &str,
    kind: &str,
) -> Result<PathBuf> {
    let p = Path::new(rel_path);
    if p.is_absolute() || rel_path.contains('\0') {
        bail!("{kind}: path must be relative inside scene dir or --assets-dir: {rel_path:?}");
    }
    for comp in p.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            bail!("{kind}: parent traversal '..' is disallowed: {rel_path:?}");
        }
    }
    let mut searched = Vec::new();
    for root in registry.allowed_roots() {
        let candidate = root.join(p);
        searched.push(candidate.display().to_string());
        if candidate.is_file() {
            let canon = candidate.canonicalize().with_context(|| {
                format!("{kind}: failed to canonicalize {}", candidate.display())
            })?;
            let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            if !canon.starts_with(&root_canon) {
                bail!("{kind}: symlink escapes allowed root: {rel_path:?}");
            }
            return Ok(canon);
        }
    }
    bail!(
        "{kind}: file not found {rel_path:?} (searched: {})",
        searched.join(", ")
    );
}

fn resolve_font_path(
    spec: &str,
    fonts_dir: Option<&Path>,
    registry: Option<&AssetRegistry>,
) -> Result<PathBuf> {
    if let Some(reg) = registry {
        let p = Path::new(spec);
        if !p.is_absolute()
            && let Ok(found) = resolve_sandboxed_overlay_file(reg, spec, "font")
        {
            return Ok(found);
        }
    }
    if let Some(dir) = fonts_dir {
        let cand = dir.join(spec);
        if cand.is_file() {
            return Ok(cand);
        }
    }
    let direct = PathBuf::from(spec);
    if direct.is_file() {
        return Ok(direct);
    }
    if let Some(found) = search_system_fonts(Some(spec)) {
        return Ok(found);
    }
    bail!("font not found: {spec:?}")
}

fn load_system_default_font() -> Option<FontArc> {
    static DEFAULT_FONT: OnceLock<Option<FontArc>> = OnceLock::new();
    DEFAULT_FONT
        .get_or_init(|| {
            let path = search_system_fonts(None)?;
            let bytes = std::fs::read(&path).ok()?;
            FontArc::try_from_vec(bytes).ok()
        })
        .clone()
}

fn search_system_fonts(query: Option<&str>) -> Option<PathBuf> {
    let q_lower = query.map(str::to_ascii_lowercase);
    let preferred_names = [
        "DejaVuSans.ttf",
        "LiberationSans-Regular.ttf",
        "NotoSans-Regular.ttf",
        "Inter-Regular.ttf",
        "FreeSans.ttf",
        "Arial.ttf",
        "Helvetica.ttc",
        "segoeui.ttf",
    ];
    let mut dirs: Vec<PathBuf> = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
        PathBuf::from("/run/current-system/sw/share/fonts"),
        PathBuf::from("/System/Library/Fonts"),
        PathBuf::from("/Library/Fonts"),
        PathBuf::from(r"C:\Windows\Fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/fonts"));
    }

    let mut fallback: Option<PathBuf> = None;
    for dir in &dirs {
        if let Some(found) =
            find_font_in_dir(dir, q_lower.as_deref(), &preferred_names, &mut fallback, 0)
        {
            return Some(found);
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(entries) = std::fs::read_dir("/nix/store") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if !(s.contains("dejavu-fonts")
                || s.contains("liberation-fonts")
                || s.contains("noto-fonts-20"))
            {
                continue;
            }
            if s.ends_with(".drv") || s.contains("fish-completions") || s.contains("emoji") {
                continue;
            }
            let p = entry.path().join("share/fonts");
            if p.is_dir()
                && let Some(found) =
                    find_font_in_dir(&p, q_lower.as_deref(), &preferred_names, &mut fallback, 0)
            {
                return Some(found);
            }
        }
    }
    fallback
}

fn find_font_in_dir(
    dir: &Path,
    query: Option<&str>,
    preferred: &[&str],
    fallback: &mut Option<PathBuf>,
    depth: usize,
) -> Option<PathBuf> {
    if depth > 4 || !dir.is_dir() {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_font_in_dir(&p, query, preferred, fallback, depth + 1) {
                return Some(found);
            }
            continue;
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext != "ttf" && ext != "otf" {
            continue;
        }
        let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if let Some(q) = query {
            if fname.to_ascii_lowercase().contains(q) {
                return Some(p);
            }
        } else {
            if preferred
                .iter()
                .any(|pref| fname.eq_ignore_ascii_case(pref))
            {
                return Some(p);
            }
            if fallback.is_none() {
                *fallback = Some(p);
            }
        }
    }
    None
}

/// Alpha-composite a premultiplied-alpha `tiny_skia::Pixmap` over a straight RGBA8 frame buffer.
pub fn composite_pixmap_over_rgba(dst_rgba: &mut [u8], width: u32, height: u32, overlay: &Pixmap) {
    debug_assert_eq!(overlay.width(), width);
    debug_assert_eq!(overlay.height(), height);
    let len = (width as usize) * (height as usize) * 4;
    if dst_rgba.len() < len {
        return;
    }
    let src = overlay.data();
    for (s, d) in src[..len]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst_rgba[..len].as_chunks_mut::<4>().0.iter_mut())
    {
        let sa = s[3];
        if sa == 0 {
            continue;
        }
        if sa == 255 {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
            continue;
        }
        let inv = (255 - sa) as u16;
        d[0] = s[0].saturating_add(((d[0] as u16 * inv + 127) / 255) as u8);
        d[1] = s[1].saturating_add(((d[1] as u16 * inv + 127) / 255) as u8);
        d[2] = s[2].saturating_add(((d[2] as u16 * inv + 127) / 255) as u8);
        d[3] = sa.saturating_add(((d[3] as u16 * inv + 127) / 255) as u8);
    }
}

/// Convert a `0xRRGGBB` / `0xAARRGGBB` integer or `#rrggbb` / `#rrggbbaa` string into `[r, g, b, a]`.
pub fn parse_rgba_hex(hex: u32, default_alpha: u8) -> [u8; 4] {
    if hex > 0x00FF_FFFF {
        [
            ((hex >> 16) & 0xFF) as u8,
            ((hex >> 8) & 0xFF) as u8,
            (hex & 0xFF) as u8,
            ((hex >> 24) & 0xFF) as u8,
        ]
    } else {
        [
            ((hex >> 16) & 0xFF) as u8,
            ((hex >> 8) & 0xFF) as u8,
            (hex & 0xFF) as u8,
            default_alpha,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compositing_premultiplied_over_straight_rgba() {
        let mut frame = vec![100u8, 100, 100, 255];
        let mut pm = Pixmap::new(1, 1).unwrap();
        // Premultiplied 50% red: (128, 0, 0, 128)
        let d = pm.data_mut();
        d[0] = 128;
        d[1] = 0;
        d[2] = 0;
        d[3] = 128;
        composite_pixmap_over_rgba(&mut frame, 1, 1, &pm);
        assert!(frame[0] > 165 && frame[0] < 190);
        assert!(frame[1] > 40 && frame[1] < 60);
        assert_eq!(frame[3], 255);
    }
}
