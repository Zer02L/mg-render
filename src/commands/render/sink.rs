use anyhow::Result;
use std::path::{Path, PathBuf};

use crate::gpu::{FrameConsumer, FrameTag};
use crate::inspect::{ContactSheetCollector, CutStripCollector};
use crate::scene::RenderPass;
use crate::sha256::sha256_file;
use crate::video::VideoWriter;

use super::PassOutputReport;

pub(crate) struct FrameSink {
    writers: Vec<Option<VideoWriter>>,
    sheet: Option<ContactSheetCollector>,
    cut_strip: Option<CutStripCollector>,
    local_buf: Option<Vec<u8>>,
    pub(super) frame_bytes: usize,
    fps: u32,
}

impl FrameSink {
    pub(crate) fn new(
        writers: Vec<Option<VideoWriter>>,
        sheet: Option<ContactSheetCollector>,
        cut_strip: Option<CutStripCollector>,
        frame_bytes: usize,
        fps: u32,
    ) -> Self {
        Self {
            writers,
            sheet,
            cut_strip,
            local_buf: Some(Vec::with_capacity(frame_bytes)),
            frame_bytes,
            fps,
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
        self,
        passes: &[RenderPass],
        pass_video_paths: &[PathBuf],
        sheet_out_path: &Path,
        cuts_out_path: &Path,
    ) -> Result<(Vec<PassOutputReport>, Option<PathBuf>, Option<PathBuf>)> {
        let mut pass_outputs = Vec::with_capacity(passes.len());
        for (idx, w_opt) in self.writers.into_iter().enumerate() {
            let (v_path, v_sha, v_meta) = if let Some(w) = w_opt {
                let meta = w.finish()?;
                let hash = sha256_file(&pass_video_paths[idx])?;
                (
                    Some(pass_video_paths[idx].display().to_string()),
                    Some(hash),
                    Some(meta),
                )
            } else {
                (None, None, None)
            };
            pass_outputs.push(PassOutputReport {
                pass: passes[idx].as_str().to_string(),
                video_path: v_path,
                video_sha256: v_sha,
                still_path: None,
                video: v_meta,
            });
        }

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

        Ok((pass_outputs, sheet_path, cuts_path))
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
        if tag.pass_idx == 0 {
            if let Some(ref mut s) = self.sheet {
                s.capture(tag.frame_idx, &buf, tag.shot_num, self.fps, tag.lens_mm)?;
            }
            if let Some(ref mut c) = self.cut_strip {
                c.capture(tag.frame_idx, &buf)?;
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
