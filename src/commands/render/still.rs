use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::assets::AssetRegistry;
use crate::cli::RenderArgs;
use crate::gpu::InlinePostConfig;
use crate::inspect::{write_png_rgba, write_quad_view_png};
use crate::lua_rt::SceneRuntime;
use crate::scene::RenderPass;
use crate::telemetry::analyze_frame_framing;

use super::super::{check_no_overwrite, derive_pass_path};
use super::backend::FrameRenderer;
use super::pipeline::eval_post_uniforms;
use super::{PassOutputReport, RenderReport, emit_render_report};

pub(super) struct StillRequest<'a> {
    pub(super) args: &'a RenderArgs,
    pub(super) scene_stem: &'a str,
    pub(super) scene_sha256: String,
    pub(super) still_frame: usize,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) passes: &'a [RenderPass],
    pub(super) is_multi_pass: bool,
    pub(super) solo_clean: bool,
    pub(super) depth_range: Option<(f32, f32)>,
    pub(super) inline_post: Option<&'a InlinePostConfig>,
    pub(super) shutter: u32,
    pub(super) shutter_angle: f32,
    pub(super) started: Instant,
}

pub(super) fn run_still_mode(
    req: &StillRequest<'_>,
    rt: &mut SceneRuntime,
    registry: &Arc<AssetRegistry>,
) -> Result<()> {
    let args = req.args;
    let still_frame = req.still_frame;
    let width = req.width;
    let height = req.height;
    let fps = rt.info.fps;
    let depth_range_json = req.depth_range.map(|(n, f)| [n, f]);

    let (eval_pass, render_passes, still_paths) = if args.quad_view {
        let out_path = args.out.clone().unwrap_or_else(|| {
            PathBuf::from("renders").join(format!("{}-quad-f{still_frame:04}.png", req.scene_stem))
        });
        check_no_overwrite(&[out_path.as_path()], args.force)?;
        (
            RenderPass::Guide,
            vec![
                RenderPass::Guide,
                RenderPass::Depth,
                RenderPass::Matte,
                RenderPass::Wire,
            ],
            vec![out_path],
        )
    } else {
        let base_out = args.out.clone().unwrap_or_else(|| {
            PathBuf::from("renders").join(format!(
                "{}-{}-f{still_frame:04}.png",
                req.scene_stem,
                req.passes[0].as_str()
            ))
        });
        let paths: Vec<PathBuf> = req
            .passes
            .iter()
            .map(|&p| derive_pass_path(&base_out, p, req.is_multi_pass))
            .collect();
        let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
        check_no_overwrite(&refs, args.force)?;
        let eval = if req.solo_clean {
            RenderPass::Clean
        } else {
            RenderPass::Guide
        };
        (eval, req.passes.to_vec(), paths)
    };

    let (shot_num, _) = rt.evaluate_frame(still_frame, eval_pass)?;
    let shot_name = rt.shot_info(shot_num).name.clone();
    let base_u = rt.scene_data().build_uniforms_ext(
        width,
        height,
        eval_pass,
        args.guides,
        req.depth_range,
    )?;
    let framing = vec![analyze_frame_framing(
        shot_num,
        &shot_name,
        still_frame,
        &base_u,
        &rt.scene_data().triangles,
        &rt.scene_data().instances,
        registry,
    )];

    if args.pathtrace {
        let out_path = args.out.clone().unwrap_or_else(|| {
            PathBuf::from("renders").join(format!(
                "{}-pathtrace-f{still_frame:04}.png",
                req.scene_stem
            ))
        });
        check_no_overwrite(&[out_path.as_path()], args.force)?;
        let (buf, adapter, _tri_count) = crate::gpu::render_pathtrace_still(
            &base_u,
            &rt.scene_data().triangles,
            &rt.scene_data().instances,
            registry,
            &crate::gpu::PathtraceConfig {
                spp: args.spp,
                max_bounces: args.bounces,
                seed: 42,
                software: args.software,
                denoise: !args.no_denoise,
                agx: args.tonemap == crate::cli::PathtraceTonemap::Agx,
            },
        )?;
        #[cfg_attr(not(feature = "overlay-2d"), allow(unused_mut))]
        let mut final_buf = buf;
        #[cfg(feature = "overlay-2d")]
        if rt.has_overlay()
            && let Some(ov) =
                rt.render_overlay_for_frame(still_frame, width, height, Some(base_u))?
        {
            crate::overlay::composite_pixmap_over_rgba(&mut final_buf, width, height, &ov);
        }
        if out_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exr"))
        {
            crate::inspect::write_exr_from_rgba8(&out_path, width, height, &final_buf)?;
        } else {
            write_png_rgba(&out_path, width, height, &final_buf)?;
        }
        let (retained_meshes, models_loaded) = registry.retained_summary();
        let report = RenderReport {
            schema_version: crate::cli::SCHEMA_VERSION,
            ok: true,
            scene: rt.path.clone(),
            scene_sha256: req.scene_sha256.clone(),
            pass: "pathtrace".to_string(),
            width,
            height,
            fps,
            start_frame: still_frame,
            frame_count: 1,
            jobs: 1,
            msaa: 1,
            shutter: 1,
            guides: args.guides,
            shadows: "pathtrace".to_string(),
            data_lossless: false,
            post_passes: 0,
            post_uses_gbuffer: false,
            depth_range: depth_range_json,
            zero_copy_readback: false,
            encoder: None,
            adapter,
            video_path: None,
            video_sha256: None,
            still_path: Some(out_path.display().to_string()),
            contact_sheet_path: None,
            cuts_path: None,
            manifest_path: None,
            video: None,
            pass_outputs: vec![PassOutputReport {
                pass: "pathtrace".to_string(),
                video_path: None,
                video_sha256: None,
                still_path: Some(out_path.display().to_string()),
                video: None,
            }],
            framing,
            audit: None,
            audio_audit: None,
            vars: if rt.vars.is_empty() {
                None
            } else {
                Some(rt.vars.clone())
            },
            cache_hit_shots: None,
            cache_miss_shots: None,
            retained_meshes,
            models_loaded,
            elapsed_seconds: req.started.elapsed().as_secs_f64(),
        };
        emit_render_report(&report, args.json);
        return Ok(());
    }

    let mut renderer =
        FrameRenderer::open(width, height, args.software, args.cpu_raster, args.msaa);
    renderer.set_shadow_mode(args.shadows);
    let post_u = if let Some(ip) = req.inline_post {
        renderer.configure_inline_post(ip)?;
        Some(eval_post_uniforms(
            &ip.params,
            width,
            height,
            still_frame,
            fps,
            rt.info.total_frames,
        ))
    } else {
        None
    };
    let adapter = renderer.adapter_info().clone();
    let zero_copy = renderer.is_zero_copy_readback();
    let msaa = renderer.msaa_samples();

    let vis_passes: Vec<RenderPass> = render_passes
        .iter()
        .copied()
        .filter(|p| matches!(p, RenderPass::Guide | RenderPass::Clean))
        .collect();
    let has_control = vis_passes.len() != render_passes.len();

    #[cfg_attr(not(feature = "overlay-2d"), allow(unused_mut))]
    let mut bufs: Vec<Vec<u8>> = if req.shutter > 1 && !has_control {
        render_passes.iter().map(|_| Vec::new()).collect()
    } else {
        renderer.render_passes_one(
            &base_u,
            &rt.scene_data().triangles,
            &rt.scene_data().instances,
            registry,
            &render_passes,
            args.guides,
            post_u.as_ref(),
        )?
    };
    if req.shutter > 1 {
        if let FrameRenderer::Gpu(gpu) = &mut renderer
            && !vis_passes.is_empty()
        {
            for (i, &p) in render_passes.iter().enumerate() {
                if !matches!(p, RenderPass::Guide | RenderPass::Clean) {
                    continue;
                }
                gpu.begin_shutter_frame(req.shutter);
                for s in 0..req.shutter {
                    let offset = super::shutter::subframe_offset(s, req.shutter, req.shutter_angle);
                    rt.evaluate_frame_at(still_frame, offset, eval_pass)?;
                    let su = rt.scene_data().build_uniforms_ext(
                        width,
                        height,
                        eval_pass,
                        args.guides,
                        req.depth_range,
                    )?;
                    let sd = rt.scene_data();
                    gpu.upload_frame(registry, &sd.triangles, &sd.instances)?;
                    #[cfg(feature = "overlay-2d")]
                    if rt.has_overlay()
                        && let Some(ov) = rt.render_overlay_for_frame_at(
                            still_frame,
                            offset,
                            width,
                            height,
                            Some(su),
                        )?
                    {
                        gpu.upload_overlay(ov.data());
                    } else {
                        gpu.clear_overlay();
                    }
                    let u = super::backend::uniforms_for_pass(&su, p, su.light[3], args.guides);
                    gpu.submit_shutter_sample(&u, post_u.as_ref())?;
                }
                let mut collector =
                    crate::gpu::SingleFrameConsumer::new((width * height * 4) as usize);
                let tag = crate::gpu::FrameTag {
                    frame_idx: still_frame,
                    pass_idx: i,
                    shot_num,
                    lens_mm: 0.0,
                };
                gpu.resolve_shutter_pass(tag, &mut collector)?;
                gpu.flush(&mut collector)?;
                if let Some(frame) = collector.take() {
                    bufs[i] = frame;
                }
            }
            gpu.clear_overlay();
        } else if !vis_passes.is_empty() {
            let frame_bytes = (width * height * 4) as usize;
            let mut accums: Vec<super::shutter::ShutterAccum> = vis_passes
                .iter()
                .map(|_| super::shutter::ShutterAccum::new(frame_bytes))
                .collect();
            for s in 0..req.shutter {
                let offset = super::shutter::subframe_offset(s, req.shutter, req.shutter_angle);
                rt.evaluate_frame_at(still_frame, offset, eval_pass)?;
                let su = rt.scene_data().build_uniforms_ext(
                    width,
                    height,
                    eval_pass,
                    args.guides,
                    req.depth_range,
                )?;
                #[cfg_attr(not(feature = "overlay-2d"), allow(unused_mut))]
                let mut sbufs = renderer.render_passes_one(
                    &su,
                    &rt.scene_data().triangles,
                    &rt.scene_data().instances,
                    registry,
                    &vis_passes,
                    args.guides,
                    post_u.as_ref(),
                )?;
                #[cfg(feature = "overlay-2d")]
                if rt.has_overlay()
                    && let Some(ov) = rt.render_overlay_for_frame_at(
                        still_frame,
                        offset,
                        width,
                        height,
                        Some(su),
                    )?
                {
                    for sb in &mut sbufs {
                        crate::overlay::composite_pixmap_over_rgba(sb, width, height, &ov);
                    }
                }
                for (acc, sb) in accums.iter_mut().zip(sbufs.iter()) {
                    acc.accumulate_rgba(sb);
                }
            }
            let mut vi = 0usize;
            for (i, &p) in render_passes.iter().enumerate() {
                if matches!(p, RenderPass::Guide | RenderPass::Clean) {
                    accums[vi].resolve_into(req.shutter, &mut bufs[i]);
                    vi += 1;
                }
            }
        }
    } else {
        #[cfg(feature = "overlay-2d")]
        if rt.has_overlay()
            && let Some(ov) =
                rt.render_overlay_for_frame(still_frame, width, height, Some(base_u))?
        {
            for (i, &p) in render_passes.iter().enumerate() {
                if matches!(p, RenderPass::Guide | RenderPass::Clean) {
                    crate::overlay::composite_pixmap_over_rgba(&mut bufs[i], width, height, &ov);
                }
            }
        }
    }
    let (retained_meshes, models_loaded) = registry.retained_summary();

    let (report_pass, pass_outputs) = if args.quad_view {
        let guide_label = format!("GUIDE S{shot_num:02} F{still_frame:04}");
        write_quad_view_png(
            &still_paths[0],
            width,
            height,
            &[
                (&guide_label, &bufs[0]),
                ("DEPTH", &bufs[1]),
                ("MATTE", &bufs[2]),
                ("WIRE", &bufs[3]),
            ],
        )?;
        (
            "quad".to_string(),
            vec![PassOutputReport {
                pass: "quad".to_string(),
                video_path: None,
                video_sha256: None,
                still_path: Some(still_paths[0].display().to_string()),
                video: None,
            }],
        )
    } else {
        let mut outputs = Vec::with_capacity(req.passes.len());
        for (i, &p) in req.passes.iter().enumerate() {
            if still_paths[i]
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exr"))
            {
                crate::inspect::write_exr_from_rgba8(&still_paths[i], width, height, &bufs[i])?;
            } else {
                write_png_rgba(&still_paths[i], width, height, &bufs[i])?;
            }
            outputs.push(PassOutputReport {
                pass: p.as_str().to_string(),
                video_path: None,
                video_sha256: None,
                still_path: Some(still_paths[i].display().to_string()),
                video: None,
            });
        }
        (req.passes[0].as_str().to_string(), outputs)
    };

    let report = RenderReport {
        schema_version: crate::cli::SCHEMA_VERSION,
        ok: true,
        scene: rt.path.clone(),
        scene_sha256: req.scene_sha256.clone(),
        pass: report_pass,
        width,
        height,
        fps,
        start_frame: still_frame,
        frame_count: 1,
        jobs: 1,
        msaa,
        shutter: req.shutter,
        guides: args.guides,
        shadows: args.shadows.as_str().to_string(),
        data_lossless: args.data_lossless,
        post_passes: req.inline_post.map_or(0, InlinePostConfig::pass_count),
        post_uses_gbuffer: req.inline_post.is_some_and(InlinePostConfig::uses_gbuffer),
        depth_range: depth_range_json,
        zero_copy_readback: zero_copy,
        encoder: None,
        adapter,
        video_path: None,
        video_sha256: None,
        still_path: Some(still_paths[0].display().to_string()),
        contact_sheet_path: None,
        cuts_path: None,
        manifest_path: None,
        video: None,
        pass_outputs,
        framing,
        audit: None,
        audio_audit: None,
        vars: if rt.vars.is_empty() {
            None
        } else {
            Some(rt.vars.clone())
        },
        cache_hit_shots: None,
        cache_miss_shots: None,
        retained_meshes,
        models_loaded,
        elapsed_seconds: req.started.elapsed().as_secs_f64(),
    };
    emit_render_report(&report, args.json);
    Ok(())
}
