//! Single-threaded and parallel scene validation (`validate`, `validate --all-frames`).

use anyhow::{Context, Result, anyhow, bail};
use std::sync::Arc;

use crate::inspect::{GeometryLintFinding, dedup_findings, lint_frame_geometry};
use crate::scene::RenderPass;
use crate::telemetry::{ShotFraming, analyze_frame_framing_with_depth};

use super::{CompatIssue, SceneRuntime, ShotValidation, ValidateConfig, ValidationReport};

impl SceneRuntime {
    fn collect_early_qa(&self, warnings: &mut Vec<String>, compat_issues: &mut Vec<CompatIssue>) {
        if !self.unknown_vars.is_empty() && !self.info.vars_schema.is_empty() {
            let valid_keys: Vec<&str> = self.info.vars_schema.keys().map(String::as_str).collect();
            let valid_list = valid_keys.join(", ");
            for key in &self.unknown_vars {
                let msg = format!(
                    "unknown_var: `{key}` is not declared in `vars_schema` (valid keys: {valid_list})"
                );
                warnings.push(msg.clone());
                compat_issues.push(CompatIssue {
                    severity: "warn",
                    code: "unknown_var",
                    message: msg,
                    fix: format!(
                        "Fix typo or declare `{key}` in `vars_schema` (or ignore if it is a `--batch` template column like `name`)."
                    ),
                });
            }
        }

        if let Some(bg) = self.info.beat_grid {
            for s in &self.info.shots {
                if !s.cut_in {
                    continue;
                }
                let b = bg.beat_at_frame(s.first, self.info.fps);
                let dist_beats = (b - b.round()).abs();
                let frames_per_beat = (60.0 / bg.bpm) * self.info.fps as f64;
                let dist_frames = dist_beats * frames_per_beat;
                if dist_frames > 1.0 {
                    let target_first = (b.round() * frames_per_beat).round().max(0.0) as usize;
                    let msg = format!(
                        "beat_align: shot {} ({}) cut at F{:04} is {dist_frames:.1} frames off nearest beat (beat={b:.2}, bpm={})",
                        s.shot, s.name, s.first, bg.bpm
                    );
                    warnings.push(msg.clone());
                    compat_issues.push(CompatIssue {
                        severity: "info",
                        code: "beat_align",
                        message: msg,
                        fix: format!(
                            "Adjust previous shot duration so shot {} starts near frame {target_first} (beat {:.0}).",
                            s.shot,
                            b.round()
                        ),
                    });
                }
            }
        }

        #[cfg(feature = "audio-mix")]
        for (idx, clip) in self.audio_clips.iter().enumerate() {
            if !clip.gain_db.is_finite() || clip.gain_db > 24.0 || clip.gain_db < -96.0 {
                let msg = format!(
                    "audio_sanity: audio[{}] ({}) has unusual gain_db={}",
                    idx + 1,
                    clip.src,
                    clip.gain_db
                );
                warnings.push(msg.clone());
                compat_issues.push(CompatIssue {
                    severity: "warn",
                    code: "audio_sanity",
                    message: msg,
                    fix: "Keep `gain_db` within -60..=+12 dB and normalize final loudness via `master = { lufs = -14 }`.".to_string(),
                });
            }
            if let Some(sfx_name) = crate::audio_mix::parse_sfx_src(&clip.src) {
                if !crate::audio_mix::is_valid_sfx(sfx_name) {
                    let msg = format!(
                        "audio_sfx_unknown: audio[{}] ({}) is not a built-in SFX",
                        idx + 1,
                        clip.src
                    );
                    warnings.push(msg.clone());
                    compat_issues.push(CompatIssue {
                        severity: "warn",
                        code: "audio_sfx_unknown",
                        message: msg,
                        fix: format!(
                            "Use one of: {} (e.g. `sfx = \"whoosh\"` or `src = \"sfx:click\"`).",
                            crate::audio_mix::SFX_NAMES.join(", ")
                        ),
                    });
                }
            } else if let Err(e) =
                crate::audio_mix::resolve_sandboxed_audio_path(&self.registry, &clip.src)
            {
                let msg = format!("audio_missing: audio[{}]: {e}", idx + 1);
                warnings.push(msg.clone());
                compat_issues.push(CompatIssue {
                    severity: "warn",
                    code: "audio_missing",
                    message: msg,
                    fix: "Ensure the audio file exists under the scene directory (or `--assets-dir`) and uses a relative path.".to_string(),
                });
            }
        }
    }

    pub fn validate(&mut self, cfg: ValidateConfig) -> Result<ValidationReport> {
        let width = cfg.width.or(self.info.width).unwrap_or(1920);
        let height = cfg.height.or(self.info.height).unwrap_or(1080);
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            bail!("invalid validation resolution {width}x{height} (expected 1..=4096)");
        }

        let effective_jobs = if cfg.all_frames {
            match cfg.jobs {
                Some(0) => bail!("--jobs must be >= 1"),
                Some(j) => j.clamp(1, 32).min(self.info.total_frames.max(1)),
                None if self.info.total_frames >= 30 => std::thread::available_parallelism()
                    .map(|v| v.get())
                    .unwrap_or(2)
                    .clamp(2, 4)
                    .min(self.info.total_frames),
                None => 1,
            }
        } else {
            1
        };

        if cfg.all_frames && effective_jobs > 1 {
            return self.validate_all_frames_parallel(width, height, effective_jobs, cfg);
        }

        let mut shot_reports = Vec::with_capacity(self.info.shots.len());
        let mut framing = Vec::with_capacity(self.info.shots.len());
        let mut warnings = Vec::new();
        let mut compat_issues: Vec<CompatIssue> = Vec::new();
        let mut geometry_lint: Vec<GeometryLintFinding> = Vec::new();
        #[cfg(feature = "overlay-2d")]
        let mut overlay_qa: Vec<crate::overlay::OverlayQaFinding> = Vec::new();
        let mut depth_min = f32::INFINITY;
        let mut depth_max = f32::NEG_INFINITY;
        let shots = self.info.shots.clone();

        for s in &shots {
            let mid_frame = s.first + s.frames / 2;
            let last_frame = s.end_exclusive - 1;
            let check_frames: Vec<usize> = if cfg.all_frames {
                (s.first..s.end_exclusive).collect()
            } else {
                let mut v = vec![s.first];
                if mid_frame != s.first && mid_frame != last_frame {
                    v.push(mid_frame);
                }
                if last_frame != s.first {
                    v.push(last_frame);
                }
                v
            };

            let mut first_tris = 0usize;
            let mut first_lens = 35.0_f32;
            let mut last_tris = 0usize;
            let mut last_lens = 35.0_f32;
            let mut warned_no_cam = false;
            let mut warned_empty = false;
            let mut mid_framing: Option<ShotFraming> = None;
            let mut extra_notes: Vec<String> = Vec::new();

            for &f in &check_frames {
                self.evaluate_frame(f, RenderPass::Guide)?;
                let sd = self.scene_data.borrow();
                let u = sd
                    .build_uniforms(width, height, RenderPass::Guide)
                    .with_context(|| {
                        format!("{}: shot {} ({}) frame {f}", self.path, s.shot, s.name)
                    })?;
                let tris_len = sd.total_triangles();
                let lens_mm = sd.lens_mm;
                let cam_set = sd.camera_set;
                if f == s.first {
                    first_tris = tris_len;
                    first_lens = lens_mm;
                }
                if f == last_frame {
                    last_tris = tris_len;
                    last_lens = lens_mm;
                }
                if !cam_set && !warned_no_cam {
                    let msg = format!(
                        "shot {} ({}) did not call scene:camera(...) on frame {f}",
                        s.shot, s.name
                    );
                    warnings.push(msg.clone());
                    compat_issues.push(CompatIssue {
                        severity: "warn",
                        code: "no_camera",
                        message: msg,
                        fix:
                            "Call `scene:camera(pos, target, lens_mm)` inside `stage(scene, beat)`."
                                .to_string(),
                    });
                    warned_no_cam = true;
                }
                if tris_len == 0 && !warned_empty {
                    let msg = format!(
                        "shot {} ({}) emitted 0 triangles on frame {f}",
                        s.shot, s.name
                    );
                    warnings.push(msg.clone());
                    compat_issues.push(CompatIssue {
                        severity: "warn",
                        code: "empty_shot",
                        message: msg,
                        fix: "Emit at least one primitive (`box`/`ball`/`ground`) or `.glb` model inside `stage(scene, beat)`.".to_string(),
                    });
                    warned_empty = true;
                }
                if f == mid_frame || f == s.first || f == last_frame {
                    geometry_lint.extend(lint_frame_geometry(
                        s.shot,
                        f,
                        sd.ground_y,
                        &sd.instances,
                        &self.registry,
                    ));
                    let (fr, db) = analyze_frame_framing_with_depth(
                        s.shot,
                        &s.name,
                        f,
                        &u,
                        &sd.triangles,
                        &sd.instances,
                        &self.registry,
                    );
                    if let Some((mn, mx)) = db {
                        depth_min = depth_min.min(mn);
                        depth_max = depth_max.max(mx);
                    }
                    #[cfg(feature = "overlay-2d")]
                    if self.has_overlay() {
                        drop(sd);
                        match self.audit_overlay_for_frame(s.shot, f, width, height, Some(u)) {
                            Ok(found) => overlay_qa.extend(found),
                            Err(e) => warnings.push(format!(
                                "overlay_error: shot {} ({}) F{f:04}: {e:#}",
                                s.shot, s.name
                            )),
                        }
                    }
                    if f == mid_frame {
                        mid_framing = Some(fr);
                    } else {
                        let edge_label = if f == s.first { "first" } else { "last" };
                        if let Some(ref b) = fr.lead {
                            if !b.visible {
                                extra_notes.push(format!(
                                    "LEAD not visible on {edge_label} frame (F{f:04})"
                                ));
                            } else if b.clipped {
                                extra_notes.push(format!(
                                    "LEAD clipped at frame edge on {edge_label} frame (F{f:04})"
                                ));
                            }
                        }
                    }
                }
            }

            if let Some(mut fr) = mid_framing {
                fr.notes.extend(extra_notes);
                framing.push(fr);
            }

            shot_reports.push(ShotValidation {
                shot: s.shot,
                name: s.name.clone(),
                frames: s.frames,
                first_triangles: first_tris,
                last_triangles: last_tris,
                first_lens_mm: first_lens,
                last_lens_mm: last_lens,
            });
        }

        self.collect_early_qa(&mut warnings, &mut compat_issues);

        #[cfg(all(feature = "overlay-2d", not(feature = "rich-2d")))]
        if overlay_qa.iter().any(|f| {
            f.message
                .chars()
                .any(|c| ('\u{0590}'..='\u{08FF}').contains(&c))
        }) {
            compat_issues.push(CompatIssue {
                severity: "warn",
                code: "missing_rich_2d",
                message: "Overlay text appears to contain RTL (Arabic/Hebrew) script, which requires text shaping.".to_string(),
                fix: "Rebuild with `--features rich-2d` (enables cosmic-text shaping, ligatures, RTL/BiDi, and font fallback).".to_string(),
            });
        }

        let suggested_depth_range =
            (depth_min.is_finite() && depth_max.is_finite() && depth_max >= depth_min).then(|| {
                let near = ((depth_min * 0.85).max(0.1) * 10.0).floor() / 10.0;
                let far = ((depth_max * 1.15).max(depth_min + 1.0) * 10.0).ceil() / 10.0;
                [near, far]
            });

        dedup_findings(&mut geometry_lint);
        #[cfg(feature = "overlay-2d")]
        crate::overlay::qa::dedup_overlay_findings(&mut overlay_qa);
        let (retained_meshes, models_loaded) = self.registry.retained_summary();
        Ok(ValidationReport {
            schema_version: crate::common::SCHEMA_VERSION,
            ok: true,
            scene: self.path.clone(),
            fps: self.info.fps,
            width,
            height,
            total_frames: self.info.total_frames,
            duration_seconds: self.info.duration_seconds,
            wgsl_ok: cfg.wgsl_ok,
            suggested_depth_range,
            shots: shot_reports,
            framing,
            models_loaded,
            retained_meshes,
            warnings,
            compat_issues,
            vars_schema: self.info.vars_schema.clone(),
            geometry_lint,
            #[cfg(feature = "overlay-2d")]
            overlay_qa,
            elapsed_ms: cfg.elapsed_start.elapsed().as_secs_f64() * 1000.0,
        })
    }

    fn validate_all_frames_parallel(
        &self,
        width: u32,
        height: u32,
        jobs: usize,
        cfg: ValidateConfig,
    ) -> Result<ValidationReport> {
        type FramingHit = (usize, usize, ShotFraming, Option<(f32, f32)>);
        #[derive(Default)]
        struct WorkerResult {
            frame_stats: Vec<(usize, usize, usize, f32, bool)>,
            framing_hits: Vec<FramingHit>,
            geom_lint: Vec<GeometryLintFinding>,
        }
        let shots = &self.info.shots;
        let total = self.info.total_frames;
        let scene_name = &self.path;
        let scene_source = &self.source;
        let reg = &self.registry;
        let vars = &self.vars;

        let worker_results: Vec<WorkerResult> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..jobs)
                .map(|worker_id| {
                    let reg_c = Arc::clone(reg);
                    scope.spawn(move || -> Result<WorkerResult> {
                        let mut wrt = SceneRuntime::load_source_with_registry_and_vars(
                            scene_name,
                            scene_source,
                            reg_c,
                            vars,
                        )?;
                        let mut res = WorkerResult::default();
                        let mut f = worker_id;
                        while f < total {
                            let (shot_num, lens_mm) = wrt.evaluate_frame(f, RenderPass::Guide)?;
                            let s = &shots[shot_num - 1];
                            let mid_frame = s.first + s.frames / 2;
                            let last_frame = s.end_exclusive - 1;
                            let sd = wrt.scene_data.borrow();
                            let u = sd
                                .build_uniforms(width, height, RenderPass::Guide)
                                .with_context(|| {
                                    format!("{scene_name}: shot {} ({}) frame {f}", s.shot, s.name)
                                })?;
                            let tris_len = sd.total_triangles();
                            let cam_set = sd.camera_set;
                            res.frame_stats
                                .push((f, shot_num, tris_len, lens_mm, cam_set));
                            if f == mid_frame || f == s.first || f == last_frame {
                                res.geom_lint.extend(lint_frame_geometry(
                                    s.shot,
                                    f,
                                    sd.ground_y,
                                    &sd.instances,
                                    &wrt.registry,
                                ));
                                let (fr, db) = analyze_frame_framing_with_depth(
                                    s.shot,
                                    &s.name,
                                    f,
                                    &u,
                                    &sd.triangles,
                                    &sd.instances,
                                    &wrt.registry,
                                );
                                res.framing_hits.push((shot_num, f, fr, db));
                            }
                            f += jobs;
                        }
                        Ok(res)
                    })
                })
                .collect();
            let mut out = Vec::with_capacity(handles.len());
            for h in handles {
                out.push(
                    h.join()
                        .map_err(|_| anyhow!("validation worker thread panicked"))??,
                );
            }
            Ok::<_, anyhow::Error>(out)
        })?;

        let mut all_stats = Vec::with_capacity(total);
        let mut all_framing = Vec::with_capacity(shots.len() * 3);
        let mut geometry_lint = Vec::new();
        for wr in worker_results {
            all_stats.extend(wr.frame_stats);
            all_framing.extend(wr.framing_hits);
            geometry_lint.extend(wr.geom_lint);
        }
        all_stats.sort_by_key(|x| x.0);
        all_framing.sort_by_key(|x| (x.0, x.1));
        geometry_lint.sort_by_key(|f| (f.shot, f.frame, f.code));
        dedup_findings(&mut geometry_lint);

        let mut warnings = Vec::new();
        let mut compat_issues: Vec<CompatIssue> = Vec::new();
        let mut shot_reports = Vec::with_capacity(shots.len());
        let mut depth_min = f32::INFINITY;
        let mut depth_max = f32::NEG_INFINITY;
        let mut framing = Vec::with_capacity(shots.len());

        for s in shots {
            let last_frame = s.end_exclusive - 1;
            let mid_frame = s.first + s.frames / 2;
            let mut first_tris = 0usize;
            let mut first_lens = 35.0_f32;
            let mut last_tris = 0usize;
            let mut last_lens = 35.0_f32;
            let mut warned_no_cam = false;
            let mut warned_empty = false;

            for &(f, _, tris_len, lens_mm, cam_set) in &all_stats[s.first..s.end_exclusive] {
                if f == s.first {
                    first_tris = tris_len;
                    first_lens = lens_mm;
                }
                if f == last_frame {
                    last_tris = tris_len;
                    last_lens = lens_mm;
                }
                if !cam_set && !warned_no_cam {
                    let msg = format!(
                        "shot {} ({}) did not call scene:camera(...) on frame {f}",
                        s.shot, s.name
                    );
                    warnings.push(msg.clone());
                    compat_issues.push(CompatIssue {
                        severity: "warn",
                        code: "no_camera",
                        message: msg,
                        fix:
                            "Call `scene:camera(pos, target, lens_mm)` inside `stage(scene, beat)`."
                                .to_string(),
                    });
                    warned_no_cam = true;
                }
                if tris_len == 0 && !warned_empty {
                    let msg = format!(
                        "shot {} ({}) emitted 0 triangles on frame {f}",
                        s.shot, s.name
                    );
                    warnings.push(msg.clone());
                    compat_issues.push(CompatIssue {
                        severity: "warn",
                        code: "empty_shot",
                        message: msg,
                        fix: "Emit at least one primitive (`box`/`ball`/`ground`) or `.glb` model inside `stage(scene, beat)`.".to_string(),
                    });
                    warned_empty = true;
                }
            }

            let mut mid_framing: Option<ShotFraming> = None;
            let mut extra_notes = Vec::new();
            for (sn, f, fr, db) in all_framing.iter().filter(|x| x.0 == s.shot) {
                let _ = sn;
                if let Some((mn, mx)) = *db {
                    depth_min = depth_min.min(mn);
                    depth_max = depth_max.max(mx);
                }
                if *f == mid_frame {
                    mid_framing = Some(fr.clone());
                } else {
                    let edge_label = if *f == s.first { "first" } else { "last" };
                    if let Some(ref b) = fr.lead {
                        if !b.visible {
                            extra_notes
                                .push(format!("LEAD not visible on {edge_label} frame (F{f:04})"));
                        } else if b.clipped {
                            extra_notes.push(format!(
                                "LEAD clipped at frame edge on {edge_label} frame (F{f:04})"
                            ));
                        }
                    }
                }
            }
            if let Some(mut fr) = mid_framing {
                fr.notes.extend(extra_notes);
                framing.push(fr);
            }
            shot_reports.push(ShotValidation {
                shot: s.shot,
                name: s.name.clone(),
                frames: s.frames,
                first_triangles: first_tris,
                last_triangles: last_tris,
                first_lens_mm: first_lens,
                last_lens_mm: last_lens,
            });
        }

        self.collect_early_qa(&mut warnings, &mut compat_issues);

        let suggested_depth_range =
            (depth_min.is_finite() && depth_max.is_finite() && depth_max >= depth_min).then(|| {
                let near = ((depth_min * 0.85).max(0.1) * 10.0).floor() / 10.0;
                let far = ((depth_max * 1.15).max(depth_min + 1.0) * 10.0).ceil() / 10.0;
                [near, far]
            });

        let (retained_meshes, models_loaded) = self.registry.retained_summary();
        Ok(ValidationReport {
            schema_version: crate::common::SCHEMA_VERSION,
            ok: true,
            scene: self.path.clone(),
            fps: self.info.fps,
            width,
            height,
            total_frames: self.info.total_frames,
            duration_seconds: self.info.duration_seconds,
            wgsl_ok: cfg.wgsl_ok,
            suggested_depth_range,
            shots: shot_reports,
            framing,
            models_loaded,
            retained_meshes,
            warnings,
            compat_issues,
            vars_schema: self.info.vars_schema.clone(),
            geometry_lint,
            #[cfg(feature = "overlay-2d")]
            overlay_qa: Vec::new(),
            elapsed_ms: cfg.elapsed_start.elapsed().as_secs_f64() * 1000.0,
        })
    }
}
