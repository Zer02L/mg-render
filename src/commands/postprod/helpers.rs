use anyhow::{Context, Result};
use fast_image_resize::Resizer;
use serde::Serialize;
use std::path::Path;

use crate::gpu::{AdapterReport, FrameConsumer, FrameTag, PostUniforms, nv12_to_rgba};
use crate::inspect::{
    ContactSheetCollector, TemporalAuditReport, TemporalAuditor, read_png_rgba, resize_rgba,
};
use crate::postprod::{PostParams, srgb_u8_to_luma_u8};
use crate::video::{VideoPixelFormat, VideoProbeMeta, VideoWriter};

use super::super::write_file_atomic;

#[derive(Serialize)]
pub(super) struct PostprodReport {
    pub(super) schema_version: u32,
    pub(super) ok: bool,
    pub(super) input: String,
    pub(super) input_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) preset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) mask: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) mask_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) lut: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) lut_mix: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) wipe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) show_mask: Option<bool>,
    pub(super) shaders: Vec<String>,
    pub(super) shader_sha256s: Vec<String>,
    pub(super) pass_count: usize,
    pub(super) uses_history: bool,
    pub(super) warmup_frames: usize,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) fps: f64,
    pub(super) start_frame: usize,
    pub(super) frame_count: usize,
    pub(super) zero_copy_readback: bool,
    pub(super) audio_copied: bool,
    pub(super) encoder: Option<String>,
    pub(super) adapter: AdapterReport,
    pub(super) video_path: Option<String>,
    pub(super) video_sha256: Option<String>,
    pub(super) still_path: Option<String>,
    pub(super) contact_sheet_path: Option<String>,
    pub(super) manifest_path: Option<String>,
    pub(super) video: Option<VideoProbeMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) audit: Option<TemporalAuditReport>,
    pub(super) elapsed_seconds: f64,
}

pub(super) struct SingleFrameSink {
    pub(super) out: Option<Vec<u8>>,
    pub(super) frame_bytes: usize,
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

pub(super) struct PostVideoSink {
    pub(super) writer: Option<VideoWriter>,
    pub(super) sheet: Option<ContactSheetCollector>,
    pub(super) audit: Option<TemporalAuditor>,
    pub(super) local_buf: Option<Vec<u8>>,
    pub(super) scratch_rgba: Vec<u8>,
    pub(super) pixel_format: VideoPixelFormat,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) frame_bytes: usize,
    pub(super) fps_u32: u32,
    #[cfg(feature = "overlay-2d")]
    pub(super) fps_f64: f64,
    #[cfg(feature = "overlay-2d")]
    pub(super) frame_count: usize,
    #[cfg(feature = "overlay-2d")]
    pub(super) overlay: Option<crate::lua_rt::OverlayScriptRuntime>,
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

    fn on_frame(
        &mut self,
        tag: FrameTag,
        #[cfg_attr(not(feature = "overlay-2d"), allow(unused_mut))] mut buf: Vec<u8>,
    ) -> Result<()> {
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
            #[cfg(feature = "overlay-2d")]
            if let Some(ref ov_rt) = self.overlay
                && let Some(pm) = ov_rt.render_frame(
                    tag.frame_idx,
                    self.frame_count,
                    self.fps_f64,
                    self.width,
                    self.height,
                )?
            {
                crate::overlay::composite_pixmap_over_rgba(&mut buf, self.width, self.height, &pm);
            }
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

pub(super) fn resolve_post_dims(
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

pub(super) fn build_post_uniforms(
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

pub(super) fn write_manifest(path: &Path, report: &PostprodReport) -> Result<()> {
    let json = serde_json::to_string_pretty(report)?;
    write_file_atomic(path, |tmp| {
        std::fs::write(tmp, json.as_bytes())
            .with_context(|| format!("failed to write postprod manifest {}", path.display()))
    })
}

pub(super) fn emit_report(report: &PostprodReport, json: bool) {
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

pub(super) fn is_png_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

pub(super) fn load_png_mask_gray(
    path: &Path,
    target_w: u32,
    target_h: u32,
    invert: bool,
) -> Result<Vec<u8>> {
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

pub(super) fn pack_mask_alpha(rgba: &mut [u8], mask_gray: &[u8]) {
    for (px, &m) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(mask_gray.iter()) {
        px[3] = m;
    }
}
