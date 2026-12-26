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

#[derive(Serialize)]
struct TrackReport {
    schema_version: u32,
    ok: bool,
    input: String,
    out_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    debug_out: Option<String>,
    slot: String,
    space: &'static str,
    start_frame: usize,
    frame_count: usize,
    tracked_frames: usize,
    lost_frames: usize,
    reacquired_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_lost_frame: Option<usize>,
    keyframe_count: usize,
    compression_ratio: f64,
    start_point: [f32; 2],
    end_point: [f32; 2],
    max_fb_error: f32,
    track_resolution: [u32; 2],
    example_command: String,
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

    let mut cur_x = src_px * sx;
    let mut cur_y = src_py * sy;
    let start_out = if args.pixels {
        [src_px, src_py]
    } else {
        [src_px / meta.width as f32, src_py / meta.height as f32]
    };

    let mut frames: Vec<usize> = Vec::new();
    let mut values: Vec<[f32; 4]> = Vec::new();
    let mut debug_points: Vec<(f32, f32, bool)> = Vec::new();
    let mut debug_rgba: Option<Vec<u8>> = None;

    let mut prev_pyr: Option<GrayPyramid> = None;
    let mut anchor_tpl: Option<TemplatePatch> = None;
    let mut tracked_frames = 0usize;
    let mut lost_frames = 0usize;
    let mut reacquired_count = 0usize;
    let mut first_lost_frame: Option<usize> = None;
    let mut max_fb_error = 0.0_f32;
    let mut local_idx = 0usize;
    let mut is_lost = false;

    while let Some(rgba) = reader.next_frame()? {
        let frame_idx = args.start + local_idx;
        let pyr = GrayPyramid::from_rgba(tw as usize, th as usize, &rgba, cfg.levels);

        if let Some(ref prev) = prev_pyr {
            if !is_lost {
                let step = track_pair_fb_with_scratch(prev, &pyr, cur_x, cur_y, &cfg, &mut scratch);
                let drifted = !step.lost
                    && anchor_tpl.as_ref().is_some_and(|tpl| {
                        tpl.zncc_at(&pyr.levels[0], step.x, step.y) < MIN_TRACK_ZNCC
                    });
                if step.lost || drifted {
                    is_lost = true;
                    lost_frames += 1;
                    if first_lost_frame.is_none() {
                        first_lost_frame = Some(frame_idx);
                    }
                } else {
                    cur_x = step.x;
                    cur_y = step.y;
                    tracked_frames += 1;
                    max_fb_error = max_fb_error.max(step.fb_error);
                }
            } else if let Some(ref tpl) = anchor_tpl {
                if let Some((rx, ry, _score)) = reacquire_point(
                    &pyr.levels[0],
                    tpl,
                    cur_x,
                    cur_y,
                    REACQUIRE_RADIUS_PX,
                    MIN_REACQUIRE_ZNCC,
                ) {
                    cur_x = rx;
                    cur_y = ry;
                    is_lost = false;
                    reacquired_count += 1;
                    tracked_frames += 1;
                } else {
                    lost_frames += 1;
                }
            } else {
                lost_frames += 1;
            }
        } else {
            tracked_frames += 1;
            anchor_tpl = TemplatePatch::capture(&pyr.levels[0], cur_x, cur_y, cfg.win_radius);
            if args.debug_out.is_some() {
                debug_rgba = Some(rgba.clone());
            }
        }

        let ox = if args.pixels {
            cur_x * inv_sx
        } else {
            cur_x / tw as f32
        };
        let oy = if args.pixels {
            cur_y * inv_sy
        } else {
            cur_y / th as f32
        };
        frames.push(frame_idx);
        values.push([ox, oy, ox - start_out[0], oy - start_out[1]]);
        debug_points.push((cur_x, cur_y, is_lost));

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
        write_png_rgba(dbg_path, tw, th, &img)?;
    }

    let end_vals = values
        .last()
        .copied()
        .unwrap_or([start_out[0], start_out[1], 0.0, 0.0]);
    let frame_count = frames.len();
    let keyframe_count = simplified.len();
    let compression_ratio = frame_count as f64 / keyframe_count.max(1) as f64;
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
        space: if args.pixels { "pixels" } else { "uv" },
        start_frame: args.start,
        frame_count,
        tracked_frames,
        lost_frames,
        reacquired_count,
        first_lost_frame,
        keyframe_count,
        compression_ratio,
        start_point: start_out,
        end_point: [end_vals[0], end_vals[1]],
        max_fb_error,
        track_resolution: [tw, th],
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
            "tracked {tracked_frames}/{frame_count} frames ({} keyframes, {compression_ratio:.1}x RDP) -> {} | ({:.3},{:.3}) -> ({:.3},{:.3}) | max fb_err={max_fb_error:.3}px{}{re_note}",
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
    }
    Ok(())
}
