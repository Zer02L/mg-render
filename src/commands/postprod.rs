use anyhow::{Context, Result, bail};
use fast_image_resize::Resizer;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::cli::{PostprodArgs, SCHEMA_VERSION};
use crate::gpu::{
    AdapterReport, FrameConsumer, FrameTag, LutPassConfig, MAX_POSTPROD_PASSES,
    MaskCompositeConfig, MaskMode, PostPassSpec, PostUniforms, PostprodExtras, PostprodRenderer,
    WipeMode, load_and_validate_postprod_shader, nv12_to_rgba, prepare_postprod_shader_source,
};
use crate::inspect::{
    ContactSheetCollector, SheetMode, TemporalAuditReport, TemporalAuditor, read_png_rgba,
    resize_rgba, write_png_rgba,
};
use crate::postprod::{CubeLut, PostParams, all_presets, find_preset, srgb_u8_to_luma_u8};
use crate::sha256::{sha256_bytes, sha256_file};
use crate::video::{
    AudioPassthrough, MaskVideoConfig, VideoConfig, VideoPixelFormat, VideoProbeMeta, VideoReader,
    VideoReaderConfig, VideoWriter, decode_single_frame, find_ffmpeg_ffprobe, probe_input_video,
    resolve_video_encoder,
};

use super::{check_no_overwrite, sidecar_path, validate_resolution, write_file_atomic};

#[derive(Serialize)]
struct PostprodReport {
    schema_version: u32,
    ok: bool,
    input: String,
    input_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mask: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mask_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lut: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lut_mix: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wipe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    show_mask: Option<bool>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    audit: Option<TemporalAuditReport>,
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
    audit: Option<TemporalAuditor>,
    local_buf: Option<Vec<u8>>,
    scratch_rgba: Vec<u8>,
    pixel_format: VideoPixelFormat,
    width: u32,
    height: u32,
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
        if self.pixel_format == VideoPixelFormat::Nv12 {
            let need_sheet = self.sheet.as_ref().is_some_and(|s| s.wants(tag.frame_idx));
            if need_sheet {
                nv12_to_rgba(self.width, self.height, &buf, &mut self.scratch_rgba);
                if let Some(ref mut s) = self.sheet {
                    s.capture(tag.frame_idx, &self.scratch_rgba, 1, self.fps_u32, 0.0)?;
                }
            }
            if let Some(ref mut a) = self.audit {
                a.capture_nv12(tag.frame_idx, tag.shot_num, &buf);
            }
        } else {
            if let Some(ref mut s) = self.sheet {
                s.capture(tag.frame_idx, &buf, 1, self.fps_u32, 0.0)?;
            }
            if let Some(ref mut a) = self.audit {
                a.capture(tag.frame_idx, tag.shot_num, &buf);
            }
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
    if let Some(ref p) = report.preset {
        println!("  preset: {p}");
    }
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
    if let Some(ref audit) = report.audit {
        for flag in &audit.review_flags {
            println!(
                "  audit [{}]: shot {:02} ({}) — {}",
                flag.kind, flag.shot, flag.name, flag.message
            );
        }
    }
}

fn is_png_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

fn load_png_mask_gray(path: &Path, target_w: u32, target_h: u32, invert: bool) -> Result<Vec<u8>> {
    let (mw, mh, rgba) = read_png_rgba(path)?;
    let sized = if (mw, mh) != (target_w, target_h) {
        let mut resizer = Resizer::new();
        resize_rgba(&mut resizer, mw, mh, &rgba, target_w, target_h)?
    } else {
        rgba
    };
    let mut out = Vec::with_capacity((target_w as usize) * (target_h as usize));
    for px in sized.as_chunks::<4>().0 {
        let g = srgb_u8_to_luma_u8(px[0], px[1], px[2]);
        out.push(if invert { 255 - g } else { g });
    }
    Ok(out)
}

fn pack_mask_alpha(rgba: &mut [u8], mask_gray: &[u8]) {
    for (px, &m) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(mask_gray.iter()) {
        px[3] = m;
    }
}

pub(crate) fn cmd_postprod(args: PostprodArgs) -> Result<()> {
    let started = Instant::now();
    if !args.lut_mix.is_finite() || !(0.0..=1.0).contains(&args.lut_mix) {
        bail!("--lut-mix must be in 0.0..=1.0 (got {})", args.lut_mix);
    }
    if !args.mask_feather.is_finite() || !(0.0..=32.0).contains(&args.mask_feather) {
        bail!(
            "--mask-feather must be in 0.0..=32.0 (got {})",
            args.mask_feather
        );
    }
    let wipe_mode = args.wipe.as_deref().map(WipeMode::parse).transpose()?;

    if !args.input.is_file() {
        bail!("input file not found: {}", args.input.display());
    }
    if let Some(ref mp) = args.mask
        && !mp.is_file()
    {
        bail!("mask file not found: {}", mp.display());
    }

    let preset_opt = match args.preset.as_deref() {
        Some(name) => {
            let p = find_preset(name).ok_or_else(|| {
                let available: Vec<&str> = all_presets().iter().map(|it| it.name).collect();
                anyhow::anyhow!(
                    "unknown preset {name:?} (available: {})",
                    available.join(", ")
                )
            })?;
            Some(p)
        }
        None => None,
    };

    let is_recolor_preset = preset_opt.is_some_and(|p| p.name == "selective-recolor");
    if args.show_mask && args.mask.is_none() && !is_recolor_preset {
        bail!("--show-mask requires --mask <file> or --preset selective-recolor");
    }

    if args.preset.is_none()
        && args.shaders.is_empty()
        && args.lut.is_none()
        && !(args.show_mask && args.mask.is_some())
    {
        bail!(
            "provide `--preset <name>`, `--shader <fx.wgsl>`, `--lut <file.cube>`, or `--mask <file> --show-mask` (see `mg-render presets`)"
        );
    }

    let total_passes = preset_opt.map_or(0, |p| p.passes.len()) + args.shaders.len();
    if total_passes > MAX_POSTPROD_PASSES {
        bail!("postprod expects 0..={MAX_POSTPROD_PASSES} shader passes (got {total_passes})");
    }

    let resolved_mask_mode = if args.mask.is_some() {
        Some(match args.mask_mode {
            MaskMode::Auto => {
                if preset_opt.is_some_and(|p| p.consumes_mask) {
                    MaskMode::Shader
                } else {
                    MaskMode::Composite
                }
            }
            explicit => explicit,
        })
    } else {
        None
    };

    let lut_cfg = match args.lut.as_deref() {
        Some(path) => Some(LutPassConfig {
            lut: CubeLut::load_file(path)?,
            mix: args.lut_mix,
            space: args.lut_space,
        }),
        None => None,
    };

    let use_shader_show_mask = args.show_mask && is_recolor_preset;
    let mask_composite = if use_shader_show_mask {
        None
    } else if args.show_mask && args.mask.is_some() {
        Some(MaskCompositeConfig {
            feather_px: args.mask_feather,
            show_mask: true,
        })
    } else if resolved_mask_mode == Some(MaskMode::Composite) {
        Some(MaskCompositeConfig {
            feather_px: args.mask_feather,
            show_mask: false,
        })
    } else {
        None
    };

    let extras = PostprodExtras {
        lut: lut_cfg,
        mask_composite,
        wipe: wipe_mode,
    };
    let report_pass_count = total_passes + extras.pass_count();
    let mask_report_str = args.mask.as_ref().map(|p| p.display().to_string());
    let mask_mode_str = resolved_mask_mode.map(|m| match m {
        MaskMode::Auto => "auto".to_string(),
        MaskMode::Composite => "composite".to_string(),
        MaskMode::Shader => "shader".to_string(),
    });
    let lut_report_str = args.lut.as_ref().map(|p| p.display().to_string());
    let lut_mix_rep = args.lut.as_ref().map(|_| args.lut_mix);
    let wipe_rep = wipe_mode.map(WipeMode::label);
    let show_mask_rep = args.show_mask.then_some(true);

    let mut pass_specs = Vec::with_capacity(total_passes);
    let mut shader_paths = Vec::with_capacity(total_passes);
    let mut shader_sha256s = Vec::with_capacity(total_passes);
    if let Some(preset) = preset_opt {
        for pass in preset.passes {
            let label = format!("preset:{}:{}", preset.name, pass.file_name);
            let (wgsl, rep) = prepare_postprod_shader_source(&label, pass.wgsl)?;
            pass_specs.push(PostPassSpec {
                wgsl,
                uses_orig_tex: rep.uses_orig_tex,
                scale_div: pass.scale_div,
            });
            shader_paths.push(label);
            shader_sha256s.push(sha256_bytes(pass.wgsl.as_bytes()));
        }
    }
    for sp in &args.shaders {
        let (wgsl, rep) = load_and_validate_postprod_shader(sp)?;
        pass_specs.push(PostPassSpec {
            wgsl,
            uses_orig_tex: rep.uses_orig_tex,
            scale_div: 1,
        });
        shader_paths.push(sp.display().to_string());
        shader_sha256s.push(sha256_file(sp)?);
    }
    let preset_name = preset_opt.map(|p| p.name.to_string());
    let input_sha256 = sha256_file(&args.input)?;
    let mut params = match (preset_opt, args.params.as_deref()) {
        (Some(preset), Some(p)) => {
            let mut base = PostParams::parse_json(
                preset.default_params_json,
                &format!("preset:{}:params.json", preset.name),
            )?;
            base.merge_file(p)?;
            base
        }
        (Some(preset), None) => PostParams::parse_json(
            preset.default_params_json,
            &format!("preset:{}:params.json", preset.name),
        )?,
        (None, Some(p)) => PostParams::load_file(p)?,
        (None, None) => PostParams::default(),
    };
    if use_shader_show_mask {
        params.set_component_override(3, 2, 1.0);
    }
    let input_stem = args
        .input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("post");
    let is_png = is_png_path(&args.input);
    let mask_is_png = args.mask.as_deref().is_some_and(is_png_path);

    if is_png {
        if let Some(ref mp) = args.mask
            && !is_png_path(mp)
        {
            bail!(
                "--mask video ({}) requires a video input; pass a PNG mask for PNG inputs",
                mp.display()
            );
        }
        let (src_w, src_h, src_rgba) = read_png_rgba(&args.input)?;
        let (width, height) =
            resolve_post_dims(src_w, src_h, args.width, args.height, args.draft, false);
        validate_resolution(width, height, false)?;
        let out_path = args
            .out
            .clone()
            .unwrap_or_else(|| PathBuf::from("renders").join(format!("{input_stem}-post.png")));
        check_no_overwrite(&[out_path.as_path()], args.force)?;

        let mut rgba = if (width, height) != (src_w, src_h) {
            let mut resizer = Resizer::new();
            resize_rgba(&mut resizer, src_w, src_h, &src_rgba, width, height)?
        } else {
            src_rgba
        };
        if let Some(ref mp) = args.mask {
            let gray = load_png_mask_gray(mp, width, height, args.mask_invert)?;
            pack_mask_alpha(&mut rgba, &gray);
        }

        let mut renderer =
            PostprodRenderer::new(width, height, args.software, &pass_specs, &extras, false)?;
        params.bake(24.0);
        let adapter = renderer.adapter_info().clone();
        let zero_copy = renderer.is_zero_copy_readback();
        let u = build_post_uniforms(width, height, 0, 24.0, 1.0 / 24.0, &params);
        let mut sink = SingleFrameSink {
            out: None,
            frame_bytes: (width as usize) * (height as usize) * 4,
        };
        let wipe_x = wipe_mode.map(|w| w.split_x(0, 1));
        renderer.submit_frame(
            FrameTag {
                frame_idx: 0,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            &rgba,
            &u,
            wipe_x,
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
            preset: preset_name,
            mask: mask_report_str,
            mask_mode: mask_mode_str,
            lut: lut_report_str,
            lut_mix: lut_mix_rep,
            wipe: wipe_rep,
            show_mask: show_mask_rep,
            shaders: shader_paths,
            shader_sha256s,
            pass_count: report_pass_count,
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
            audit: None,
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
        let mut rgba = decode_single_frame(
            &ffmpeg,
            &args.input,
            still_frame,
            width,
            height,
            scale_needed,
            meta.fps,
            meta.start_time,
        )?;
        if let Some(ref mp) = args.mask {
            let gray = if mask_is_png {
                load_png_mask_gray(mp, width, height, args.mask_invert)?
            } else {
                let mask_meta = probe_input_video(&ffprobe, mp)?;
                if let Some(total) = mask_meta.nb_frames
                    && still_frame as u64 >= total
                {
                    bail!(
                        "--still {still_frame} outside mask video range 0..{total} ({})",
                        mp.display()
                    );
                }
                let mask_scale = (width, height) != (mask_meta.width, mask_meta.height);
                let mask_rgba = decode_single_frame(
                    &ffmpeg,
                    mp,
                    still_frame,
                    width,
                    height,
                    mask_scale,
                    mask_meta.fps,
                    mask_meta.start_time,
                )?;
                mask_rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|px| {
                        let g = srgb_u8_to_luma_u8(px[0], px[1], px[2]);
                        if args.mask_invert { 255 - g } else { g }
                    })
                    .collect()
            };
            pack_mask_alpha(&mut rgba, &gray);
        }
        let mut renderer =
            PostprodRenderer::new(width, height, args.software, &pass_specs, &extras, false)?;
        params.bake(meta.fps);
        let adapter = renderer.adapter_info().clone();
        let zero_copy = renderer.is_zero_copy_readback();
        let u = build_post_uniforms(width, height, still_frame, meta.fps, meta.duration, &params);
        let mut sink = SingleFrameSink {
            out: None,
            frame_bytes: (width as usize) * (height as usize) * 4,
        };
        let wipe_x = wipe_mode.map(|w| w.split_x(0, 1));
        renderer.submit_frame(
            FrameTag {
                frame_idx: still_frame,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            &rgba,
            &u,
            wipe_x,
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
            preset: preset_name,
            mask: mask_report_str,
            mask_mode: mask_mode_str,
            lut: lut_report_str,
            lut_mix: lut_mix_rep,
            wipe: wipe_rep,
            show_mask: show_mask_rep,
            shaders: shader_paths,
            shader_sha256s,
            pass_count: report_pass_count,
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
            audit: None,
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

    let prefer_nv12 = !args.no_video && width.is_multiple_of(2) && height.is_multiple_of(2);
    let mut renderer = PostprodRenderer::new(
        width,
        height,
        args.software,
        &pass_specs,
        &extras,
        prefer_nv12,
    )?;
    params.bake(meta.fps);
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();
    let pixel_format = renderer.pixel_format();

    let static_mask_gray = if mask_is_png {
        Some(load_png_mask_gray(
            args.mask.as_deref().expect("mask path present"),
            width,
            height,
            args.mask_invert,
        )?)
    } else {
        None
    };
    let mask_video = if !mask_is_png {
        args.mask.as_ref().map(|p| MaskVideoConfig {
            path: p.clone(),
            invert: args.mask_invert,
        })
    } else {
        None
    };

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
            pixel_format,
            audio_source,
        };
        Some(VideoWriter::spawn(&out_mp4, &video_cfg, &resolved_enc)?)
    };
    let encoder_used = writer.as_ref().map(|w| w.encoder().to_string());

    let sheet = want_sheet.then(|| {
        ContactSheetCollector::new(start_frame, count, &[], SheetMode::Uniform, width, height)
    });
    let frame_bytes = pixel_format.frame_bytes(width, height);
    // Disable temporal audit when output intentionally overlays a wipe split line or ruby mask.
    let audit = (wipe_mode.is_none() && !args.show_mask)
        .then(|| TemporalAuditor::new(width, height, HashMap::from([(1, "clip".to_string())])));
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
        fps_u32: meta.fps.round().max(1.0) as u32,
    };

    let mut reader = VideoReader::spawn(
        &ffmpeg,
        &args.input,
        &VideoReaderConfig {
            width,
            height,
            scale_needed,
            start_frame,
            frame_count: Some(count),
            r_frame_rate: meta.r_frame_rate.clone(),
            mask_video,
        },
    )?;

    let mut processed = 0usize;
    while processed < count {
        let Some(mut rgba) = reader.next_frame()? else {
            break;
        };
        if let Some(ref gray) = static_mask_gray {
            pack_mask_alpha(&mut rgba, gray);
        }
        let frame_idx = start_frame + processed;
        let u = build_post_uniforms(width, height, frame_idx, meta.fps, meta.duration, &params);
        let wipe_x = wipe_mode.map(|w| w.split_x(processed, count));
        renderer.submit_frame(
            FrameTag {
                frame_idx,
                pass_idx: 0,
                shot_num: 1,
                lens_mm: 0.0,
            },
            &rgba,
            &u,
            wipe_x,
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
    let audit_report = sink.audit.and_then(TemporalAuditor::finish);

    let report = PostprodReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        input: args.input.display().to_string(),
        input_sha256,
        preset: preset_name,
        mask: mask_report_str,
        mask_mode: mask_mode_str,
        lut: lut_report_str,
        lut_mix: lut_mix_rep,
        wipe: wipe_rep,
        show_mask: show_mask_rep,
        shaders: shader_paths,
        shader_sha256s,
        pass_count: report_pass_count,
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
        audit: audit_report,
        elapsed_seconds: started.elapsed().as_secs_f64(),
    };
    write_manifest(&manifest_path, &report)?;
    emit_report(&report, args.json);
    Ok(())
}
