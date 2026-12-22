use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::cli::{SCHEMA_VERSION, SampleArgs};
use crate::inspect::read_png_rgba;
use crate::postprod::{SampleBox, SampleReport, sample_rgba_region};
use crate::video::{decode_single_frame, find_ffmpeg_ffprobe, probe_input_video};

use super::{check_no_overwrite, write_file_atomic};

#[derive(Serialize)]
struct SampleCliReport {
    schema_version: u32,
    ok: bool,
    input: String,
    frame: usize,
    #[serde(flatten)]
    sample: SampleReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    out_path: Option<String>,
    example_command: String,
}

fn parse_box(spec: &str) -> Result<SampleBox> {
    let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
    if parts.len() != 4 {
        bail!("--box expects `x,y,w,h` (got {spec:?})");
    }
    let parse_u32 = |s: &str, label: &str| -> Result<u32> {
        s.parse::<u32>()
            .with_context(|| format!("invalid {label} in --box: {s:?}"))
    };
    let x = parse_u32(parts[0], "x")?;
    let y = parse_u32(parts[1], "y")?;
    let w = parse_u32(parts[2], "w")?;
    let h = parse_u32(parts[3], "h")?;
    Ok(SampleBox { x, y, w, h })
}

fn parse_point_box(spec: &str, radius: u32, width: u32, height: u32) -> Result<SampleBox> {
    let parts: Vec<&str> = spec.split(',').map(str::trim).collect();
    if parts.len() != 2 {
        bail!("--point expects `x,y` (got {spec:?})");
    }
    let px: u32 = parts[0]
        .parse()
        .with_context(|| format!("invalid x in --point: {:?}", parts[0]))?;
    let py: u32 = parts[1]
        .parse()
        .with_context(|| format!("invalid y in --point: {:?}", parts[1]))?;
    if px >= width || py >= height {
        bail!("--point ({px},{py}) outside image bounds ({width}x{height})");
    }
    let x0 = px.saturating_sub(radius);
    let y0 = py.saturating_sub(radius);
    let x1 = px.saturating_add(radius).saturating_add(1).min(width);
    let y1 = py.saturating_add(radius).saturating_add(1).min(height);
    Ok(SampleBox {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

pub(crate) fn cmd_sample(args: SampleArgs) -> Result<()> {
    if args.region_box.is_none() && args.point.is_none() {
        bail!("provide either `--box x,y,w,h` or `--point x,y [--radius R]`");
    }
    if !args.input.is_file() {
        bail!("input file not found: {}", args.input.display());
    }
    if let Some(ref out_p) = args.out {
        check_no_overwrite(&[out_p.as_path()], args.force)?;
    }

    let is_png = args
        .input
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));

    let (width, height, rgba) = if is_png {
        read_png_rgba(&args.input)?
    } else {
        let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
        let meta = probe_input_video(&ffprobe, &args.input)?;
        if let Some(total) = meta.nb_frames
            && args.frame as u64 >= total
        {
            bail!("--frame {} outside video range 0..{total}", args.frame);
        }
        let rgba = decode_single_frame(
            &ffmpeg,
            &args.input,
            args.frame,
            meta.width,
            meta.height,
            false,
            meta.fps,
            meta.start_time,
        )?;
        (meta.width, meta.height, rgba)
    };

    let bx = match (&args.region_box, &args.point) {
        (Some(spec), None) => parse_box(spec)?,
        (None, Some(spec)) => parse_point_box(spec, args.radius, width, height)?,
        _ => unreachable!("clap conflicts_with prevents both"),
    };

    let sample = sample_rgba_region(width, height, &rgba, bx, args.target_hue)?;
    if let Some(ref out_p) = args.out {
        let json = serde_json::to_string_pretty(&sample.recommended_params)?;
        write_file_atomic(out_p, |tmp| {
            std::fs::write(tmp, format!("{json}\n").as_bytes())
                .with_context(|| format!("failed to write sample params {}", out_p.display()))
        })?;
    }

    let params_arg = args.out.as_ref().map_or_else(
        || "sample-params.json".to_string(),
        |p| p.display().to_string(),
    );
    let example_command = format!(
        "mg-render postprod {} --preset selective-recolor --params {params_arg} --show-mask",
        args.input.display()
    );
    let rep = SampleCliReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        input: args.input.display().to_string(),
        frame: args.frame,
        sample,
        out_path: args.out.as_ref().map(|p| p.display().to_string()),
        example_command,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        println!(
            "sampled {}x{} at ({},{}) [{} px] -> {} rgb({},{},{}) | OKLCH L={:.3} C={:.3} H={:.1}° (spread {:.1}°){}",
            rep.sample.region.w,
            rep.sample.region.h,
            rep.sample.region.x,
            rep.sample.region.y,
            rep.sample.pixel_count,
            rep.sample.hex,
            rep.sample.mean_rgb[0],
            rep.sample.mean_rgb[1],
            rep.sample.mean_rgb[2],
            rep.sample.mean_l,
            rep.sample.mean_chroma,
            rep.sample.mean_hue_deg,
            rep.sample.p90_hue_spread_deg,
            if rep.sample.achromatic {
                " [achromatic/white-core]"
            } else {
                ""
            }
        );
        if let Some(ref p) = rep.out_path {
            println!("  wrote: {p}");
        }
        println!("  try:   {}", rep.example_command);
    }
    Ok(())
}
