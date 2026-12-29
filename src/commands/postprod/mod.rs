mod helpers;

use anyhow::{Result, bail};
use fast_image_resize::Resizer;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::cli::{PostprodArgs, SCHEMA_VERSION};
use crate::gpu::{
    AdapterReport, FrameTag, LutPassConfig, MAX_POSTPROD_PASSES, MaskCompositeConfig, MaskMode,
    PostPassSpec, PostprodExtras, PostprodRenderer, WipeMode, load_and_validate_postprod_shader,
    prepare_postprod_shader_source,
};
use crate::inspect::{
    ContactSheetCollector, SheetMode, TemporalAuditReport, TemporalAuditor, read_png_rgba,
    resize_rgba, write_png_rgba,
};
use crate::postprod::{CubeLut, PostParams, all_presets, find_preset, srgb_u8_to_luma_u8};
use crate::sha256::{sha256_bytes, sha256_file};
use crate::video::{
    AudioPassthrough, MaskVideoConfig, VideoConfig, VideoProbeMeta, VideoReader, VideoReaderConfig,
    VideoWriter, decode_single_frame, find_ffmpeg_ffprobe, probe_input_video,
    resolve_video_encoder,
};

use super::{check_no_overwrite, sidecar_path, validate_resolution};
use helpers::{
    PostVideoSink, PostprodReport, SingleFrameSink, build_post_uniforms, emit_report, is_png_path,
    load_png_mask_gray, pack_mask_alpha, resolve_post_dims, write_manifest,
};

struct PostprodMeta {
    input: String,
    input_sha256: String,
    preset: Option<String>,
    mask: Option<String>,
    mask_mode: Option<String>,
    lut: Option<String>,
    lut_mix: Option<f32>,
    wipe: Option<String>,
    show_mask: Option<bool>,
    shaders: Vec<String>,
    shader_sha256s: Vec<String>,
    pass_count: usize,
    uses_history: bool,
    warmup_frames: usize,
    started: Instant,
}

#[derive(Default)]
struct RunOutcome {
    audio_copied: bool,
    encoder: Option<String>,
    video_path: Option<String>,
    video_sha256: Option<String>,
    still_path: Option<String>,
    contact_sheet_path: Option<String>,
    manifest_path: Option<String>,
    video: Option<VideoProbeMeta>,
    audit: Option<TemporalAuditReport>,
}

impl PostprodMeta {
    #[allow(clippy::too_many_arguments)]
    fn build_report(
        self,
        width: u32,
        height: u32,
        fps: f64,
        start_frame: usize,
        frame_count: usize,
        zero_copy_readback: bool,
        adapter: AdapterReport,
        out: RunOutcome,
    ) -> PostprodReport {
        PostprodReport {
            schema_version: SCHEMA_VERSION,
            ok: true,
            input: self.input,
            input_sha256: self.input_sha256,
            preset: self.preset,
            mask: self.mask,
            mask_mode: self.mask_mode,
            lut: self.lut,
            lut_mix: self.lut_mix,
            wipe: self.wipe,
            show_mask: self.show_mask,
            shaders: self.shaders,
            shader_sha256s: self.shader_sha256s,
            pass_count: self.pass_count,
            uses_history: self.uses_history,
            warmup_frames: self.warmup_frames,
            width,
            height,
            fps,
            start_frame,
            frame_count,
            zero_copy_readback,
            audio_copied: out.audio_copied,
            encoder: out.encoder,
            adapter,
            video_path: out.video_path,
            video_sha256: out.video_sha256,
            still_path: out.still_path,
            contact_sheet_path: out.contact_sheet_path,
            manifest_path: out.manifest_path,
            video: out.video,
            audit: out.audit,
            elapsed_seconds: self.started.elapsed().as_secs_f64(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_single_frame_png(
    out_path: &Path,
    width: u32,
    height: u32,
    software: bool,
    pass_specs: &[PostPassSpec],
    extras: &PostprodExtras,
    params: &mut PostParams,
    rgba: &[u8],
    frame_idx: usize,
    warmup_frames: usize,
    fps: f64,
    duration_s: f64,
    wipe_mode: Option<WipeMode>,
) -> Result<(AdapterReport, bool)> {
    let mut renderer = PostprodRenderer::new(width, height, software, pass_specs, extras, false)?;
    params.bake(fps);
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();
    let mut sink = SingleFrameSink {
        out: None,
        frame_bytes: (width as usize) * (height as usize) * 4,
    };
    let wipe_x = wipe_mode.map(|w| w.split_x(0, 1));
    if renderer.uses_history() && warmup_frames > 0 {
        for wi in (1..=warmup_frames).rev() {
            let wf = frame_idx.saturating_sub(wi);
            let wu = build_post_uniforms(width, height, wf, fps, duration_s, params);
            renderer.submit_frame(
                FrameTag {
                    frame_idx: wf,
                    pass_idx: 0,
                    shot_num: 1,
                    lens_mm: 0.0,
                },
                rgba,
                &wu,
                wipe_x,
                &mut sink,
            )?;
        }
        sink.out = None;
    }
    let u = build_post_uniforms(width, height, frame_idx, fps, duration_s, params);
    renderer.submit_frame(
        FrameTag {
            frame_idx,
            pass_idx: 0,
            shot_num: 1,
            lens_mm: 0.0,
        },
        rgba,
        &u,
        wipe_x,
        &mut sink,
    )?;
    renderer.flush(&mut sink)?;
    let out_rgba = sink
        .out
        .ok_or_else(|| anyhow::anyhow!("missing postprod output frame"))?;
    write_png_rgba(out_path, width, height, &out_rgba)?;
    Ok((adapter, zero_copy))
}

fn load_pass_specs(
    args: &PostprodArgs,
    preset_opt: Option<&crate::postprod::PostPreset>,
    total_passes: usize,
) -> Result<(Vec<PostPassSpec>, Vec<String>, Vec<String>)> {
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
                uses_depth_tex: rep.uses_depth_tex,
                uses_normal_tex: rep.uses_normal_tex,
                uses_matte_tex: rep.uses_matte_tex,
                uses_prev_tex: rep.uses_prev_tex,
                scale_div: pass.scale_div,
            });
            shader_paths.push(label);
            shader_sha256s.push(sha256_bytes(pass.wgsl.as_bytes()));
        }
    }
    for sp in &args.shaders {
        let (wgsl, rep) = load_and_validate_postprod_shader(sp)?;
        if rep.uses_gbuffer {
            bail!(
                "{}: shader uses G-buffer bindings (@binding 4..=6: depth_tex/normal_tex/matte_tex) which are only available in `mg-render render <scene.luau> --post-shader {}` (direct VRAM handoff)",
                sp.display(),
                sp.display()
            );
        }
        pass_specs.push(PostPassSpec {
            wgsl,
            uses_orig_tex: rep.uses_orig_tex,
            uses_depth_tex: false,
            uses_normal_tex: false,
            uses_matte_tex: false,
            uses_prev_tex: rep.uses_prev_tex,
            scale_div: 1,
        });
        shader_paths.push(sp.display().to_string());
        shader_sha256s.push(sha256_file(sp)?);
    }
    Ok((pass_specs, shader_paths, shader_sha256s))
}

fn load_params(
    preset_opt: Option<&crate::postprod::PostPreset>,
    params_path: Option<&Path>,
    use_shader_show_mask: bool,
) -> Result<PostParams> {
    let mut params = match (preset_opt, params_path) {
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
    Ok(params)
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

    if !args.generate && args.input.is_none() {
        bail!("provide an input video/PNG path or pass --generate");
    }
    if let Some(ref inp) = args.input
        && !args.generate
        && !inp.is_file()
    {
        bail!("input file not found: {}", inp.display());
    }
    if let Some(ref mp) = args.mask
        && !mp.is_file()
    {
        bail!("mask file not found: {}", mp.display());
    }

    let preset_opt = match args.preset.as_deref() {
        Some(name) => Some(find_preset(name).ok_or_else(|| {
            let available: Vec<&str> = all_presets().iter().map(|it| it.name).collect();
            anyhow::anyhow!(
                "unknown preset {name:?} (available: {})",
                available.join(", ")
            )
        })?),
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

    let resolved_mask_mode = args.mask.as_ref().map(|_| match args.mask_mode {
        MaskMode::Auto => {
            if preset_opt.is_some_and(|p| p.consumes_mask) {
                MaskMode::Shader
            } else {
                MaskMode::Composite
            }
        }
        explicit => explicit,
    });

    let lut_cfg = args
        .lut
        .as_deref()
        .map(|path| {
            Ok::<_, anyhow::Error>(LutPassConfig {
                lut: CubeLut::load_file(path)?,
                mix: args.lut_mix,
                space: args.lut_space,
            })
        })
        .transpose()?;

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
    let (pass_specs, shader_paths, shader_sha256s) =
        load_pass_specs(&args, preset_opt, total_passes)?;
    let input_path = args.input.clone();
    let input_sha256 = if args.generate {
        sha256_bytes(b"generate:blank-canvas")
    } else {
        sha256_file(input_path.as_deref().unwrap())?
    };
    let mut params = load_params(preset_opt, args.params.as_deref(), use_shader_show_mask)?;

    let meta_base = PostprodMeta {
        input: if args.generate {
            "generate://blank".to_string()
        } else {
            input_path.as_deref().unwrap().display().to_string()
        },
        input_sha256,
        preset: preset_opt.map(|p| p.name.to_string()),
        mask: args.mask.as_ref().map(|p| p.display().to_string()),
        mask_mode: resolved_mask_mode.map(|m| match m {
            MaskMode::Auto => "auto".to_string(),
            MaskMode::Composite => "composite".to_string(),
            MaskMode::Shader => "shader".to_string(),
        }),
        lut: args.lut.as_ref().map(|p| p.display().to_string()),
        lut_mix: args.lut.as_ref().map(|_| args.lut_mix),
        wipe: wipe_mode.map(WipeMode::label),
        show_mask: args.show_mask.then_some(true),
        shaders: shader_paths,
        shader_sha256s,
        pass_count: total_passes + extras.pass_count(),
        uses_history: pass_specs.iter().any(|s| s.uses_prev_tex),
        warmup_frames: args.warmup,
        started,
    };

    if args.generate {
        return run_generate_mode(
            &args,
            meta_base,
            &pass_specs,
            &extras,
            &mut params,
            wipe_mode,
        );
    }
    let input_ref = input_path.as_deref().unwrap();
    let input_stem = input_ref
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("post");
    let mask_is_png = args.mask.as_deref().is_some_and(is_png_path);

    if is_png_path(input_ref) {
        if let Some(ref mp) = args.mask
            && !is_png_path(mp)
        {
            bail!(
                "--mask video ({}) requires a video input; pass a PNG mask for PNG inputs",
                mp.display()
            );
        }
        let (src_w, src_h, src_rgba) = read_png_rgba(input_ref)?;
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

        let (adapter, zero_copy) = render_single_frame_png(
            &out_path,
            width,
            height,
            args.software,
            &pass_specs,
            &extras,
            &mut params,
            &rgba,
            0,
            args.warmup,
            24.0,
            1.0 / 24.0,
            wipe_mode,
        )?;
        let report = meta_base.build_report(
            width,
            height,
            24.0,
            0,
            1,
            zero_copy,
            adapter,
            RunOutcome {
                still_path: Some(out_path.display().to_string()),
                ..Default::default()
            },
        );
        emit_report(&report, args.json);
        return Ok(());
    }
    let mut args = args;
    args.input = Some(input_ref.to_path_buf());

    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
    let meta = probe_input_video(&ffprobe, input_ref)?;
    let crop = parse_post_crop(
        meta.width,
        meta.height,
        args.aspect.as_deref(),
        args.crop.as_deref(),
    )?;
    let (src_w, src_h) = match crop {
        Some([_, _, cw, ch]) => (cw, ch),
        None => (meta.width, meta.height),
    };
    let for_video = args.still.is_none() && !args.no_video;
    let (width, height) =
        resolve_post_dims(src_w, src_h, args.width, args.height, args.draft, for_video);
    validate_resolution(width, height, for_video)?;
    let scale_needed = (width, height) != (src_w, src_h);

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
            input_ref,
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
        let (adapter, zero_copy) = render_single_frame_png(
            &out_path,
            width,
            height,
            args.software,
            &pass_specs,
            &extras,
            &mut params,
            &rgba,
            still_frame,
            args.warmup,
            meta.fps,
            meta.duration,
            wipe_mode,
        )?;
        let report = meta_base.build_report(
            width,
            height,
            meta.fps,
            still_frame,
            1,
            zero_copy,
            adapter,
            RunOutcome {
                still_path: Some(out_path.display().to_string()),
                ..Default::default()
            },
        );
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

    #[cfg(feature = "overlay-2d")]
    let overlay_rt = match args.overlay.as_deref() {
        Some(p) => Some(crate::lua_rt::OverlayScriptRuntime::load_file(p)?),
        None => None,
    };
    #[cfg(not(feature = "overlay-2d"))]
    if args.overlay.is_some() {
        bail!("--overlay requires building mg-render with the `overlay-2d` feature");
    }
    #[cfg(feature = "overlay-2d")]
    let has_overlay = overlay_rt.is_some();
    #[cfg(not(feature = "overlay-2d"))]
    let has_overlay = false;

    let prefer_nv12 =
        !args.no_video && !has_overlay && width.is_multiple_of(2) && height.is_multiple_of(2);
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

    let static_mask_gray = if mask_is_png && let Some(mask_path) = args.mask.as_deref() {
        Some(load_png_mask_gray(
            mask_path,
            width,
            height,
            args.mask_invert,
        )?)
    } else {
        None
    };
    let mask_video = (!mask_is_png)
        .then(|| {
            args.mask.as_ref().map(|p| MaskVideoConfig {
                path: p.clone(),
                invert: args.mask_invert,
            })
        })
        .flatten();

    let copy_audio = meta.has_audio && !args.no_audio && !args.no_video;
    let writer = if args.no_video {
        None
    } else {
        let resolved_enc = resolve_video_encoder(args.hw, args.draft)?;
        let audio_source = copy_audio.then(|| AudioPassthrough {
            source_path: input_ref.to_path_buf(),
            start_sec: (start_frame > 0).then_some(start_frame as f64 / meta.fps),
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
            lossless_data: false,
            codec: args.codec,
            crf: args.crf,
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
        #[cfg(feature = "overlay-2d")]
        fps_f64: meta.fps,
        #[cfg(feature = "overlay-2d")]
        frame_count: count,
        #[cfg(feature = "overlay-2d")]
        overlay: overlay_rt,
    };

    let mut reader = VideoReader::spawn(
        &ffmpeg,
        input_ref,
        &VideoReaderConfig {
            width,
            height,
            scale_needed,
            crop,
            start_frame,
            frame_count: Some(count),
            r_frame_rate: meta.r_frame_rate.clone(),
            mask_video,
        },
    )?;

    let mut warmup_sink = SingleFrameSink {
        out: None,
        frame_bytes: (width as usize) * (height as usize) * 4,
    };
    let mut processed = 0usize;
    while processed < count {
        let Some(mut rgba) = reader.next_frame()? else {
            break;
        };
        if let Some(ref gray) = static_mask_gray {
            pack_mask_alpha(&mut rgba, gray);
        }
        let frame_idx = start_frame + processed;
        if processed == 0 && renderer.uses_history() && args.warmup > 0 {
            for wi in (1..=args.warmup).rev() {
                let wf = frame_idx.saturating_sub(wi);
                let wu = build_post_uniforms(width, height, wf, meta.fps, meta.duration, &params);
                renderer.submit_frame(
                    FrameTag {
                        frame_idx: wf,
                        pass_idx: 0,
                        shot_num: 1,
                        lens_mm: 0.0,
                    },
                    &rgba,
                    &wu,
                    wipe_mode.map(|w| w.split_x(0, count)),
                    &mut warmup_sink,
                )?;
            }
            renderer.flush(&mut warmup_sink)?;
            warmup_sink.out = None;
        }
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

    let report = meta_base.build_report(
        width,
        height,
        meta.fps,
        start_frame,
        processed,
        zero_copy,
        adapter,
        RunOutcome {
            audio_copied: copy_audio,
            encoder: encoder_used,
            video_path,
            video_sha256,
            contact_sheet_path,
            manifest_path: Some(manifest_path.display().to_string()),
            video: video_meta,
            audit: audit_report,
            ..Default::default()
        },
    );
    write_manifest(&manifest_path, &report)?;
    emit_report(&report, args.json);
    Ok(())
}

fn parse_post_crop(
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

fn run_generate_mode(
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
            &out_path,
            width,
            height,
            args.software,
            pass_specs,
            extras,
            params,
            &blank_rgba,
            still_idx,
            args.warmup,
            fps,
            duration_s,
            wipe_mode,
        )?;
        let report = meta_base.build_report(
            width,
            height,
            fps,
            still_idx,
            1,
            zero_copy,
            adapter,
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
        let resolved_enc = resolve_video_encoder(args.hw, args.draft)?;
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
        let mut warmup_sink = SingleFrameSink {
            out: None,
            frame_bytes: (width as usize) * (height as usize) * 4,
        };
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
        width,
        height,
        fps,
        start_frame,
        frames,
        zero_copy,
        adapter,
        outcome,
    );
    write_manifest(&manifest_path, &report)?;
    emit_report(&report, args.json);
    Ok(())
}
