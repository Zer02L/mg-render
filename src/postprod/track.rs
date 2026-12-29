//! Lightweight pure-Rust 2D pyramidal Lucas–Kanade point tracker with forward–backward checks,
//! ZNCC template drift rejection, and local occlusion re-acquisition.
//! Produces simplified `[u, v, dx, dy]` (or pixel-space `[px, py, dx, dy]`) keyframes for `PostParams`.

use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug)]
pub struct TrackConfig {
    /// Half-width of square patch in pixels (`window = 2 * win_radius + 1`).
    pub win_radius: usize,
    /// Number of pyramid levels (`1..=5`, level 0 is full tracking resolution).
    pub levels: usize,
    /// Max Lucas–Kanade Gauss–Newton iterations per pyramid level.
    pub max_iters: usize,
    /// Maximum allowed forward–backward round-trip error in tracking pixels.
    pub max_fb_error: f32,
}

impl Default for TrackConfig {
    fn default() -> Self {
        Self {
            win_radius: 7,
            levels: 3,
            max_iters: 12,
            max_fb_error: 2.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct TrackStep {
    pub x: f32,
    pub y: f32,
    pub fb_error: f32,
    pub confidence: f32,
    pub lost: bool,
}

/// Reusable scratch buffers for `lk_level` so per-frame tracking avoids heap churn.
#[derive(Default, Clone, Debug)]
pub struct LkScratch {
    tpl: Vec<(f32, f32, f32)>,
    gix: Vec<f32>,
    giy: Vec<f32>,
}

impl LkScratch {
    pub fn with_capacity(win_radius: usize) -> Self {
        let side = win_radius * 2 + 1;
        let cap = side * side;
        Self {
            tpl: Vec::with_capacity(cap),
            gix: Vec::with_capacity(cap),
            giy: Vec::with_capacity(cap),
        }
    }
}

/// Zero-mean normalized template patch captured at the anchor frame for drift detection & re-acquisition.
#[derive(Clone, Debug)]
pub struct TemplatePatch {
    win_radius: usize,
    side: usize,
    zero_mean: Vec<f32>,
    norm: f32,
}

impl TemplatePatch {
    pub fn capture(level: &GrayLevel, cx: f32, cy: f32, win_radius: usize) -> Option<Self> {
        let r = win_radius as isize;
        let side = win_radius * 2 + 1;
        let mut samples = Vec::with_capacity(side * side);
        let mut sum = 0.0_f64;
        for dy in -r..=r {
            for dx in -r..=r {
                let v = level.sample_bilinear(cx + dx as f32, cy + dy as f32);
                samples.push(v);
                sum += v as f64;
            }
        }
        let n = samples.len();
        if n < 9 {
            return None;
        }
        let mean = (sum / n as f64) as f32;
        let mut energy = 0.0_f64;
        for v in &mut samples {
            *v -= mean;
            energy += (*v as f64) * (*v as f64);
        }
        let norm = energy.sqrt() as f32;
        if norm < 1e-3 {
            return None;
        }
        Some(Self {
            win_radius,
            side,
            zero_mean: samples,
            norm,
        })
    }

    /// Zero-mean normalized cross-correlation in `[-1.0, 1.0]` at `(cx, cy)` (affine brightness/contrast invariant).
    pub fn zncc_at(&self, level: &GrayLevel, cx: f32, cy: f32) -> f32 {
        let r = self.win_radius as isize;
        let n = self.side * self.side;
        if n == 0 || self.norm < 1e-3 {
            return 0.0;
        }
        let mut sum = 0.0_f64;
        let mut idx = 0usize;
        let mut dot = 0.0_f64;
        let mut energy = 0.0_f64;
        for dy in -r..=r {
            for dx in -r..=r {
                let v = level.sample_bilinear(cx + dx as f32, cy + dy as f32) as f64;
                sum += v;
                dot += v * self.zero_mean[idx] as f64;
                energy += v * v;
                idx += 1;
            }
        }
        let mean = sum / n as f64;
        let var = (energy - n as f64 * mean * mean).max(0.0);
        let denom = self.norm as f64 * var.sqrt();
        if denom < 1e-5 {
            return 0.0;
        }
        // Note: sum(zero_mean[idx] * mean) == 0, so dot already equals centered dot product.
        (dot / denom).clamp(-1.0, 1.0) as f32
    }
}

#[derive(Clone, Debug)]
pub struct GrayLevel {
    pub width: usize,
    pub height: usize,
    pub data: Vec<f32>,
}

impl GrayLevel {
    pub fn from_rgba(width: usize, height: usize, rgba: &[u8]) -> Self {
        let count = width * height;
        let mut data = Vec::with_capacity(count);
        for px in rgba.as_chunks::<4>().0.iter().take(count) {
            let l = (0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32) / 255.0;
            data.push(l);
        }
        Self {
            width,
            height,
            data,
        }
    }

    /// 2× downsample with separable 3-tap binomial `[1, 2, 1] / 4` anti-aliasing blur.
    pub fn downsample_2x(&self) -> Self {
        let w = self.width;
        let h = self.height;
        let nw = (w / 2).max(1);
        let nh = (h / 2).max(1);
        let mut data = Vec::with_capacity(nw * nh);
        for y in 0..nh {
            let cy = (y * 2).min(h - 1);
            let ym = cy.saturating_sub(1);
            let yp = (cy + 1).min(h - 1);
            for x in 0..nw {
                let cx = (x * 2).min(w - 1);
                let xm = cx.saturating_sub(1);
                let xp = (cx + 1).min(w - 1);
                let top =
                    self.data[ym * w + xm] + 2.0 * self.data[ym * w + cx] + self.data[ym * w + xp];
                let mid =
                    self.data[cy * w + xm] + 2.0 * self.data[cy * w + cx] + self.data[cy * w + xp];
                let bot =
                    self.data[yp * w + xm] + 2.0 * self.data[yp * w + cx] + self.data[yp * w + xp];
                data.push((top + 2.0 * mid + bot) * (1.0 / 16.0));
            }
        }
        Self {
            width: nw,
            height: nh,
            data,
        }
    }

    #[inline]
    pub fn sample_bilinear(&self, x: f32, y: f32) -> f32 {
        let x = x.clamp(0.0, (self.width - 1) as f32);
        let y = y.clamp(0.0, (self.height - 1) as f32);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let w = self.width;
        let a = self.data[y0 * w + x0];
        let b = self.data[y0 * w + x1];
        let c = self.data[y1 * w + x0];
        let d = self.data[y1 * w + x1];
        let top = a + (b - a) * fx;
        let bot = c + (d - c) * fx;
        top + (bot - top) * fy
    }
}

#[derive(Clone, Debug)]
pub struct GrayPyramid {
    pub levels: Vec<GrayLevel>,
}

impl GrayPyramid {
    pub fn from_rgba(width: usize, height: usize, rgba: &[u8], num_levels: usize) -> Self {
        let n = num_levels.clamp(1, 5);
        let mut levels = Vec::with_capacity(n);
        levels.push(GrayLevel::from_rgba(width, height, rgba));
        for i in 1..n {
            let prev = &levels[i - 1];
            if prev.width < 16 || prev.height < 16 {
                break;
            }
            levels.push(prev.downsample_2x());
        }
        Self { levels }
    }
}

/// Run single-level Lucas–Kanade starting from initial guess `(gx, gy)` in `next`.
/// Returns `Some((nx, ny, min_eig))` on convergence/valid texture, or `None` if flat/out-of-bounds.
#[allow(
    clippy::too_many_arguments,
    reason = "pyramidal Lucas-Kanade tracker keeps explicit window/scratch args"
)]
fn lk_level(
    prev: &GrayLevel,
    next: &GrayLevel,
    px: f32,
    py: f32,
    gx: f32,
    gy: f32,
    win_radius: usize,
    max_iters: usize,
    scratch: &mut LkScratch,
) -> Option<(f32, f32, f32)> {
    let r = win_radius as isize;
    let pw = prev.width as f32;
    let ph = prev.height as f32;
    if px < 1.0 || py < 1.0 || px > pw - 2.0 || py > ph - 2.0 {
        return None;
    }

    // Build structure tensor G = sum([Ix^2, Ix*Iy; Ix*Iy, Iy^2]) and reuse cached scratch buffers.
    scratch.tpl.clear();
    scratch.gix.clear();
    scratch.giy.clear();
    let mut gxx = 0.0_f64;
    let mut gxy = 0.0_f64;
    let mut gyy = 0.0_f64;

    for dy in -r..=r {
        for dx in -r..=r {
            let sx = px + dx as f32;
            let sy = py + dy as f32;
            if sx < 1.0 || sy < 1.0 || sx > pw - 2.0 || sy > ph - 2.0 {
                continue;
            }
            let i0 = prev.sample_bilinear(sx, sy);
            let ix =
                0.5 * (prev.sample_bilinear(sx + 1.0, sy) - prev.sample_bilinear(sx - 1.0, sy));
            let iy =
                0.5 * (prev.sample_bilinear(sx, sy + 1.0) - prev.sample_bilinear(sx, sy - 1.0));
            scratch.tpl.push((dx as f32, dy as f32, i0));
            scratch.gix.push(ix);
            scratch.giy.push(iy);
            gxx += (ix as f64) * (ix as f64);
            gxy += (ix as f64) * (iy as f64);
            gyy += (iy as f64) * (iy as f64);
        }
    }

    if scratch.tpl.len() < 9 {
        return None;
    }

    let det = gxx * gyy - gxy * gxy;
    let trace = gxx + gyy;
    let disc = ((gxx - gyy) * (gxx - gyy) + 4.0 * gxy * gxy).sqrt();
    let min_eig = 0.5 * (trace - disc);
    // Reject nearly flat or pure-edge patches with insufficient 2D corner energy.
    if det <= 1e-6 || min_eig / (scratch.tpl.len() as f64) < 1e-5 {
        return None;
    }

    let inv_det = 1.0 / det;
    let mut cx = gx;
    let mut cy = gy;
    let nw = next.width as f32;
    let nh = next.height as f32;

    for _ in 0..max_iters {
        let mut bx = 0.0_f64;
        let mut by = 0.0_f64;
        for (idx, &(dx, dy, i0)) in scratch.tpl.iter().enumerate() {
            let nx = cx + dx;
            let ny = cy + dy;
            if nx < 0.0 || ny < 0.0 || nx > nw - 1.0 || ny > nh - 1.0 {
                return None;
            }
            let it = (next.sample_bilinear(nx, ny) - i0) as f64;
            bx += (scratch.gix[idx] as f64) * it;
            by += (scratch.giy[idx] as f64) * it;
        }
        // Step = -G^-1 * b
        let step_x = (-gyy * bx + gxy * by) * inv_det;
        let step_y = (gxy * bx - gxx * by) * inv_det;
        if !step_x.is_finite() || !step_y.is_finite() {
            return None;
        }
        cx += step_x as f32;
        cy += step_y as f32;
        if cx < 1.0 || cy < 1.0 || cx > nw - 2.0 || cy > nh - 2.0 {
            return None;
        }
        if step_x * step_x + step_y * step_y < 1e-4 {
            break;
        }
    }

    Some((cx, cy, (min_eig / (scratch.tpl.len() as f64)) as f32))
}

/// Coarse-to-fine pyramidal Lucas–Kanade tracking from `prev` to `next`.
fn lk_pyramid(
    prev: &GrayPyramid,
    next: &GrayPyramid,
    x: f32,
    y: f32,
    cfg: &TrackConfig,
    scratch: &mut LkScratch,
) -> Option<(f32, f32, f32)> {
    let n = prev.levels.len().min(next.levels.len());
    if n == 0 {
        return None;
    }
    let top = n - 1;
    let init_scale = 1.0 / ((1usize << top) as f32);
    let mut gx = x * init_scale;
    let mut gy = y * init_scale;
    let mut last_eig = 0.0_f32;

    for lvl in (0..=top).rev() {
        let scale = 1.0 / ((1usize << lvl) as f32);
        let px = x * scale;
        let py = y * scale;
        let (nx, ny, eig) = lk_level(
            &prev.levels[lvl],
            &next.levels[lvl],
            px,
            py,
            gx,
            gy,
            cfg.win_radius,
            cfg.max_iters,
            scratch,
        )?;
        last_eig = eig;
        if lvl > 0 {
            gx = nx * 2.0;
            gy = ny * 2.0;
        } else {
            gx = nx;
            gy = ny;
        }
    }
    Some((gx, gy, last_eig))
}

/// Track `(x, y)` from `prev` to `next` using pyramidal LK plus forward–backward consistency check.
#[cfg(test)]
pub fn track_pair_fb(
    prev: &GrayPyramid,
    next: &GrayPyramid,
    x: f32,
    y: f32,
    cfg: &TrackConfig,
) -> TrackStep {
    let mut scratch = LkScratch::with_capacity(cfg.win_radius);
    track_pair_fb_with_scratch(prev, next, x, y, cfg, &mut scratch)
}

/// Same as [`track_pair_fb`], reusing caller-owned [`LkScratch`] buffers across frames.
pub fn track_pair_fb_with_scratch(
    prev: &GrayPyramid,
    next: &GrayPyramid,
    x: f32,
    y: f32,
    cfg: &TrackConfig,
    scratch: &mut LkScratch,
) -> TrackStep {
    let Some((fx, fy, _eig)) = lk_pyramid(prev, next, x, y, cfg, scratch) else {
        return TrackStep {
            x,
            y,
            fb_error: f32::INFINITY,
            confidence: 0.0,
            lost: true,
        };
    };

    let Some((bx, by, _)) = lk_pyramid(next, prev, fx, fy, cfg, scratch) else {
        return TrackStep {
            x: fx,
            y: fy,
            fb_error: f32::INFINITY,
            confidence: 0.0,
            lost: true,
        };
    };

    let fb_error = ((bx - x) * (bx - x) + (by - y) * (by - y)).sqrt();
    let max_err = cfg.max_fb_error.max(0.01);
    let lost = !fb_error.is_finite() || fb_error > max_err;
    let confidence = if lost {
        0.0
    } else {
        (1.0 - fb_error / max_err).clamp(0.0, 1.0)
    };

    TrackStep {
        x: fx,
        y: fy,
        fb_error,
        confidence,
        lost,
    }
}

/// Attempt to re-acquire a lost target inside a square neighborhood of `search_radius` pixels
/// using coarse-step ZNCC search followed by 1-pixel refinement against `template`.
pub fn reacquire_point(
    level: &GrayLevel,
    template: &TemplatePatch,
    last_x: f32,
    last_y: f32,
    search_radius: usize,
    min_zncc: f32,
) -> Option<(f32, f32, f32)> {
    let r = search_radius as isize;
    let margin = template.win_radius as f32 + 1.0;
    let max_x = level.width as f32 - 1.0 - margin;
    let max_y = level.height as f32 - 1.0 - margin;
    if max_x < margin || max_y < margin {
        return None;
    }

    let coarse_step = 3isize;
    let mut best_score = min_zncc - 0.12;
    let mut best_pos: Option<(f32, f32)> = None;

    for dy in (-r..=r).step_by(coarse_step as usize) {
        let cy = last_y + dy as f32;
        if cy < margin || cy > max_y {
            continue;
        }
        for dx in (-r..=r).step_by(coarse_step as usize) {
            let cx = last_x + dx as f32;
            if cx < margin || cx > max_x {
                continue;
            }
            let score = template.zncc_at(level, cx, cy);
            if score > best_score {
                best_score = score;
                best_pos = Some((cx, cy));
            }
        }
    }

    let (bx, by) = best_pos?;
    let mut refined_score = best_score;
    let mut refined_pos = (bx, by);
    for dy in -coarse_step..=coarse_step {
        let cy = by + dy as f32;
        if cy < margin || cy > max_y {
            continue;
        }
        for dx in -coarse_step..=coarse_step {
            let cx = bx + dx as f32;
            if cx < margin || cx > max_x {
                continue;
            }
            let score = template.zncc_at(level, cx, cy);
            if score > refined_score {
                refined_score = score;
                refined_pos = (cx, cy);
            }
        }
    }

    if refined_score >= min_zncc {
        Some((refined_pos.0, refined_pos.1, refined_score))
    } else {
        None
    }
}

fn round5(v: f32) -> f32 {
    (v * 100_000.0).round() / 100_000.0
}

/// Serialize simplified track keyframes into a `params.json` object accepted by `PostParams`.
/// Each keyframe stores `[x, y, dx, dy]` where `(x, y)` is normalized UV (or pixels if `--pixels`)
/// and `(dx, dy)` is displacement relative to the initial point.
pub fn build_track_params_json(slot_name: &str, keyframes: &[(usize, [f32; 4])]) -> Value {
    let kfs: Vec<Value> = keyframes
        .iter()
        .map(|&(frame, vals)| {
            json!({
                "frame": frame,
                "value": [
                    round5(vals[0]),
                    round5(vals[1]),
                    round5(vals[2]),
                    round5(vals[3]),
                ]
            })
        })
        .collect();
    let mut obj = serde_json::Map::new();
    obj.insert(
        slot_name.to_string(),
        json!({ "easing": "linear", "keyframes": kfs }),
    );
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postprod::PostParams;

    fn make_textured_rgba(w: usize, h: usize, shift_x: f32, shift_y: f32) -> Vec<u8> {
        let mut out = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 - shift_x;
                let fy = y as f32 - shift_y;
                // Bright crisp corner / Gaussian blob pattern with fine texture around (64, 48).
                let dx = fx - 64.0;
                let dy = fy - 48.0;
                let blob = (-((dx * dx + dy * dy) / 72.0)).exp();
                let checker = ((fx * 0.35).sin() * (fy * 0.35).cos()) * 0.2 + 0.2;
                let v = ((blob * 0.7 + checker * 0.6).clamp(0.0, 1.0) * 255.0) as u8;
                let i = (y * w + x) * 4;
                out[i] = v;
                out[i + 1] = v;
                out[i + 2] = v;
                out[i + 3] = 255;
            }
        }
        out
    }

    #[test]
    fn tracks_synthetic_translation_with_subpixel_accuracy() {
        let w = 128;
        let h = 96;
        let cfg = TrackConfig::default();
        let mut scratch = LkScratch::with_capacity(cfg.win_radius);
        let mut prev = GrayPyramid::from_rgba(w, h, &make_textured_rgba(w, h, 0.0, 0.0), 3);
        let tpl = TemplatePatch::capture(&prev.levels[0], 64.0, 48.0, cfg.win_radius).unwrap();
        let mut px = 64.0_f32;
        let mut py = 48.0_f32;

        for step in 1..=8 {
            let sx = step as f32 * 2.25;
            let sy = step as f32 * -1.1;
            let next = GrayPyramid::from_rgba(w, h, &make_textured_rgba(w, h, sx, sy), 3);
            let res = track_pair_fb_with_scratch(&prev, &next, px, py, &cfg, &mut scratch);
            assert!(!res.lost, "step {step} unexpectedly lost: {res:?}");
            assert!(
                res.fb_error < 0.25,
                "step {step} fb_error too high: {}",
                res.fb_error
            );
            let zncc = tpl.zncc_at(&next.levels[0], res.x, res.y);
            assert!(zncc > 0.9, "step {step} unexpected ZNCC drop: {zncc}");
            px = res.x;
            py = res.y;
            let err_x = (px - (64.0 + sx)).abs();
            let err_y = (py - (48.0 + sy)).abs();
            assert!(
                err_x < 0.35 && err_y < 0.35,
                "step {step}: expected ({}, {}), got ({px}, {py})",
                64.0 + sx,
                48.0 + sy
            );
            prev = next;
        }
    }

    #[test]
    fn detects_occlusion_and_reacquires_after_reveal() {
        let w = 128;
        let h = 96;
        let cfg = TrackConfig::default();
        let frame0 = GrayPyramid::from_rgba(w, h, &make_textured_rgba(w, h, 0.0, 0.0), 3);
        let tpl = TemplatePatch::capture(&frame0.levels[0], 64.0, 48.0, cfg.win_radius).unwrap();

        let flat = vec![32u8; w * h * 4];
        let occ = GrayPyramid::from_rgba(w, h, &flat, 3);
        let res = track_pair_fb(&frame0, &occ, 64.0, 48.0, &cfg);
        assert!(res.lost, "flat occlusion frame should report lost");
        assert_eq!(res.confidence, 0.0);
        assert!(reacquire_point(&occ.levels[0], &tpl, 64.0, 48.0, 24, 0.72).is_none());

        let shifted = GrayPyramid::from_rgba(w, h, &make_textured_rgba(w, h, 10.0, -6.0), 3);
        let hit = reacquire_point(&shifted.levels[0], &tpl, 64.0, 48.0, 24, 0.72)
            .expect("should reacquire shifted pattern");
        assert!((hit.0 - 74.0).abs() <= 1.0 && (hit.1 - 42.0).abs() <= 1.0);
        assert!(hit.2 > 0.9);
    }

    #[test]
    fn zncc_rejects_unrelated_textured_occluder() {
        let w = 128;
        let h = 96;
        let frame0 = GrayLevel::from_rgba(w, h, &make_textured_rgba(w, h, 0.0, 0.0));
        let tpl = TemplatePatch::capture(&frame0, 64.0, 48.0, 7).unwrap();
        let mut inverted = vec![0u8; w * h * 4];
        let base = make_textured_rgba(w, h, 0.0, 0.0);
        for (dst, src) in inverted
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(base.as_chunks::<4>().0.iter())
        {
            let v = 255 - src[0];
            dst.copy_from_slice(&[v, v, v, 255]);
        }
        let inv_lvl = GrayLevel::from_rgba(w, h, &inverted);
        assert!(tpl.zncc_at(&inv_lvl, 64.0, 48.0) < 0.0);
    }

    #[test]
    fn params_json_parses_with_postparams() {
        let val = build_track_params_json(
            "params0",
            &[(0, [0.5, 0.5, 0.0, 0.0]), (24, [0.6, 0.45, 0.1, -0.05])],
        );
        let s = serde_json::to_string(&val).unwrap();
        let parsed = PostParams::parse_json(&s, "test:track.json").unwrap();
        let mid = parsed.eval(12, 0.5, 24.0);
        assert!((mid[0][0] - 0.55).abs() < 1e-3);
        assert!((mid[0][1] - 0.475).abs() < 1e-3);
    }
}
