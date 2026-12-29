use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::cli::{SCHEMA_VERSION, TrackArgs};
use crate::inspect::write_png_rgba;
use crate::postprod::{
    GrayPyramid, LkScratch, TemplatePatch, TrackConfig, build_track_params_json, reacquire_point,
    simplify_keyframes_rdp, track_pair_fb_with_scratch,
};
use crate::video::{VideoReader, VideoReaderConfig, find_ffmpeg_ffprobe, probe_input_video};

use super::{check_no_overwrite, parse_slot_name, write_file_atomic};

const MIN_TRACK_ZNCC: f32 = 0.40;
const MIN_REACQUIRE_ZNCC: f32 = 0.72;
const REACQUIRE_RADIUS_PX: usize = 36;
const REACQUIRE_RADIUS_STEP_PX: usize = 6;
const REACQUIRE_MAX_RADIUS_PX: usize = 64;
const REACQUIRE_VEL_MAX_FRAMES: f32 = 6.0;

fn predict_reacquire_window(
    cur_x: f32,
    cur_y: f32,
    vel_x: f32,
    vel_y: f32,
    lost_streak: usize,
    width: u32,
    height: u32,
) -> (f32, f32, usize) {
    let lead = (lost_streak as f32).min(REACQUIRE_VEL_MAX_FRAMES);
    let pred_x = (cur_x + vel_x * lead).clamp(0.0, width.saturating_sub(1) as f32);
    let pred_y = (cur_y + vel_y * lead).clamp(0.0, height.saturating_sub(1) as f32);
    let radius = (REACQUIRE_RADIUS_PX + lost_streak.saturating_sub(1) * REACQUIRE_RADIUS_STEP_PX)
        .min(REACQUIRE_MAX_RADIUS_PX);
    (pred_x, pred_y, radius)
}

#[derive(Serialize)]
struct TrackReport {
    schema_version: u32,
    ok: bool,
    input: String,
    out_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    debug_out: Option<String>,
    slot: String,
    mode: &'static str,
    space: &'static str,
    start_frame: usize,
    frame_count: usize,
    tracked_frames: usize,
    lost_frames: usize,
    reacquired_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_lost_frame: Option<usize>,
    template_ok: bool,
    keyframe_count: usize,
    compression_ratio: f64,
    start_point: [f32; 2],
    end_point: [f32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    start_point2: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_point2: Option<[f32; 2]>,
    max_fb_error: f32,
    track_resolution: [u32; 2],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
    example_command: String,
}

struct PointTracker {
    x: f32,
    y: f32,
    vel_x: f32,
    vel_y: f32,
    anchor_tpl: Option<TemplatePatch>,
    is_lost: bool,
    lost_streak: usize,
    tracked_frames: usize,
    lost_frames: usize,
    reacquired_count: usize,
    first_lost_frame: Option<usize>,
    max_fb_error: f32,
}

impl PointTracker {
    fn new(x: f32, y: f32) -> Self {
        Self {
            x,
            y,
            vel_x: 0.0,
            vel_y: 0.0,
            anchor_tpl: None,
            is_lost: false,
            lost_streak: 0,
            tracked_frames: 0,
            lost_frames: 0,
            reacquired_count: 0,
            first_lost_frame: None,
            max_fb_error: 0.0,
        }
    }

    fn init_anchor(&mut self, level0: &crate::postprod::GrayLevel, win_radius: usize) -> bool {
        self.tracked_frames += 1;
        self.anchor_tpl = TemplatePatch::capture(level0, self.x, self.y, win_radius);
        self.anchor_tpl.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        prev: &GrayPyramid,
        pyr: &GrayPyramid,
        cfg: &TrackConfig,
        scratch: &mut LkScratch,
        frame_idx: usize,
        tw: u32,
        th: u32,
    ) {
        if !self.is_lost {
            let s = track_pair_fb_with_scratch(prev, pyr, self.x, self.y, cfg, scratch);
            let drifted = !s.lost
                && self
                    .anchor_tpl
                    .as_ref()
                    .is_some_and(|tpl| tpl.zncc_at(&pyr.levels[0], s.x, s.y) < MIN_TRACK_ZNCC);
            if s.lost || drifted {
                self.is_lost = true;
                self.lost_frames += 1;
                self.lost_streak = 1;
                if self.first_lost_frame.is_none() {
                    self.first_lost_frame = Some(frame_idx);
                }
            } else {
                let dx = s.x - self.x;
                let dy = s.y - self.y;
                self.vel_x = 0.6 * self.vel_x + 0.4 * dx;
                self.vel_y = 0.6 * self.vel_y + 0.4 * dy;
                self.x = s.x;
                self.y = s.y;
                self.tracked_frames += 1;
                self.max_fb_error = self.max_fb_error.max(s.fb_error);
            }
        } else if let Some(ref tpl) = self.anchor_tpl {
            let (pred_x, pred_y, search_radius) = predict_reacquire_window(
                self.x,
                self.y,
                self.vel_x,
                self.vel_y,
                self.lost_streak,
                tw,
                th,
            );
            if let Some((rx, ry, _score)) = reacquire_point(
                &pyr.levels[0],
                tpl,
                pred_x,
                pred_y,
                search_radius,
                MIN_REACQUIRE_ZNCC,
            ) {
                self.x = rx;
                self.y = ry;
                self.vel_x = 0.0;
                self.vel_y = 0.0;
                self.lost_streak = 0;
                self.is_lost = false;
                self.reacquired_count += 1;
                self.tracked_frames += 1;
            } else {
                self.lost_frames += 1;
                self.lost_streak += 1;
            }
        } else {
            self.lost_frames += 1;
            self.lost_streak += 1;
        }
    }
}

fn unwrap_angle_delta(prev_delta: f32, cur_raw: f32, start_angle: f32) -> f32 {
    let target = cur_raw - start_angle;
    let mut diff = target - prev_delta;
    while diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    }
    while diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    prev_delta + diff
}

fn shell_quote_arg(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@')
        })
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

fn parse_point(spec: &str, width: u32, height: u32) -> Result<(f32, f32)> {
    let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
    if parts.len() != 2 {
        bail!("--point expects `x,y` (got {spec:?})");
    }
    let px: f32 = parts[0]
        .parse()
        .with_context(|| format!("invalid x in --point: {:?}", parts[0]))?;
    let py: f32 = parts[1]
        .parse()
        .with_context(|| format!("invalid y in --point: {:?}", parts[1]))?;
    if !px.is_finite()
        || !py.is_finite()
        || px < 0.0
        || py < 0.0
        || px >= width as f32
        || py >= height as f32
    {
        bail!("--point ({px},{py}) outside video bounds ({width}x{height})");
    }
    Ok((px, py))
}

fn compute_track_size(src_w: u32, src_h: u32, max_width: u32) -> (u32, u32, bool) {
    if src_w <= max_width || max_width == 0 {
        return (src_w, src_h, false);
    }
    let scale = max_width as f64 / src_w as f64;
    let tw = max_width.max(16);
    let th = ((src_h as f64 * scale).round() as u32).max(16);
    (tw, th, true)
}

fn put_px(rgba: &mut [u8], w: usize, h: usize, x: isize, y: isize, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= w as isize || y >= h as isize {
        return;
    }
    let i = (y as usize * w + x as usize) * 4;
    rgba[i..i + 4].copy_from_slice(&color);
}

#[allow(clippy::too_many_arguments)]
fn draw_line(rgba: &mut [u8], w: usize, h: usize, x0: f32, y0: f32, x1: f32, y1: f32, c: [u8; 4]) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).ceil() as usize;
    if steps == 0 {
        put_px(rgba, w, h, x0.round() as isize, y0.round() as isize, c);
        return;
    }
    for s in 0..=steps {
        let u = s as f32 / steps as f32;
        let x = (x0 + (x1 - x0) * u).round() as isize;
        let y = (y0 + (y1 - y0) * u).round() as isize;
        for dy in -1..=1 {
            for dx in -1..=1 {
                put_px(rgba, w, h, x + dx, y + dy, c);
            }
        }
    }
}

fn draw_crosshair(rgba: &mut [u8], w: usize, h: usize, cx: f32, cy: f32, r: isize, c: [u8; 4]) {
    let ix = cx.round() as isize;
    let iy = cy.round() as isize;
    for d in -r..=r {
        put_px(rgba, w, h, ix + d, iy, c);
        put_px(rgba, w, h, ix, iy + d, c);
    }
}

pub(crate) fn cmd_track(args: TrackArgs) -> Result<()> {
    let slot_name = parse_slot_name(&args.slot)?;
    if !args.input.is_file() {
        bail!("input file not found: {}", args.input.display());
    }
    if !args.max_fb_error.is_finite() || args.max_fb_error <= 0.0 {
        bail!("--max-fb-error must be > 0 (got {})", args.max_fb_error);
    }
    if !args.simplify.is_finite() || args.simplify < 0.0 {
        bail!("--simplify must be >= 0 (got {})", args.simplify);
    }
    if args.window < 2 || args.window > 32 {
        bail!("--window must be in 2..=32 (got {})", args.window);
    }
    if args.levels == 0 || args.levels > 5 {
        bail!("--levels must be in 1..=5 (got {})", args.levels);
    }

    let mut outs = vec![args.out.as_path()];
    if let Some(ref dbg) = args.debug_out {
        outs.push(dbg.as_path());
    }
    check_no_overwrite(&outs, args.force)?;

    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
    let meta = probe_input_video(&ffprobe, &args.input)?;
    if let Some(total) = meta.nb_frames
        && args.start as u64 >= total
    {
        bail!("--start {} outside video range 0..{total}", args.start);
    }
    let (src_px, src_py) = parse_point(&args.point, meta.width, meta.height)?;
    let src_p2 = match args.point2.as_deref() {
        Some(spec) => {
            let (p2x, p2y) = parse_point(spec, meta.width, meta.height)?;
            let d = ((p2x - src_px).powi(2) + (p2y - src_py).powi(2)).sqrt();
            if d < 2.0 {
                bail!(
                    "--point2 ({p2x},{p2y}) is too close to --point ({src_px},{src_py}) (distance {d:.2} px < 2.0 px)"
                );
            }
            Some((p2x, p2y))
        }
        None => None,
    };
    let (tw, th, scale_needed) = compute_track_size(meta.width, meta.height, args.max_width);
    let sx = tw as f32 / meta.width as f32;
    let sy = th as f32 / meta.height as f32;
    let inv_sx = meta.width as f32 / tw as f32;
    let inv_sy = meta.height as f32 / th as f32;

    let mut reader = VideoReader::spawn(
        &ffmpeg,
        &args.input,
        &VideoReaderConfig {
            width: tw,
            height: th,
            scale_needed,
            crop: None,
            start_frame: args.start,
            frame_count: args.frames,
            r_frame_rate: meta.r_frame_rate.clone(),
            mask_video: None,
        },
    )?;

    let cfg = TrackConfig {
        win_radius: args.window,
        levels: args.levels,
        max_iters: 12,
        max_fb_error: args.max_fb_error,
    };
    let mut scratch = LkScratch::with_capacity(cfg.win_radius);

    let mut t1 = PointTracker::new(src_px * sx, src_py * sy);
    let mut t2 = src_p2.map(|(p2x, p2y)| PointTracker::new(p2x * sx, p2y * sy));
    let start_out = if args.pixels {
        [src_px, src_py]
    } else {
        [src_px / meta.width as f32, src_py / meta.height as f32]
    };
    let start_out2 = src_p2.map(|(p2x, p2y)| {
        if args.pixels {
            [p2x, p2y]
        } else {
            [p2x / meta.width as f32, p2y / meta.height as f32]
        }
    });
    let init_vec = src_p2.map(|(p2x, p2y)| {
        let dx = p2x - src_px;
        let dy = p2y - src_py;
        (dx.hypot(dy).max(1e-4), dy.atan2(dx))
    });
    let mut prev_angle_delta = 0.0_f32;

    let mut frames: Vec<usize> = Vec::new();
    let mut values: Vec<[f32; 4]> = Vec::new();
    let mut debug_points: Vec<(f32, f32, bool)> = Vec::new();
    let mut debug_points2: Vec<(f32, f32, bool)> = Vec::new();
    let mut debug_rgba: Option<Vec<u8>> = None;

    let mut prev_pyr: Option<GrayPyramid> = None;
    let mut warnings: Vec<String> = Vec::new();
    let mut local_idx = 0usize;

    while let Some(rgba) = reader.next_frame()? {
        let frame_idx = args.start + local_idx;
        let pyr = GrayPyramid::from_rgba(tw as usize, th as usize, &rgba, cfg.levels);

        if let Some(ref prev) = prev_pyr {
            t1.step(prev, &pyr, &cfg, &mut scratch, frame_idx, tw, th);
            if let Some(ref mut p2) = t2 {
                p2.step(prev, &pyr, &cfg, &mut scratch, frame_idx, tw, th);
            }
        } else {
            if !t1.init_anchor(&pyr.levels[0], cfg.win_radius) {
                warnings.push(
                    "initial patch for --point has too little texture contrast; template drift rejection and occlusion re-acquisition are disabled"
                        .to_string(),
                );
            }
            if let Some(ref mut p2) = t2
                && !p2.init_anchor(&pyr.levels[0], cfg.win_radius)
            {
                warnings.push(
                    "initial patch for --point2 has too little texture contrast; template drift rejection and occlusion re-acquisition are disabled"
                        .to_string(),
                );
            }
            if args.debug_out.is_some() {
                debug_rgba = Some(rgba.clone());
            }
        }

        let ox1 = if args.pixels {
            t1.x * inv_sx
        } else {
            t1.x / tw as f32
        };
        let oy1 = if args.pixels {
            t1.y * inv_sy
        } else {
            t1.y / th as f32
        };

        if let (Some(p2), Some((dist0, angle0))) = (&t2, init_vec) {
            let p1_src_x = t1.x * inv_sx;
            let p1_src_y = t1.y * inv_sy;
            let p2_src_x = p2.x * inv_sx;
            let p2_src_y = p2.y * inv_sy;
            let vx = p2_src_x - p1_src_x;
            let vy = p2_src_y - p1_src_y;
            let dist = vx.hypot(vy);
            let scale = dist / dist0;
            let angle = unwrap_angle_delta(prev_angle_delta, vy.atan2(vx), angle0);
            prev_angle_delta = angle;
            let mid_x = 0.5 * (p1_src_x + p2_src_x);
            let mid_y = 0.5 * (p1_src_y + p2_src_y);
            let (mx, my) = if args.pixels {
                (mid_x, mid_y)
            } else {
                (mid_x / meta.width as f32, mid_y / meta.height as f32)
            };
            frames.push(frame_idx);
            values.push([mx, my, scale, angle]);
            debug_points2.push((p2.x, p2.y, p2.is_lost));
        } else {
            frames.push(frame_idx);
            values.push([ox1, oy1, ox1 - start_out[0], oy1 - start_out[1]]);
        }
        debug_points.push((t1.x, t1.y, t1.is_lost));

        prev_pyr = Some(pyr);
        reader.recycle(rgba);
        local_idx += 1;
    }
    reader.finish()?;

    if frames.is_empty() {
        bail!("no frames decoded from {}", args.input.display());
    }

    let simplified = simplify_keyframes_rdp(&frames, &values, args.simplify);
    let params_json = build_track_params_json(slot_name, &simplified);
    let json_text = serde_json::to_string_pretty(&params_json)?;
    write_file_atomic(&args.out, |tmp| {
        std::fs::write(tmp, format!("{json_text}\n").as_bytes())
            .with_context(|| format!("failed to write track params {}", args.out.display()))
    })?;

    if let (Some(dbg_path), Some(mut img)) = (&args.debug_out, debug_rgba) {
        let w = tw as usize;
        let h = th as usize;
        for win in debug_points.windows(2) {
            let (x0, y0, _) = win[0];
            let (x1, y1, lost) = win[1];
            let color = if lost {
                [255, 70, 70, 255]
            } else {
                [60, 240, 170, 255]
            };
            draw_line(&mut img, w, h, x0, y0, x1, y1, color);
        }
        for win in debug_points2.windows(2) {
            let (x0, y0, _) = win[0];
            let (x1, y1, lost) = win[1];
            let color = if lost {
                [255, 110, 70, 255]
            } else {
                [100, 190, 255, 255]
            };
            draw_line(&mut img, w, h, x0, y0, x1, y1, color);
        }
        if let (Some(&(ax, ay, _)), Some(&(bx, by, _))) =
            (debug_points.first(), debug_points2.first())
        {
            draw_line(&mut img, w, h, ax, ay, bx, by, [255, 220, 80, 255]);
        }
        if let Some(&(sx0, sy0, _)) = debug_points.first() {
            draw_crosshair(&mut img, w, h, sx0, sy0, 9, [255, 220, 80, 255]);
        }
        if let Some(&(ex, ey, lost)) = debug_points.last() {
            let col = if lost {
                [255, 60, 60, 255]
            } else {
                [80, 220, 255, 255]
            };
            draw_crosshair(&mut img, w, h, ex, ey, 9, col);
        }
        if let Some(&(ex, ey, lost)) = debug_points2.last() {
            let col = if lost {
                [255, 60, 60, 255]
            } else {
                [160, 120, 255, 255]
            };
            draw_crosshair(&mut img, w, h, ex, ey, 9, col);
        }
        write_png_rgba(dbg_path, tw, th, &img)?;
    }

    let end_p1 = if args.pixels {
        [t1.x * inv_sx, t1.y * inv_sy]
    } else {
        [t1.x / tw as f32, t1.y / th as f32]
    };
    let end_p2 = t2.as_ref().map(|p2| {
        if args.pixels {
            [p2.x * inv_sx, p2.y * inv_sy]
        } else {
            [p2.x / tw as f32, p2.y / th as f32]
        }
    });
    let frame_count = frames.len();
    let keyframe_count = simplified.len();
    let compression_ratio = frame_count as f64 / keyframe_count.max(1) as f64;
    let tracked_frames = t2.as_ref().map_or(t1.tracked_frames, |p2| {
        t1.tracked_frames.min(p2.tracked_frames)
    });
    let lost_frames = t2
        .as_ref()
        .map_or(t1.lost_frames, |p2| t1.lost_frames.max(p2.lost_frames));
    let reacquired_count = t2.as_ref().map_or(t1.reacquired_count, |p2| {
        t1.reacquired_count + p2.reacquired_count
    });
    let first_lost_frame = match (
        t1.first_lost_frame,
        t2.as_ref().and_then(|p| p.first_lost_frame),
    ) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    let template_ok =
        t1.anchor_tpl.is_some() && t2.as_ref().is_none_or(|p2| p2.anchor_tpl.is_some());
    let max_fb_error = t2
        .as_ref()
        .map_or(t1.max_fb_error, |p2| t1.max_fb_error.max(p2.max_fb_error));
    let example_command = format!(
        "mg-render postprod {} --shader fx.wgsl --params {} --out out.mp4",
        shell_quote_arg(&args.input.display().to_string()),
        shell_quote_arg(&args.out.display().to_string())
    );

    let rep = TrackReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        input: args.input.display().to_string(),
        out_path: args.out.display().to_string(),
        debug_out: args.debug_out.as_ref().map(|p| p.display().to_string()),
        slot: slot_name.to_string(),
        mode: if t2.is_some() { "2point" } else { "1point" },
        space: if args.pixels { "pixels" } else { "uv" },
        start_frame: args.start,
        frame_count,
        tracked_frames,
        lost_frames,
        reacquired_count,
        first_lost_frame,
        template_ok,
        keyframe_count,
        compression_ratio,
        start_point: start_out,
        end_point: end_p1,
        start_point2: start_out2,
        end_point2: end_p2,
        max_fb_error,
        track_resolution: [tw, th],
        warnings,
        example_command,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        let re_note = if rep.reacquired_count > 0 {
            format!(" [reacquired {}x]", rep.reacquired_count)
        } else {
            String::new()
        };
        println!(
            "tracked [{}] {tracked_frames}/{frame_count} frames ({} keyframes, {compression_ratio:.1}x RDP) -> {} | ({:.3},{:.3}) -> ({:.3},{:.3}) | max fb_err={max_fb_error:.3}px{}{re_note}",
            rep.mode,
            rep.keyframe_count,
            rep.out_path,
            rep.start_point[0],
            rep.start_point[1],
            rep.end_point[0],
            rep.end_point[1],
            if let Some(fl) = rep.first_lost_frame {
                format!(" [LOST at F{fl:04}]")
            } else {
                String::new()
            }
        );
        for w in &rep.warnings {
            println!("  warning: {w}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reacquire_window_extrapolates_and_grows_within_bounds() {
        let (x1, y1, r1) = predict_reacquire_window(100.0, 50.0, 4.0, -2.0, 1, 200, 120);
        assert!((x1 - 104.0).abs() < 1e-4 && (y1 - 48.0).abs() < 1e-4);
        assert_eq!(r1, REACQUIRE_RADIUS_PX);

        let (x4, y4, r4) = predict_reacquire_window(100.0, 50.0, 4.0, -2.0, 4, 200, 120);
        assert!((x4 - 116.0).abs() < 1e-4 && (y4 - 42.0).abs() < 1e-4);
        assert_eq!(r4, REACQUIRE_RADIUS_PX + 18);

        let (xc, yc, rc) = predict_reacquire_window(190.0, 5.0, 10.0, -10.0, 20, 200, 120);
        assert_eq!((xc, yc), (199.0, 0.0));
        assert_eq!(rc, REACQUIRE_MAX_RADIUS_PX);
    }
}
