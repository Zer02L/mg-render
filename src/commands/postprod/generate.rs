//! Crop parsing and procedural blank-canvas generation mode (`postprod --generate`).

use anyhow::{Result, bail};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::cli::PostprodArgs;
use crate::gpu::{FrameTag, PostPassSpec, PostprodExtras, PostprodRenderer, WipeMode};
use crate::inspect::{ContactSheetCollector, SheetMode, TemporalAuditor};
use crate::postprod::PostParams;
use crate::sha256::sha256_file;
use crate::video::{VideoConfig, VideoWriter, resolve_video_encoder_for_codec};

use super::super::{check_no_overwrite, sidecar_path, validate_resolution};
use super::helpers::{PostVideoSink, build_post_uniforms, emit_report, write_manifest};
use super::{
    PostFrameReport, PostprodMeta, RunOutcome, SingleFramePngRequest, render_single_frame_png,
};
use crate::gpu::SingleFrameConsumer;

pub(super) fn parse_post_crop(
    src_w: u32,
    src_h: u32,
    aspect: Option<&str>,
    crop_spec: Option<&str>,
) -> Result<Option<[u32; 4]>> {
    if aspect.is_some() && crop_spec.is_some() {
        bail!("--aspect and --crop are mutually exclusive");
    }
    if let Some(raw) = crop_spec {
        let parts: Vec<u32> = raw
            .split(',')
            .map(|s| s.trim().parse::<u32>())
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| anyhow::anyhow!("--crop expects `x,y,w,h` integers (got {raw:?})"))?;
        if parts.len() != 4 {
            bail!("--crop expects 4 comma-separated integers `x,y,w,h` (got {raw:?})");
        }
        let [x, y, w, h] = [parts[0], parts[1], parts[2], parts[3]];
        if w == 0 || h == 0 || x.saturating_add(w) > src_w || y.saturating_add(h) > src_h {
            bail!("--crop {x},{y},{w},{h} outside source frame {src_w}x{src_h}");
        }
        return Ok(Some([x, y, w, h]));
    }
    let Some(asp) = aspect else {
        return Ok(None);
    };
    let (aw, ah) = match asp.trim() {
        "9:16" => (9u64, 16u64),
        "1:1" => (1u64, 1u64),
        "16:9" => (16u64, 9u64),
        "4:5" => (4u64, 5u64),
        other => bail!("unsupported --aspect {other:?}; expected 9:16, 1:1, 4:5, or 16:9"),
    };
    let sw = src_w as u64;
    let sh = src_h as u64;
    let (cw, ch) = if sw * ah > sh * aw {
        (((sh * aw / ah) & !1).max(2), (sh & !1).max(2))
    } else {
        ((sw & !1).max(2), ((sw * ah / aw) & !1).max(2))
    };
    let cx = ((sw - cw) / 2) as u32;
    let cy = ((sh - ch) / 2) as u32;
    Ok(Some([cx, cy, cw as u32, ch as u32]))
}

pub(super) fn run_generate_mode(
    args: &PostprodArgs,
    meta_base: PostprodMeta,
    pass_specs: &[PostPassSpec],
    extras: &PostprodExtras,
    params: &mut PostParams,
    wipe_mode: Option<WipeMode>,
) -> Result<()> {
    let width = args.width.unwrap_or(960);
    let height = args.height.unwrap_or(540);
    let fps = args.fps;
    if !fps.is_finite() || !(1.0..=240.0).contains(&fps) {
        bail!("--fps must be finite and in 1..=240 (got {fps})");
    }
    let for_video = args.still.is_none() && !args.no_video;
    validate_resolution(width, height, for_video)?;

    let frames = args.frames.unwrap_or(96);
    if frames == 0 {
        bail!("--frames must be >= 1 for --generate");
    }
    let start_frame = args.start.unwrap_or(0);
    let duration_s = (start_frame + frames) as f64 / fps;
    let blank_rgba = vec![0u8; (width as usize) * (height as usize) * 4];

    if let Some(still_idx) = args.still {
        let out_path = args
            .out
            .clone()
            .unwrap_or_else(|| PathBuf::from("renders").join(format!("gen-f{still_idx:04}.png")));
        check_no_overwrite(&[out_path.as_path()], args.force)?;
        let (adapter, zero_copy) = render_single_frame_png(
            &SingleFramePngRequest {
                out_path: &out_path,
                width,
                height,
                software: args.software,
                pass_specs,
                extras,
                rgba: &blank_rgba,
                frame_idx: still_idx,
                warmup_frames: args.warmup,
                fps,
                duration_s,
                wipe_mode,
            },
            params,
        )?;
        let report = meta_base.build_report(
            PostFrameReport {
                width,
                height,
                fps,
                start_frame: still_idx,
                frame_count: 1,
                zero_copy_readback: zero_copy,
                adapter,
            },
            RunOutcome {
                still_path: Some(out_path.display().to_string()),
                ..Default::default()
            },
        );
        emit_report(&report, args.json);
        return Ok(());
    }

    let out_mp4 = args
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from("renders").join("generated.mp4"));
    let sheet_path = sidecar_path(&out_mp4, "sheet.png");
    let manifest_path = sidecar_path(&out_mp4, "json");
    let want_sheet = args.contact_sheet || args.draft;
    let mut guarded = vec![manifest_path.as_path()];
    if !args.no_video {
        guarded.push(out_mp4.as_path());
    }
    if want_sheet {
        guarded.push(sheet_path.as_path());
    }
    check_no_overwrite(&guarded, args.force)?;

    let prefer_nv12 = !args.no_video && width.is_multiple_of(2) && height.is_multiple_of(2);
    let mut renderer = PostprodRenderer::new(
        width,
        height,
        args.software,
        pass_specs,
        extras,
        prefer_nv12,
    )?;
    params.bake(fps);
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();
    let pixel_format = renderer.pixel_format();

    let writer = if args.no_video {
        None
    } else {
        let resolved_enc = resolve_video_encoder_for_codec(args.hw, args.codec, args.draft)?;
        let video_cfg = VideoConfig {
            width,
            height,
            fps: fps.round().max(1.0) as u32,
            fps_rate: None,
            frame_count: frames,
            draft: args.draft,
            concurrent_writers: 1,
            pixel_format,
            lossless_data: false,
            codec: args.codec,
            crf: args.crf,
            audio_source: None,
        };
        Some(VideoWriter::spawn(&out_mp4, &video_cfg, &resolved_enc)?)
    };
    let encoder = writer.as_ref().map(|w| w.encoder().to_string());
    let sheet = want_sheet.then(|| {
        ContactSheetCollector::new(
            start_frame,
            frames,
            &[(start_frame, start_frame + frames)],
            SheetMode::Uniform,
            width,
            height,
        )
    });
    let frame_bytes = pixel_format.frame_bytes(width, height);
    let mut shot_names = HashMap::new();
    shot_names.insert(1usize, "generate".to_string());
    let audit = Some(TemporalAuditor::new(width, height, shot_names));
    let mut sink = PostVideoSink {
        writer,
        sheet,
        audit,
        local_buf: Some(Vec::with_capacity(frame_bytes)),
        scratch_rgba: Vec::new(),
        pixel_format,
        width,
        height,
        frame_bytes,
        fps_u32: fps.round().max(1.0) as u32,
        #[cfg(feature = "overlay-2d")]
        fps_f64: fps,
        #[cfg(feature = "overlay-2d")]
        frame_count: frames,
        #[cfg(feature = "overlay-2d")]
        overlay: None,
    };

    if renderer.uses_history() && args.warmup > 0 {
        let mut warmup_sink = SingleFrameConsumer::new((width as usize) * (height as usize) * 4);
        for wi in (1..=args.warmup).rev() {
            let wf = start_frame.saturating_sub(wi);
            let wu = build_post_uniforms(width, height, wf, fps, duration_s, params);
            renderer.submit_frame(
                FrameTag {
                    frame_idx: wf,
                    pass_idx: 0,
                    shot_num: 1,
                    lens_mm: 0.0,
                },
                &blank_rgba,
                &wu,
                wipe_mode.map(|w| w.split_x(0, frames)),
                &mut warmup_sink,
            )?;
        }
        renderer.flush(&mut warmup_sink)?;
    }

    for i in 0..frames {
        let f = start_frame + i;
        let u = build_post_uniforms(width, height, f, fps, duration_s, params);
        let wipe_x = wipe_mode.map(|w| w.split_x(i, frames));
        renderer.submit_frame(
            FrameTag {
                frame_idx: f,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            &blank_rgba,
            &u,
            wipe_x,
            &mut sink,
        )?;
    }
    renderer.flush(&mut sink)?;

    let mut outcome = RunOutcome {
        encoder,
        manifest_path: Some(manifest_path.display().to_string()),
        ..Default::default()
    };
    if let Some(w) = sink.writer.take() {
        let vmeta = w.finish()?;
        let sha = sha256_file(&out_mp4)?;
        outcome.video_path = Some(out_mp4.display().to_string());
        outcome.video_sha256 = Some(sha);
        outcome.video = Some(vmeta);
    }
    if let Some(s) = sink.sheet.take() {
        s.finish(&sheet_path)?;
        outcome.contact_sheet_path = Some(sheet_path.display().to_string());
    }
    outcome.audit = sink.audit.take().and_then(|a| a.finish());
    let report = meta_base.build_report(
        PostFrameReport {
            width,
            height,
            fps,
            start_frame,
            frame_count: frames,
            zero_copy_readback: zero_copy,
            adapter,
        },
        outcome,
    );
    write_manifest(&manifest_path, &report)?;
    emit_report(&report, args.json);
    Ok(())
}
