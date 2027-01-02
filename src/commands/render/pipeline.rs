use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::assets::AssetRegistry;
use crate::cpu_raster::CpuRasterizer;
use crate::gpu::{
    FrameConsumer, FrameTag, GpuTransitionRunner, HeadlessRenderer, PostUniforms,
    TransitionBlendCtx, blend_transition_frame,
};
use crate::lua_rt::{EvalFrameConfig, PreparedFrame, SceneRuntime, SceneVars};
use crate::postprod::PostParams;
use crate::scene::{RenderPass, SceneInstance, ShadowMode, Triangle};
use crate::telemetry::{ShotFraming, analyze_frame_framing};

use super::backend::{FrameRenderer, uniforms_for_pass};
use super::sink::FrameSink;

struct PreparedCpuFrame {
    frame_idx: usize,
    shot_num: usize,
    lens_mm: f32,
    framing: Option<ShotFraming>,
    pass_buffers: Vec<Vec<u8>>,
}

pub(super) fn eval_post_uniforms(
    params: &PostParams,
    width: u32,
    height: u32,
    frame_idx: usize,
    fps: u32,
    total_frames: usize,
) -> PostUniforms {
    let fps_f = fps.max(1) as f64;
    let time_s = frame_idx as f64 / fps_f;
    let duration_s = total_frames as f64 / fps_f;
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
            fps_f as f32,
            duration_s as f32,
        ],
        params: params.eval(frame_idx, time_s, fps_f),
    }
}

pub(crate) struct SequenceConfig<'a> {
    pub(crate) scene_name: &'a str,
    pub(crate) scene_source: &'a str,
    pub(crate) vars: &'a SceneVars,
    pub(crate) registry: &'a Arc<AssetRegistry>,
    pub(crate) midpoint_shots: &'a HashMap<usize, (usize, String)>,
    pub(crate) passes: &'a [RenderPass],
    pub(crate) eval_pass: RenderPass,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: u32,
    pub(crate) total_frames: usize,
    pub(crate) start_frame: usize,
    pub(crate) count: usize,
    pub(crate) effective_jobs: usize,
    pub(crate) guides: bool,
    pub(crate) shadow_mode: ShadowMode,
    pub(crate) depth_range: Option<(f32, f32)>,
    pub(crate) post_params: Option<&'a PostParams>,
    pub(crate) shutter: u32,
    pub(crate) shutter_angle: f32,
    pub(crate) transparent: bool,
}

pub(crate) fn has_transitions_in_range(rt: &SceneRuntime, start: usize, count: usize) -> bool {
    let end = start + count;
    rt.info
        .shots
        .iter()
        .any(|s| s.shot >= 2 && s.transition.is_some() && s.first < end && s.end_exclusive > start)
}

pub(crate) fn run_sequence(
    renderer: &mut FrameRenderer,
    rt: &mut SceneRuntime,
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
) -> Result<()> {
    #[cfg(feature = "overlay-2d")]
    let need_overlay = rt.has_overlay();
    #[cfg(not(feature = "overlay-2d"))]
    let need_overlay = false;
    let need_transitions = has_transitions_in_range(rt, cfg.start_frame, cfg.count);
    // Keep GPU zero-copy NV12 fast-path for shutter motion blur when no transitions are active.
    if cfg.shutter > 1 && !need_transitions && matches!(renderer, FrameRenderer::Gpu(_)) {
        let FrameRenderer::Gpu(gpu) = renderer else {
            unreachable!();
        };
        return run_gpu_single_shutter(gpu, rt, sink, cfg, framing_records, need_overlay);
    }
    // Keep GPU zero-copy NV12 fast-path when only 2D overlays are active (no transitions or shutter).
    if need_overlay
        && !need_transitions
        && cfg.shutter == 1
        && matches!(renderer, FrameRenderer::Gpu(_))
        && cfg.effective_jobs == 1
    {
        let FrameRenderer::Gpu(gpu) = renderer else {
            unreachable!();
        };
        return run_gpu_single_with_overlay(gpu, rt, sink, cfg, framing_records);
    }
    if need_overlay || need_transitions || cfg.shutter > 1 {
        return run_composited_rgba(renderer, rt, sink, cfg, framing_records, need_overlay);
    }
    match renderer {
        FrameRenderer::CpuParallel(_) => run_cpu_parallel(sink, cfg, framing_records),
        FrameRenderer::Cpu(_) if cfg.effective_jobs > 1 => {
            run_cpu_parallel(sink, cfg, framing_records)
        }
        FrameRenderer::Cpu(cpu) => run_cpu_single(cpu, rt, sink, cfg, framing_records),
        FrameRenderer::Gpu(gpu) if cfg.effective_jobs == 1 => {
            run_gpu_single(gpu, rt, sink, cfg, framing_records)
        }
        FrameRenderer::Gpu(gpu) => run_gpu_parallel(gpu, sink, cfg, framing_records),
    }
}

fn run_composited_rgba(
    renderer: &mut FrameRenderer,
    rt: &mut SceneRuntime,
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
    #[cfg_attr(not(feature = "overlay-2d"), allow(unused_variables))] need_overlay: bool,
) -> Result<()> {
    let mut cached_prev_shot: Option<(usize, Vec<u8>)> = None;
    let mut tr_runners: HashMap<std::path::PathBuf, GpuTransitionRunner> = HashMap::new();
    let mut warned_cpu_wgsl = false;
    let vis_passes: Vec<RenderPass> = cfg
        .passes
        .iter()
        .copied()
        .filter(|p| matches!(p, RenderPass::Guide | RenderPass::Clean))
        .collect();
    let frame_bytes = (cfg.width * cfg.height * 4) as usize;
    let mut shutter_accums: Vec<super::shutter::ShutterAccum> =
        if cfg.shutter > 1 && !vis_passes.is_empty() {
            vis_passes
                .iter()
                .map(|_| super::shutter::ShutterAccum::new(frame_bytes))
                .collect()
        } else {
            Vec::new()
        };

    for i in 0..cfg.count {
        let frame_idx = cfg.start_frame + i;
        let (shot_num, local_frame, transition, prev_end_frame) = {
            let (shot, local) = rt.shot_for_frame(frame_idx)?;
            let prev_end = if shot.shot >= 2 {
                Some(rt.shot_info(shot.shot - 1).end_exclusive - 1)
            } else {
                None
            };
            (shot.shot, local, shot.transition.clone(), prev_end)
        };

        let (_, lens_mm) = rt.evaluate_frame(frame_idx, cfg.eval_pass)?;
        let base_u = rt.scene_data().build_uniforms_ext(
            cfg.width,
            cfg.height,
            cfg.eval_pass,
            cfg.guides,
            cfg.depth_range,
        )?;
        if let Some((sn, sname)) = cfg.midpoint_shots.get(&frame_idx) {
            let sd = rt.scene_data();
            framing_records.push(analyze_frame_framing(
                *sn,
                sname,
                frame_idx,
                &base_u,
                &sd.triangles,
                &sd.instances,
                cfg.registry,
            ));
        }
        let post_u = cfg.post_params.map(|p| {
            eval_post_uniforms(
                p,
                cfg.width,
                cfg.height,
                frame_idx,
                cfg.fps,
                cfg.total_frames,
            )
        });
        let has_control = vis_passes.len() != cfg.passes.len();
        let mut bufs: Vec<Vec<u8>> = if cfg.shutter > 1 && !has_control {
            cfg.passes.iter().map(|_| Vec::new()).collect()
        } else {
            let sd = rt.scene_data();
            renderer.render_passes_one(
                &base_u,
                &sd.triangles,
                &sd.instances,
                cfg.registry,
                cfg.passes,
                cfg.guides,
                post_u.as_ref(),
            )?
        };

        if cfg.shutter > 1 && !vis_passes.is_empty() {
            for acc in &mut shutter_accums {
                acc.clear(frame_bytes);
            }
            for s in 0..cfg.shutter {
                let offset = super::shutter::subframe_offset(s, cfg.shutter, cfg.shutter_angle);
                rt.evaluate_frame_at(frame_idx, offset, cfg.eval_pass)?;
                let su = rt.scene_data().build_uniforms_ext(
                    cfg.width,
                    cfg.height,
                    cfg.eval_pass,
                    cfg.guides,
                    cfg.depth_range,
                )?;
                #[cfg_attr(not(feature = "overlay-2d"), allow(unused_mut))]
                let mut sbufs = {
                    let sd = rt.scene_data();
                    renderer.render_passes_one(
                        &su,
                        &sd.triangles,
                        &sd.instances,
                        cfg.registry,
                        &vis_passes,
                        cfg.guides,
                        post_u.as_ref(),
                    )?
                };
                #[cfg(feature = "overlay-2d")]
                if need_overlay
                    && let Some(ov) = rt.render_overlay_for_frame_at(
                        frame_idx,
                        offset,
                        cfg.width,
                        cfg.height,
                        Some(su),
                    )?
                {
                    for sb in &mut sbufs {
                        crate::overlay::composite_pixmap_over_rgba(sb, cfg.width, cfg.height, &ov);
                    }
                }
                for (acc, sb) in shutter_accums.iter_mut().zip(sbufs.iter()) {
                    acc.accumulate_rgba(sb);
                }
            }
            let mut vi = 0usize;
            for (pass_idx, &p) in cfg.passes.iter().enumerate() {
                if matches!(p, RenderPass::Guide | RenderPass::Clean) {
                    shutter_accums[vi].resolve_into(cfg.shutter, &mut bufs[pass_idx]);
                    vi += 1;
                }
            }
        }

        // Shot transition blending (Guide pass only; control passes stay crisp).
        if let Some(ref tr) = transition
            && local_frame < tr.frames
            && let Some(prev_f) = prev_end_frame
            && let Some(guide_idx) = cfg.passes.iter().position(|p| *p == RenderPass::Guide)
        {
            let prev_buf = match cached_prev_shot.as_ref() {
                Some((cached_f, b)) if *cached_f == prev_f => b.clone(),
                _ => {
                    rt.evaluate_frame(prev_f, RenderPass::Guide)?;
                    let pu = rt.scene_data().build_uniforms_ext(
                        cfg.width,
                        cfg.height,
                        RenderPass::Guide,
                        cfg.guides,
                        cfg.depth_range,
                    )?;
                    let prev_post = cfg.post_params.map(|p| {
                        eval_post_uniforms(
                            p,
                            cfg.width,
                            cfg.height,
                            prev_f,
                            cfg.fps,
                            cfg.total_frames,
                        )
                    });
                    let mut pb = {
                        let sd = rt.scene_data();
                        renderer.render_passes_one(
                            &pu,
                            &sd.triangles,
                            &sd.instances,
                            cfg.registry,
                            &[RenderPass::Guide],
                            cfg.guides,
                            prev_post.as_ref(),
                        )?
                    };
                    let b = pb.remove(0);
                    cached_prev_shot = Some((prev_f, b.clone()));
                    b
                }
            };
            let t = (local_frame + 1) as f32 / (tr.frames + 1) as f32;
            let mut tr_ctx = TransitionBlendCtx {
                registry: cfg.registry,
                width: cfg.width,
                height: cfg.height,
                fps: cfg.fps,
                total_frames: cfg.total_frames,
                frame_idx,
                is_gpu: renderer.is_gpu(),
                force_software: false,
                runners: &mut tr_runners,
                warned_cpu_wgsl: &mut warned_cpu_wgsl,
            };
            bufs[guide_idx] =
                blend_transition_frame(tr, &prev_buf, &bufs[guide_idx], t, &mut tr_ctx)?;
        }

        // 2D overlay compositing (visual Guide/Clean passes only; never depth/matte/normal/edge/wire).
        #[cfg(feature = "overlay-2d")]
        if cfg.shutter == 1
            && need_overlay
            && let Some(ov) =
                rt.render_overlay_for_frame(frame_idx, cfg.width, cfg.height, Some(base_u))?
        {
            for (pass_idx, &p) in cfg.passes.iter().enumerate() {
                if matches!(p, RenderPass::Guide | RenderPass::Clean) {
                    crate::overlay::composite_pixmap_over_rgba(
                        &mut bufs[pass_idx],
                        cfg.width,
                        cfg.height,
                        &ov,
                    );
                }
            }
        }

        for (pass_idx, buf) in bufs.into_iter().enumerate() {
            sink.on_frame(
                FrameTag {
                    frame_idx,
                    pass_idx,
                    shot_num,
                    lens_mm,
                },
                buf,
            )?;
        }
    }
    Ok(())
}

fn run_cpu_single(
    cpu: &mut CpuRasterizer,
    rt: &mut SceneRuntime,
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
) -> Result<()> {
    for i in 0..cfg.count {
        let frame_idx = cfg.start_frame + i;
        let (shot_num, lens_mm) = rt.evaluate_frame(frame_idx, cfg.eval_pass)?;
        let base_u = rt.scene_data().build_uniforms_ext(
            cfg.width,
            cfg.height,
            cfg.eval_pass,
            cfg.guides,
            cfg.depth_range,
        )?;
        let sd = rt.scene_data();
        if let Some((sn, sname)) = cfg.midpoint_shots.get(&frame_idx) {
            framing_records.push(analyze_frame_framing(
                *sn,
                sname,
                frame_idx,
                &base_u,
                &sd.triangles,
                &sd.instances,
                cfg.registry,
            ));
        }
        let base_shadow = base_u.light[3];
        for (pass_idx, &p) in cfg.passes.iter().enumerate() {
            let u = uniforms_for_pass(&base_u, p, base_shadow, cfg.guides);
            let tag = FrameTag {
                frame_idx,
                pass_idx,
                shot_num,
                lens_mm,
            };
            let mut buf = sink.take_buffer(tag);
            if buf.len() != sink.frame_bytes {
                buf.resize(sink.frame_bytes, 0);
            }
            cpu.render_into(&u, &sd.triangles, &sd.instances, cfg.registry, &mut buf);
            sink.on_frame(tag, buf)?;
        }
    }
    Ok(())
}

fn cpu_worker_loop(
    worker_id: usize,
    cfg: &SequenceConfig<'_>,
    reg: Arc<AssetRegistry>,
    frame_bytes: usize,
    cancel: &AtomicBool,
    rgba_rx: Receiver<Vec<u8>>,
    tx: Sender<Result<PreparedCpuFrame>>,
) {
    let mut worker_rt = match SceneRuntime::load_source_with_registry_and_vars(
        cfg.scene_name,
        cfg.scene_source,
        Arc::clone(&reg),
        cfg.vars,
    ) {
        Ok(r) => {
            r.set_transparent_bg(cfg.transparent);
            r
        }
        Err(e) => {
            let _ = tx.send(Err(e));
            return;
        }
    };
    let mut worker_cpu = CpuRasterizer::new(cfg.width, cfg.height);
    worker_cpu.set_shadow_mode(cfg.shadow_mode);
    let mut reused_tris: Vec<Triangle> = Vec::new();
    let mut reused_insts: Vec<SceneInstance> = Vec::new();
    let mut i = worker_id;

    while i < cfg.count {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let frame_idx = cfg.start_frame + i;
        let eval_cfg = EvalFrameConfig {
            frame: frame_idx,
            pass: cfg.eval_pass,
            width: cfg.width,
            height: cfg.height,
            guides: cfg.guides,
            depth_range: cfg.depth_range,
        };
        let pf = match worker_rt.evaluate_frame_into(
            &eval_cfg,
            std::mem::take(&mut reused_tris),
            std::mem::take(&mut reused_insts),
        ) {
            Ok(pf) => pf,
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        let framing = cfg.midpoint_shots.get(&frame_idx).map(|(sn, sname)| {
            analyze_frame_framing(
                *sn,
                sname,
                frame_idx,
                &pf.uniforms,
                &pf.triangles,
                &pf.instances,
                &reg,
            )
        });
        let base_shadow = pf.uniforms.light[3];
        let mut pass_buffers = Vec::with_capacity(cfg.passes.len());
        for &p in cfg.passes {
            let u = uniforms_for_pass(&pf.uniforms, p, base_shadow, cfg.guides);
            let mut buf = rgba_rx
                .try_recv()
                .unwrap_or_else(|_| vec![0u8; frame_bytes]);
            if buf.len() != frame_bytes {
                buf.resize(frame_bytes, 0);
            }
            worker_cpu.render_into(&u, &pf.triangles, &pf.instances, &reg, &mut buf);
            pass_buffers.push(buf);
        }
        reused_tris = pf.triangles;
        reused_tris.clear();
        reused_insts = pf.instances;
        reused_insts.clear();

        let out = PreparedCpuFrame {
            frame_idx,
            shot_num: pf.shot_num,
            lens_mm: pf.lens_mm,
            framing,
            pass_buffers,
        };
        if tx.send(Ok(out)).is_err() {
            break;
        }
        i += cfg.effective_jobs;
    }
}

fn run_cpu_parallel(
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
) -> Result<()> {
    let cancel = AtomicBool::new(false);
    let frame_bytes = sink.frame_bytes;
    let (rgba_recycle_tx, rgba_recycle_rx) =
        bounded::<Vec<u8>>(cfg.effective_jobs * cfg.passes.len() * 2);

    std::thread::scope(|scope| {
        let mut rxs = Vec::with_capacity(cfg.effective_jobs);
        for w in 0..cfg.effective_jobs {
            let (tx, rx) = bounded::<Result<PreparedCpuFrame>>(2);
            rxs.push(rx);
            let cancel_ref = &cancel;
            let rgba_rx = rgba_recycle_rx.clone();
            let reg = Arc::clone(cfg.registry);
            scope.spawn(move || {
                cpu_worker_loop(w, cfg, reg, frame_bytes, cancel_ref, rgba_rx, tx);
            });
        }

        let mut loop_res: Result<()> = Ok(());
        for i in 0..cfg.count {
            let rx = &rxs[i % cfg.effective_jobs];
            let frame = match rx.recv() {
                Ok(Ok(f)) => f,
                Ok(Err(e)) => {
                    loop_res = Err(e);
                    break;
                }
                Err(_) => {
                    loop_res = Err(anyhow!(
                        "CPU render worker {} exited unexpectedly",
                        i % cfg.effective_jobs
                    ));
                    break;
                }
            };
            if let Some(f) = frame.framing {
                framing_records.push(f);
            }
            for (pass_idx, buf) in frame.pass_buffers.into_iter().enumerate() {
                let tag = FrameTag {
                    frame_idx: frame.frame_idx,
                    pass_idx,
                    shot_num: frame.shot_num,
                    lens_mm: frame.lens_mm,
                };
                if let Err(e) = sink.on_frame(tag, buf) {
                    loop_res = Err(e);
                    break;
                }
                if let Some(recycled) = sink.try_take_recycled(pass_idx) {
                    let _ = rgba_recycle_tx.try_send(recycled);
                }
            }
            if loop_res.is_err() {
                break;
            }
        }
        if loop_res.is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
        drop(rxs);
        loop_res
    })
}

fn run_gpu_single_shutter(
    gpu: &mut HeadlessRenderer,
    rt: &mut SceneRuntime,
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
    #[cfg_attr(not(feature = "overlay-2d"), allow(unused_variables))] need_overlay: bool,
) -> Result<()> {
    gpu.configure_passes(cfg.passes);
    let vis_indices: Vec<(usize, RenderPass)> = cfg
        .passes
        .iter()
        .enumerate()
        .filter_map(|(i, &p)| matches!(p, RenderPass::Guide | RenderPass::Clean).then_some((i, p)))
        .collect();
    let ctrl_indices: Vec<(usize, RenderPass)> = cfg
        .passes
        .iter()
        .enumerate()
        .filter_map(|(i, &p)| {
            (!matches!(p, RenderPass::Guide | RenderPass::Clean)).then_some((i, p))
        })
        .collect();

    for i in 0..cfg.count {
        let frame_idx = cfg.start_frame + i;
        let (shot_num, lens_mm) = rt.evaluate_frame(frame_idx, cfg.eval_pass)?;
        let base_u = rt.scene_data().build_uniforms_ext(
            cfg.width,
            cfg.height,
            cfg.eval_pass,
            cfg.guides,
            cfg.depth_range,
        )?;
        let post_u = cfg.post_params.map(|p| {
            eval_post_uniforms(
                p,
                cfg.width,
                cfg.height,
                frame_idx,
                cfg.fps,
                cfg.total_frames,
            )
        });
        if let Some((sn, sname)) = cfg.midpoint_shots.get(&frame_idx) {
            let sd = rt.scene_data();
            framing_records.push(analyze_frame_framing(
                *sn,
                sname,
                frame_idx,
                &base_u,
                &sd.triangles,
                &sd.instances,
                cfg.registry,
            ));
        }

        // Control passes remain crisp and unblurred at frame center (offset = 0.0).
        if !ctrl_indices.is_empty() {
            let sd = rt.scene_data();
            gpu.upload_frame(cfg.registry, &sd.triangles, &sd.instances)?;
            gpu.clear_overlay();
            let base_shadow = base_u.light[3];
            for &(pass_idx, p) in &ctrl_indices {
                let u = uniforms_for_pass(&base_u, p, base_shadow, cfg.guides);
                let tag = FrameTag {
                    frame_idx,
                    pass_idx,
                    shot_num,
                    lens_mm,
                };
                gpu.submit_pass_with_post(tag, &u, None, sink)?;
            }
        }

        // Visual passes accumulate strictly in VRAM (Rgba16Float) and resolve straight to NV12/readback.
        for &(pass_idx, p) in &vis_indices {
            gpu.begin_shutter_frame(cfg.shutter);
            for s in 0..cfg.shutter {
                let offset = super::shutter::subframe_offset(s, cfg.shutter, cfg.shutter_angle);
                rt.evaluate_frame_at(frame_idx, offset, cfg.eval_pass)?;
                let su = rt.scene_data().build_uniforms_ext(
                    cfg.width,
                    cfg.height,
                    cfg.eval_pass,
                    cfg.guides,
                    cfg.depth_range,
                )?;
                let sd = rt.scene_data();
                gpu.upload_frame(cfg.registry, &sd.triangles, &sd.instances)?;
                #[cfg(feature = "overlay-2d")]
                if need_overlay
                    && let Some(ov) = rt.render_overlay_for_frame_at(
                        frame_idx,
                        offset,
                        cfg.width,
                        cfg.height,
                        Some(su),
                    )?
                {
                    gpu.upload_overlay(ov.data());
                } else {
                    gpu.clear_overlay();
                }
                let u = uniforms_for_pass(&su, p, su.light[3], cfg.guides);
                gpu.submit_shutter_sample(&u, post_u.as_ref())?;
            }
            let tag = FrameTag {
                frame_idx,
                pass_idx,
                shot_num,
                lens_mm,
            };
            gpu.resolve_shutter_pass(tag, sink)?;
        }
    }
    gpu.clear_overlay();
    gpu.flush(sink)
}

fn run_gpu_single_with_overlay(
    gpu: &mut HeadlessRenderer,
    rt: &mut SceneRuntime,
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
) -> Result<()> {
    gpu.configure_passes(cfg.passes);
    for i in 0..cfg.count {
        let frame_idx = cfg.start_frame + i;
        let (shot_num, lens_mm) = rt.evaluate_frame(frame_idx, cfg.eval_pass)?;
        let base_u = rt.scene_data().build_uniforms_ext(
            cfg.width,
            cfg.height,
            cfg.eval_pass,
            cfg.guides,
            cfg.depth_range,
        )?;
        let sd = rt.scene_data();
        if let Some((sn, sname)) = cfg.midpoint_shots.get(&frame_idx) {
            framing_records.push(analyze_frame_framing(
                *sn,
                sname,
                frame_idx,
                &base_u,
                &sd.triangles,
                &sd.instances,
                cfg.registry,
            ));
        }
        gpu.upload_frame(cfg.registry, &sd.triangles, &sd.instances)?;
        #[cfg(feature = "overlay-2d")]
        if let Some(ov) =
            rt.render_overlay_for_frame(frame_idx, cfg.width, cfg.height, Some(base_u))?
        {
            gpu.upload_overlay(ov.data());
        } else {
            gpu.clear_overlay();
        }
        let post_u = cfg.post_params.map(|p| {
            eval_post_uniforms(
                p,
                cfg.width,
                cfg.height,
                frame_idx,
                cfg.fps,
                cfg.total_frames,
            )
        });
        let base_shadow = base_u.light[3];
        for (pass_idx, &p) in cfg.passes.iter().enumerate() {
            let u = uniforms_for_pass(&base_u, p, base_shadow, cfg.guides);
            let tag = FrameTag {
                frame_idx,
                pass_idx,
                shot_num,
                lens_mm,
            };
            gpu.submit_pass_with_post(tag, &u, post_u.as_ref(), sink)?;
        }
    }
    gpu.clear_overlay();
    gpu.flush(sink)
}

fn run_gpu_single(
    gpu: &mut HeadlessRenderer,
    rt: &mut SceneRuntime,
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
) -> Result<()> {
    gpu.configure_passes(cfg.passes);
    for i in 0..cfg.count {
        let frame_idx = cfg.start_frame + i;
        let (shot_num, lens_mm) = rt.evaluate_frame(frame_idx, cfg.eval_pass)?;
        let base_u = rt.scene_data().build_uniforms_ext(
            cfg.width,
            cfg.height,
            cfg.eval_pass,
            cfg.guides,
            cfg.depth_range,
        )?;
        let sd = rt.scene_data();
        if let Some((sn, sname)) = cfg.midpoint_shots.get(&frame_idx) {
            framing_records.push(analyze_frame_framing(
                *sn,
                sname,
                frame_idx,
                &base_u,
                &sd.triangles,
                &sd.instances,
                cfg.registry,
            ));
        }
        gpu.upload_frame(cfg.registry, &sd.triangles, &sd.instances)?;
        let post_u = cfg.post_params.map(|p| {
            eval_post_uniforms(
                p,
                cfg.width,
                cfg.height,
                frame_idx,
                cfg.fps,
                cfg.total_frames,
            )
        });
        let base_shadow = base_u.light[3];
        for (pass_idx, &p) in cfg.passes.iter().enumerate() {
            let u = uniforms_for_pass(&base_u, p, base_shadow, cfg.guides);
            let tag = FrameTag {
                frame_idx,
                pass_idx,
                shot_num,
                lens_mm,
            };
            gpu.submit_pass_with_post(tag, &u, post_u.as_ref(), sink)?;
        }
    }
    gpu.flush(sink)
}

fn gpu_worker_loop(
    worker_id: usize,
    cfg: &SequenceConfig<'_>,
    reg: Arc<AssetRegistry>,
    cancel: &AtomicBool,
    recycle_rx: Receiver<Vec<Triangle>>,
    irecycle_rx: Receiver<Vec<SceneInstance>>,
    tx: Sender<Result<PreparedFrame>>,
) {
    let mut worker_rt = match SceneRuntime::load_source_with_registry_and_vars(
        cfg.scene_name,
        cfg.scene_source,
        reg,
        cfg.vars,
    ) {
        Ok(r) => {
            r.set_transparent_bg(cfg.transparent);
            r
        }
        Err(e) => {
            let _ = tx.send(Err(e));
            return;
        }
    };
    let mut i = worker_id;
    while i < cfg.count {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let frame_idx = cfg.start_frame + i;
        let reused = recycle_rx.try_recv().unwrap_or_default();
        let reused_insts = irecycle_rx.try_recv().unwrap_or_default();
        let eval_cfg = EvalFrameConfig {
            frame: frame_idx,
            pass: cfg.eval_pass,
            width: cfg.width,
            height: cfg.height,
            guides: cfg.guides,
            depth_range: cfg.depth_range,
        };
        let res = worker_rt.evaluate_frame_into(&eval_cfg, reused, reused_insts);
        let failed = res.is_err();
        if tx.send(res).is_err() || failed {
            break;
        }
        i += cfg.effective_jobs;
    }
}

fn run_gpu_parallel(
    gpu: &mut HeadlessRenderer,
    sink: &mut FrameSink,
    cfg: &SequenceConfig<'_>,
    framing_records: &mut Vec<ShotFraming>,
) -> Result<()> {
    gpu.configure_passes(cfg.passes);
    let cancel = AtomicBool::new(false);
    let (tri_recycle_tx, tri_recycle_rx) = bounded::<Vec<Triangle>>(cfg.effective_jobs * 2);
    let (inst_recycle_tx, inst_recycle_rx) = bounded::<Vec<SceneInstance>>(cfg.effective_jobs * 2);

    std::thread::scope(|scope| {
        let mut rxs = Vec::with_capacity(cfg.effective_jobs);
        for w in 0..cfg.effective_jobs {
            let (tx, rx) = bounded::<Result<PreparedFrame>>(2);
            rxs.push(rx);
            let cancel_ref = &cancel;
            let recycle_rx = tri_recycle_rx.clone();
            let irecycle_rx = inst_recycle_rx.clone();
            let reg = Arc::clone(cfg.registry);
            scope.spawn(move || {
                gpu_worker_loop(w, cfg, reg, cancel_ref, recycle_rx, irecycle_rx, tx);
            });
        }

        let mut loop_res: Result<()> = Ok(());
        for i in 0..cfg.count {
            let rx = &rxs[i % cfg.effective_jobs];
            let prepared = match rx.recv() {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => {
                    loop_res = Err(e);
                    break;
                }
                Err(_) => {
                    loop_res = Err(anyhow!(
                        "Luau producer worker {} exited unexpectedly",
                        i % cfg.effective_jobs
                    ));
                    break;
                }
            };
            if let Some((sn, sname)) = cfg.midpoint_shots.get(&prepared.frame_idx) {
                framing_records.push(analyze_frame_framing(
                    *sn,
                    sname,
                    prepared.frame_idx,
                    &prepared.uniforms,
                    &prepared.triangles,
                    &prepared.instances,
                    cfg.registry,
                ));
            }
            if let Err(e) = gpu.upload_frame(cfg.registry, &prepared.triangles, &prepared.instances)
            {
                loop_res = Err(e);
                break;
            }
            let post_u = cfg.post_params.map(|p| {
                eval_post_uniforms(
                    p,
                    cfg.width,
                    cfg.height,
                    prepared.frame_idx,
                    cfg.fps,
                    cfg.total_frames,
                )
            });
            let base_shadow = prepared.uniforms.light[3];
            for (pass_idx, &p) in cfg.passes.iter().enumerate() {
                let u = uniforms_for_pass(&prepared.uniforms, p, base_shadow, cfg.guides);
                let tag = FrameTag {
                    frame_idx: prepared.frame_idx,
                    pass_idx,
                    shot_num: prepared.shot_num,
                    lens_mm: prepared.lens_mm,
                };
                if let Err(e) = gpu.submit_pass_with_post(tag, &u, post_u.as_ref(), sink) {
                    loop_res = Err(e);
                    break;
                }
            }
            if loop_res.is_err() {
                break;
            }
            let mut tris = prepared.triangles;
            tris.clear();
            let _ = tri_recycle_tx.try_send(tris);
            let mut insts = prepared.instances;
            insts.clear();
            let _ = inst_recycle_tx.try_send(insts);
        }

        if loop_res.is_err() {
            cancel.store(true, Ordering::Relaxed);
            drop(rxs);
            return loop_res;
        }
        drop(rxs);
        gpu.flush(sink)
    })
}
