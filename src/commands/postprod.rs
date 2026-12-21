use anyhow::{Context, Result, bail};
use fast_image_resize::Resizer;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::cli::{PostprodArgs, SCHEMA_VERSION};
use crate::gpu::{
    AdapterReport, FrameConsumer, FrameTag, MAX_POSTPROD_PASSES, PostUniforms, PostprodRenderer,
    load_and_validate_postprod_shader,
};
use crate::inspect::{
    ContactSheetCollector, SheetMode, read_png_rgba, resize_rgba, write_png_rgba,
};
use crate::postprod::PostParams;
use crate::sha256::sha256_file;
use crate::video::{
    AudioPassthrough, VideoConfig, VideoProbeMeta, VideoReader, VideoReaderConfig, VideoWriter,
    decode_single_frame, find_ffmpeg_ffprobe, probe_input_video, resolve_video_encoder,
};

use super::{check_no_overwrite, sidecar_path, validate_resolution, write_file_atomic};

#[derive(Serialize)]
struct PostprodReport {
    schema_version: u32,
    ok: bool,
    input: String,
    input_sha256: String,
    shaders: Vec<String>,
    shader_sha256s: Vec<String>,
    pass_count: usize,
    width: u32,
    height: u32,
    fps: f64,
    start_frame: usize,
    frame_count: usize,
    zero_copy_readback: bool,
    audio_copied: bool,
    encoder: Option<String>,
    adapter: AdapterReport,
    video_path: Option<String>,
    video_sha256: Option<String>,
    still_path: Option<String>,
    contact_sheet_path: Option<String>,
    manifest_path: Option<String>,
    video: Option<VideoProbeMeta>,
    elapsed_seconds: f64,
}

struct SingleFrameSink {
    out: Option<Vec<u8>>,
    frame_bytes: usize,
}

impl FrameConsumer for SingleFrameSink {
    fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
        Vec::with_capacity(self.frame_bytes)
    }

    fn on_frame(&mut self, _tag: FrameTag, buf: Vec<u8>) -> Result<()> {
        self.out = Some(buf);
        Ok(())
    }
}

struct PostVideoSink {
    writer: Option<VideoWriter>,
    sheet: Option<ContactSheetCollector>,
    local_buf: Option<Vec<u8>>,
    frame_bytes: usize,
    fps_u32: u32,
}

impl FrameConsumer for PostVideoSink {
    fn take_buffer(&mut self, _tag: FrameTag) -> Vec<u8> {
        if let Some(ref w) = self.writer {
            return w.take_buffer();
        }
        self.local_buf
            .take()
            .unwrap_or_else(|| Vec::with_capacity(self.frame_bytes))
    }

    fn on_frame(&mut self, tag: FrameTag, buf: Vec<u8>) -> Result<()> {
        if let Some(ref mut s) = self.sheet {
            s.capture(tag.frame_idx, &buf, 1, self.fps_u32, 0.0)?;
        }
        if let Some(ref mut w) = self.writer {
            w.send_frame(buf)?;
        } else {
            self.local_buf = Some(buf);
        }
        Ok(())
    }
}

fn resolve_post_dims(
    src_w: u32,
    src_h: u32,
    req_w: Option<u32>,
    req_h: Option<u32>,
    draft: bool,
    for_video: bool,
) -> (u32, u32) {
    let even = |v: u32| {
        if for_video {
            (v.max(2) + 1) & !1
        } else {
            v.max(1)
        }
    };
    match (req_w, req_h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => {
            let h = ((src_h as f64) * (w as f64) / (src_w.max(1) as f64)).round() as u32;
            (w, even(h))
        }
        (None, Some(h)) => {
            let w = ((src_w as f64) * (h as f64) / (src_h.max(1) as f64)).round() as u32;
            (even(w), h)
        }
        (None, None) if draft && src_w.max(src_h) > 960 => {
            if src_w >= src_h {
                let h = ((src_h as f64) * 960.0 / (src_w as f64)).round() as u32;
                (960, even(h))
            } else {
                let w = ((src_w as f64) * 960.0 / (src_h as f64)).round() as u32;
                (even(w), 960)
            }
        }
        (None, None) => (src_w, src_h),
    }
}

fn build_post_uniforms(
    width: u32,
    height: u32,
    frame_idx: usize,
    fps: f64,
    duration_s: f64,
    params: &PostParams,
) -> PostUniforms {
    let time_s = frame_idx as f64 / fps.max(1e-6);
    PostUniforms {
        resolution: [
            width as f32,
            height as f32,
            1.0 / width.max(1) as f32,
            1.0 / height.max(1) as f32,
        ],
        time: [
            time_s as f32,
            frame_idx as f32,
            fps as f32,
            duration_s as f32,
        ],
        params: params.eval(frame_idx, time_s, fps),
    }
}

fn write_manifest(path: &Path, report: &PostprodReport) -> Result<()> {
    let json = serde_json::to_string_pretty(report)?;
    write_file_atomic(path, |tmp| {
        std::fs::write(tmp, json.as_bytes())
            .with_context(|| format!("failed to write postprod manifest {}", path.display()))
    })
}

fn emit_report(report: &PostprodReport, json: bool) {
    if json {
        if let Ok(s) = serde_json::to_string_pretty(report) {
            println!("{s}");
        }
        return;
    }
    println!(
        "{} | {}x{} | {} pass(es) | {} frame(s) | {:.2}s | zero_copy={} | audio_copied={}",
        report.adapter.name,
        report.width,
        report.height,
        report.pass_count,
        report.frame_count,
        report.elapsed_seconds,
        report.zero_copy_readback,
        report.audio_copied
    );
    if let Some(ref enc) = report.encoder {
        println!("  enc:   {enc}");
    }
    if let Some(ref p) = report.video_path {
        println!("  video: {p}");
    }
    if let Some(ref p) = report.still_path {
        println!("  still: {p}");
    }
    if let Some(ref p) = report.contact_sheet_path {
        println!("  sheet: {p}");
    }
}

pub(crate) fn cmd_postprod(args: PostprodArgs) -> Result<()> {
    let started = Instant::now();
    if args.shaders.is_empty() || args.shaders.len() > MAX_POSTPROD_PASSES {
        bail!(
            "--shader expects 1..={MAX_POSTPROD_PASSES} shaders (got {})",
            args.shaders.len()
        );
    }
    if !args.input.is_file() {
        bail!("input file not found: {}", args.input.display());
    }

    let mut shader_sources = Vec::with_capacity(args.shaders.len());
    let mut shader_paths = Vec::with_capacity(args.shaders.len());
    let mut shader_sha256s = Vec::with_capacity(args.shaders.len());
    for sp in &args.shaders {
        let (wgsl, rep) = load_and_validate_postprod_shader(sp)?;
        shader_sources.push((wgsl, rep.uses_orig_tex));
        shader_paths.push(sp.display().to_string());
        shader_sha256s.push(sha256_file(sp)?);
    }
    let input_sha256 = sha256_file(&args.input)?;
    let params = match args.params.as_deref() {
        Some(p) => PostParams::load_file(p)?,
        None => PostParams::default(),
    };
    let input_stem = args
        .input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("post");
    let is_png = args
        .input
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));

    if is_png {
        let (src_w, src_h, src_rgba) = read_png_rgba(&args.input)?;
        let (width, height) =
            resolve_post_dims(src_w, src_h, args.width, args.height, args.draft, false);
        validate_resolution(width, height, false)?;
        let out_path = args
            .out
            .clone()
            .unwrap_or_else(|| PathBuf::from("renders").join(format!("{input_stem}-post.png")));
        check_no_overwrite(&[out_path.as_path()], args.force)?;

        let rgba = if (width, height) != (src_w, src_h) {
            let mut resizer = Resizer::new();
            resize_rgba(&mut resizer, src_w, src_h, &src_rgba, width, height)?
        } else {
            src_rgba
        };

        let mut renderer = PostprodRenderer::new(width, height, args.software, &shader_sources)?;
        let adapter = renderer.adapter_info().clone();
        let zero_copy = renderer.is_zero_copy_readback();
        let u = build_post_uniforms(width, height, 0, 24.0, 1.0 / 24.0, &params);
        let mut sink = SingleFrameSink {
            out: None,
            frame_bytes: (width as usize) * (height as usize) * 4,
        };
        renderer.submit_frame(
            FrameTag {
                frame_idx: 0,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            &rgba,
            &u,
            &mut sink,
        )?;
        renderer.flush(&mut sink)?;
        let out_rgba = sink
            .out
            .ok_or_else(|| anyhow::anyhow!("missing postprod output frame"))?;
        write_png_rgba(&out_path, width, height, &out_rgba)?;

        let report = PostprodReport {
            schema_version: SCHEMA_VERSION,
            ok: true,
            input: args.input.display().to_string(),
            input_sha256,
            shaders: shader_paths,
            shader_sha256s,
            pass_count: shader_sources.len(),
            width,
            height,
            fps: 24.0,
            start_frame: 0,
            frame_count: 1,
            zero_copy_readback: zero_copy,
            audio_copied: false,
            encoder: None,
            adapter,
            video_path: None,
            video_sha256: None,
            still_path: Some(out_path.display().to_string()),
            contact_sheet_path: None,
            manifest_path: None,
            video: None,
            elapsed_seconds: started.elapsed().as_secs_f64(),
        };
        emit_report(&report, args.json);
        return Ok(());
    }

    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
    let meta = probe_input_video(&ffprobe, &args.input)?;
    let for_video = args.still.is_none() && !args.no_video;
    let (width, height) = resolve_post_dims(
        meta.width,
        meta.height,
        args.width,
        args.height,
        args.draft,
        for_video,
    );
    validate_resolution(width, height, for_video)?;
    let scale_needed = (width, height) != (meta.width, meta.height);

    if let Some(still_frame) = args.still {
        if let Some(total) = meta.nb_frames
            && still_frame as u64 >= total
        {
            bail!("--still {still_frame} outside video range 0..{total}");
        }
        let out_path = args.out.clone().unwrap_or_else(|| {
            PathBuf::from("renders").join(format!("{input_stem}-post-f{still_frame:04}.png"))
        });
        check_no_overwrite(&[out_path.as_path()], args.force)?;
        let rgba = decode_single_frame(
            &ffmpeg,
            &args.input,
            still_frame,
            width,
            height,
            scale_needed,
        )?;
        let mut renderer = PostprodRenderer::new(width, height, args.software, &shader_sources)?;
        let adapter = renderer.adapter_info().clone();
        let zero_copy = renderer.is_zero_copy_readback();
        let u = build_post_uniforms(width, height, still_frame, meta.fps, meta.duration, &params);
        let mut sink = SingleFrameSink {
            out: None,
            frame_bytes: (width as usize) * (height as usize) * 4,
        };
        renderer.submit_frame(
            FrameTag {
                frame_idx: still_frame,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            &rgba,
            &u,
            &mut sink,
        )?;
        renderer.flush(&mut sink)?;
        let out_rgba = sink
            .out
            .ok_or_else(|| anyhow::anyhow!("missing postprod still output"))?;
        write_png_rgba(&out_path, width, height, &out_rgba)?;

        let report = PostprodReport {
            schema_version: SCHEMA_VERSION,
            ok: true,
            input: args.input.display().to_string(),
            input_sha256,
            shaders: shader_paths,
            shader_sha256s,
            pass_count: shader_sources.len(),
            width,
            height,
            fps: meta.fps,
            start_frame: still_frame,
            frame_count: 1,
            zero_copy_readback: zero_copy,
            audio_copied: false,
            encoder: None,
            adapter,
            video_path: None,
            video_sha256: None,
            still_path: Some(out_path.display().to_string()),
            contact_sheet_path: None,
            manifest_path: None,
            video: None,
            elapsed_seconds: started.elapsed().as_secs_f64(),
        };
        emit_report(&report, args.json);
        return Ok(());
    }

    let total_frames_opt = meta.nb_frames.map(|n| n as usize).or_else(|| {
        (meta.duration > 0.0 && meta.fps > 0.0).then(|| (meta.duration * meta.fps).round() as usize)
    });
    let start_frame = args.start.unwrap_or(0);
    let count = if let Some(total) = total_frames_opt {
        if start_frame >= total {
            bail!("--start {start_frame} outside video range 0..{total}");
        }
        let remaining = total - start_frame;
        let c = args.frames.unwrap_or(remaining);
        if c == 0 || c > remaining {
            bail!("--frames {c} outside remaining range 1..={remaining}");
        }
        c
    } else {
        args.frames.ok_or_else(|| {
            anyhow::anyhow!(
                "input video does not report frame count or duration; pass --frames <N>"
            )
        })?
    };

    let draft_tag = if args.draft { "-draft" } else { "" };
    let out_mp4 = args.out.clone().unwrap_or_else(|| {
        PathBuf::from("renders").join(format!("{input_stem}-post{draft_tag}.mp4"))
    });
    let sheet_path = sidecar_path(&out_mp4, "sheet.png");
    let manifest_path = sidecar_path(&out_mp4, "json");
    let want_sheet = args.contact_sheet || args.draft;

    let mut guarded: Vec<&Path> = vec![manifest_path.as_path()];
    if !args.no_video {
        guarded.push(out_mp4.as_path());
    }
    if want_sheet {
        guarded.push(sheet_path.as_path());
    }
    check_no_overwrite(&guarded, args.force)?;

    let copy_audio = meta.has_audio && !args.no_audio && !args.no_video;
    let writer = if args.no_video {
        None
    } else {
        let resolved_enc = resolve_video_encoder(args.hw, args.draft)?;
        let audio_source = copy_audio.then(|| AudioPassthrough {
            source_path: args.input.clone(),
            start_sec: (start_frame > 0).then(|| start_frame as f64 / meta.fps),
            duration_sec: Some(count as f64 / meta.fps),
        });
        let video_cfg = VideoConfig {
            width,
            height,
            fps: meta.fps.round().max(1.0) as u32,
            fps_rate: Some(meta.r_frame_rate.clone()),
            frame_count: count,
            draft: args.draft,
            concurrent_writers: 1,
            audio_source,
        };
        Some(VideoWriter::spawn(&out_mp4, &video_cfg, &resolved_enc)?)
    };
    let encoder_used = writer.as_ref().map(|w| w.encoder().to_string());

    let sheet = want_sheet.then(|| {
        ContactSheetCollector::new(start_frame, count, &[], SheetMode::Uniform, width, height)
    });
    let frame_bytes = (width as usize) * (height as usize) * 4;
    let mut sink = PostVideoSink {
        writer,
        sheet,
        local_buf: Some(Vec::with_capacity(frame_bytes)),
        frame_bytes,
        fps_u32: meta.fps.round().max(1.0) as u32,
    };

    let mut renderer = PostprodRenderer::new(width, height, args.software, &shader_sources)?;
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();

    let mut reader = VideoReader::spawn(
        &ffmpeg,
        &args.input,
        &VideoReaderConfig {
            width,
            height,
            scale_needed,
            start_frame,
            frame_count: Some(count),
        },
    )?;

    let mut processed = 0usize;
    while processed < count {
        let Some(rgba) = reader.next_frame()? else {
            break;
        };
        let frame_idx = start_frame + processed;
        let u = build_post_uniforms(width, height, frame_idx, meta.fps, meta.duration, &params);
        renderer.submit_frame(
            FrameTag {
                frame_idx,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            &rgba,
            &u,
            &mut sink,
        )?;
        reader.recycle(rgba);
        processed += 1;
    }
    reader.finish()?;
    if processed != count {
        bail!("expected {count} frame(s) from input video, decoded {processed}");
    }
    renderer.flush(&mut sink)?;

    let (video_path, video_sha256, video_meta) = if let Some(w) = sink.writer {
        let vm = w.finish()?;
        let hash = sha256_file(&out_mp4)?;
        (Some(out_mp4.display().to_string()), Some(hash), Some(vm))
    } else {
        (None, None, None)
    };
    let contact_sheet_path = if let Some(s) = sink.sheet {
        s.finish(&sheet_path)?;
        Some(sheet_path.display().to_string())
    } else {
        None
    };

    let report = PostprodReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        input: args.input.display().to_string(),
        input_sha256,
        shaders: shader_paths,
        shader_sha256s,
        pass_count: shader_sources.len(),
        width,
        height,
        fps: meta.fps,
        start_frame,
        frame_count: processed,
        zero_copy_readback: zero_copy,
        audio_copied: copy_audio,
        encoder: encoder_used,
        adapter,
        video_path,
        video_sha256,
        still_path: None,
        contact_sheet_path,
        manifest_path: Some(manifest_path.display().to_string()),
        video: video_meta,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };
    write_manifest(&manifest_path, &report)?;
    emit_report(&report, args.json);
    Ok(())
}
