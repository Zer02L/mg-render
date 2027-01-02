use anyhow::Result;
use std::path::{Path, PathBuf};

use crate::gpu::{FrameConsumer, FrameTag, nv12_to_rgba};
use crate::inspect::{
    ContactSheetCollector, CutStripCollector, TemporalAuditReport, TemporalAuditor,
};
use crate::scene::RenderPass;
use crate::sha256::sha256_file;
use crate::video::{VideoPixelFormat, VideoWriter};

use super::PassOutputReport;

pub(crate) struct SinkOutputs {
    pub(crate) pass_outputs: Vec<PassOutputReport>,
    pub(crate) sheet_path: Option<PathBuf>,
    pub(crate) cuts_path: Option<PathBuf>,
    pub(crate) audit: Option<TemporalAuditReport>,
}

pub(crate) struct FrameSink {
    writers: Vec<Option<VideoWriter>>,
    sheet: Option<ContactSheetCollector>,
    cut_strip: Option<CutStripCollector>,
    audit: Option<(usize, TemporalAuditor)>,
    local_buf: Option<Vec<u8>>,
    scratch_rgba: Vec<u8>,
    pixel_format: VideoPixelFormat,
    width: u32,
    height: u32,
    pub(super) frame_bytes: usize,
    fps: u32,
}

pub(crate) struct FrameSinkConfig {
    pub(crate) pixel_format: VideoPixelFormat,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: u32,
}

impl FrameSink {
    pub(crate) fn new(
        writers: Vec<Option<VideoWriter>>,
        sheet: Option<ContactSheetCollector>,
        cut_strip: Option<CutStripCollector>,
        audit: Option<(usize, TemporalAuditor)>,
        cfg: FrameSinkConfig,
    ) -> Self {
        let frame_bytes = cfg.pixel_format.frame_bytes(cfg.width, cfg.height);
        Self {
            writers,
            sheet,
            cut_strip,
            audit,
            local_buf: Some(Vec::with_capacity(frame_bytes)),
            scratch_rgba: Vec::new(),
            pixel_format: cfg.pixel_format,
            width: cfg.width,
            height: cfg.height,
            frame_bytes,
            fps: cfg.fps,
        }
    }

    pub(super) fn try_take_recycled(&mut self, pass_idx: usize) -> Option<Vec<u8>> {
        if let Some(Some(w)) = self.writers.get(pass_idx) {
            w.try_take_buffer()
        } else {
            self.local_buf.take()
        }
    }

    pub(crate) fn finish(
        mut self,
        passes: &[RenderPass],
        pass_video_paths: &[PathBuf],
        sheet_out_path: &Path,
        cuts_out_path: &Path,
    ) -> Result<SinkOutputs> {
        // Signal EOF to every ffmpeg encoder simultaneously so flushing, +faststart, and probes overlap.
        for w in self.writers.iter_mut().flatten() {
            w.close_stdin();
        }
        let active_writers = self.writers.iter().filter(|w| w.is_some()).count();
        let pass_outputs: Vec<PassOutputReport> = if active_writers > 1 {
            std::thread::scope(|scope| {
                let handles: Vec<_> = self
                    .writers
                    .into_iter()
                    .enumerate()
                    .map(|(idx, w_opt)| {
                        let pass_name = passes[idx].as_str().to_string();
                        let path = &pass_video_paths[idx];
                        scope.spawn(move || -> Result<PassOutputReport> {
                            let (v_path, v_sha, v_meta) = if let Some(w) = w_opt {
                                let meta = w.finish()?;
                                let hash = if path.is_file() {
                                    Some(sha256_file(path)?)
                                } else {
                                    None
                                };
                                (Some(path.display().to_string()), hash, Some(meta))
                            } else {
                                (None, None, None)
                            };
                            Ok(PassOutputReport {
                                pass: pass_name,
                                video_path: v_path,
                                video_sha256: v_sha,
                                still_path: None,
                                video: v_meta,
                            })
                        })
                    })
                    .collect();
                let mut out = Vec::with_capacity(handles.len());
                let mut first_err: Option<anyhow::Error> = None;
                for h in handles {
                    match h.join() {
                        Ok(Ok(rep)) => out.push(rep),
                        Ok(Err(e)) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                        Err(_) => {
                            if first_err.is_none() {
                                first_err = Some(anyhow::anyhow!("ffmpeg finish thread panicked"));
                            }
                        }
                    }
                }
                if let Some(err) = first_err {
                    Err(err)
                } else {
                    Ok(out)
                }
            })?
        } else {
            let mut out = Vec::with_capacity(passes.len());
            for (idx, w_opt) in self.writers.into_iter().enumerate() {
                let (v_path, v_sha, v_meta) = if let Some(w) = w_opt {
                    let meta = w.finish()?;
                    let hash = if pass_video_paths[idx].is_file() {
                        Some(sha256_file(&pass_video_paths[idx])?)
                    } else {
                        None
                    };
                    (
                        Some(pass_video_paths[idx].display().to_string()),
                        hash,
                        Some(meta),
                    )
                } else {
                    (None, None, None)
                };
                out.push(PassOutputReport {
                    pass: passes[idx].as_str().to_string(),
                    video_path: v_path,
                    video_sha256: v_sha,
                    still_path: None,
                    video: v_meta,
                });
            }
            out
        };

        let sheet_path = if let Some(s) = self.sheet {
            s.finish(sheet_out_path)?;
            Some(sheet_out_path.to_path_buf())
        } else {
            None
        };

        let cuts_path = if let Some(c) = self.cut_strip {
            if c.has_cuts() && c.finish(cuts_out_path)? {
                Some(cuts_out_path.to_path_buf())
            } else {
                None
            }
        } else {
            None
        };

        let audit = self.audit.and_then(|(_, auditor)| auditor.finish());

        Ok(SinkOutputs {
            pass_outputs,
            sheet_path,
            cuts_path,
            audit,
        })
    }
}

impl FrameConsumer for FrameSink {
    fn take_buffer(&mut self, tag: FrameTag) -> Vec<u8> {
        if let Some(Some(w)) = self.writers.get(tag.pass_idx) {
            return w.take_buffer();
        }
        self.local_buf
            .take()
            .unwrap_or_else(|| Vec::with_capacity(self.frame_bytes))
    }

    fn on_frame(&mut self, tag: FrameTag, buf: Vec<u8>) -> Result<()> {
        if self.pixel_format == VideoPixelFormat::Nv12 {
            let need_sheet =
                tag.pass_idx == 0 && self.sheet.as_ref().is_some_and(|s| s.wants(tag.frame_idx));
            let need_cuts = tag.pass_idx == 0
                && self
                    .cut_strip
                    .as_ref()
                    .is_some_and(|c| c.wants(tag.frame_idx));
            if need_sheet || need_cuts {
                nv12_to_rgba(self.width, self.height, &buf, &mut self.scratch_rgba);
                if need_sheet && let Some(ref mut s) = self.sheet {
                    s.capture(
                        tag.frame_idx,
                        &self.scratch_rgba,
                        tag.shot_num,
                        self.fps,
                        tag.lens_mm,
                    )?;
                }
                if need_cuts && let Some(ref mut c) = self.cut_strip {
                    c.capture(tag.frame_idx, &self.scratch_rgba)?;
                }
            }
            if let Some((target_pass, ref mut auditor)) = self.audit
                && tag.pass_idx == target_pass
            {
                auditor.capture_nv12(tag.frame_idx, tag.shot_num, &buf);
            }
        } else {
            if tag.pass_idx == 0 {
                if let Some(ref mut s) = self.sheet {
                    s.capture(tag.frame_idx, &buf, tag.shot_num, self.fps, tag.lens_mm)?;
                }
                if let Some(ref mut c) = self.cut_strip {
                    c.capture(tag.frame_idx, &buf)?;
                }
            }
            if let Some((target_pass, ref mut auditor)) = self.audit
                && tag.pass_idx == target_pass
            {
                auditor.capture(tag.frame_idx, tag.shot_num, &buf);
            }
        }
        if let Some(Some(w)) = self.writers.get_mut(tag.pass_idx) {
            w.send_frame(buf)?;
        } else {
            self.local_buf = Some(buf);
        }
        Ok(())
    }
}
