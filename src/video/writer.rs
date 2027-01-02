use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use super::discover::{
    ResolvedEncoder, VideoCodec, configure_encoder_args_full, configure_hw_device_args,
    libx264_threads_for_concurrent,
};
use super::probe::{VideoProbeMeta, verify_mp4_ext};

pub use crate::common::VideoPixelFormat;

#[derive(Clone, Debug)]
pub struct AudioPassthrough {
    pub source_path: PathBuf,
    pub start_sec: Option<f64>,
    pub duration_sec: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub fps_rate: Option<String>,
    pub frame_count: usize,
    pub draft: bool,
    pub concurrent_writers: usize,
    pub pixel_format: VideoPixelFormat,
    pub lossless_data: bool,
    pub codec: VideoCodec,
    pub crf: Option<u8>,
    pub audio_source: Option<AudioPassthrough>,
}

pub struct VideoWriter {
    tx: Option<Sender<Vec<u8>>>,
    recycle_rx: Receiver<Vec<u8>>,
    worker: Option<JoinHandle<Result<()>>>,
    stderr_worker: Option<JoinHandle<String>>,
    child: Option<Child>,
    tmp_path: PathBuf,
    final_path: PathBuf,
    ffprobe_path: PathBuf,
    width: u32,
    height: u32,
    fps_rate: String,
    fps_f64: f64,
    allow_audio: bool,
    frame_count: usize,
    frame_bytes: usize,
    encoder: &'static str,
    expected_codec: &'static str,
    png_seq_dir: Option<PathBuf>,
    png_seq_written: usize,
    finished: bool,
}

impl Drop for VideoWriter {
    fn drop(&mut self) {
        if !self.finished {
            drop(self.tx.take());
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            if let Some(sw) = self.stderr_worker.take() {
                let _ = sw.join();
            }
            if self.png_seq_dir.is_none() {
                let _ = std::fs::remove_file(&self.tmp_path);
            }
        }
    }
}

pub(crate) fn spawn_stderr_reader(mut stderr: impl Read + Send + 'static) -> JoinHandle<String> {
    std::thread::spawn(move || {
        const CAP: usize = 64 * 1024;
        let mut captured = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stderr.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if captured.len() < CAP {
                        let take = n.min(CAP - captured.len());
                        captured.extend_from_slice(&chunk[..take]);
                    }
                }
            }
        }
        String::from_utf8_lossy(&captured).into_owned()
    })
}

impl VideoWriter {
    pub fn spawn(final_path: &Path, cfg: &VideoConfig, resolved: &ResolvedEncoder) -> Result<Self> {
        let fps_rate = cfg
            .fps_rate
            .clone()
            .unwrap_or_else(|| format!("{}/1", cfg.fps));
        let (rate_num, rate_den) = fps_rate
            .split_once('/')
            .and_then(|(n, d)| Some((n.parse::<u32>().ok()?, d.parse::<u32>().ok()?)))
            .unwrap_or((cfg.fps.max(1), 1));
        let fps_f64 = rate_num as f64 / rate_den.max(1) as f64;
        let frame_bytes = cfg.pixel_format.frame_bytes(cfg.width, cfg.height);

        // Zero-ffmpeg streaming PNG sequence writer (0 video codec CPU, atomic per-frame writes).
        if cfg.codec.is_png_seq() {
            if cfg.pixel_format != VideoPixelFormat::Rgba {
                bail!("--codec png-seq requires RGBA pixel format");
            }
            std::fs::create_dir_all(final_path).with_context(|| {
                format!(
                    "failed to create PNG sequence directory {}",
                    final_path.display()
                )
            })?;
            let (_tx, rx_dummy) = bounded::<Vec<u8>>(1);
            let _ = rx_dummy;
            let (recycle_tx, recycle_rx) = bounded::<Vec<u8>>(2);
            let _ = recycle_tx.send(Vec::with_capacity(frame_bytes));
            return Ok(Self {
                tx: None,
                recycle_rx,
                worker: None,
                stderr_worker: None,
                child: None,
                tmp_path: final_path.to_path_buf(),
                final_path: final_path.to_path_buf(),
                ffprobe_path: resolved.ffprobe.clone(),
                width: cfg.width,
                height: cfg.height,
                fps_rate,
                fps_f64,
                allow_audio: false,
                frame_count: cfg.frame_count,
                frame_bytes,
                encoder: "png-seq",
                expected_codec: "png",
                png_seq_dir: Some(final_path.to_path_buf()),
                png_seq_written: 0,
                finished: false,
            });
        }

        let ffmpeg = &resolved.ffmpeg;
        let ffprobe = resolved.ffprobe.clone();
        let selected = resolved.selected;

        if let Some(parent) = final_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create output directory {}", parent.display())
            })?;
        }

        let tmp_ext = cfg.codec.default_extension();
        let tmp_name = format!(
            ".{}.tmp-{}.{tmp_ext}",
            final_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("output"),
            std::process::id()
        );
        let tmp_path = final_path.with_file_name(tmp_name);
        let allow_audio = cfg.codec.supports_audio() && cfg.audio_source.is_some();

        let input_nv12 = cfg.pixel_format == VideoPixelFormat::Nv12;
        if cfg.codec.requires_rgba() && input_nv12 {
            bail!(
                "codec {} requires RGBA pixel input (disable NV12)",
                cfg.codec.as_str()
            );
        }
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-v", "error", "-nostdin", "-y"]);
        configure_hw_device_args(&mut cmd, selected);
        cmd.args([
            "-f",
            "rawvideo",
            "-framerate",
            &fps_rate,
            "-pixel_format",
            if input_nv12 { "nv12" } else { "rgba" },
            "-video_size",
            &format!("{}x{}", cfg.width, cfg.height),
        ]);
        if input_nv12 {
            cmd.args([
                "-color_range",
                "tv",
                "-colorspace",
                "bt709",
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
            ]);
        }
        cmd.args(["-i", "pipe:0"]);
        if let Some(ref audio) = cfg.audio_source {
            if let Some(ss) = audio.start_sec
                && ss > 0.0
            {
                cmd.args(["-ss", &format!("{ss:.6}")]);
            }
            if let Some(dur) = audio.duration_sec
                && dur > 0.0
            {
                cmd.args(["-t", &format!("{dur:.6}")]);
            }
            cmd.arg("-i").arg(&audio.source_path);
        }
        if cfg.lossless_data {
            cmd.args(["-vf", "format=yuv444p"]);
            if !allow_audio {
                cmd.arg("-an");
            }
            cmd.args([
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "0",
                "-pix_fmt",
                "yuv444p",
            ]);
            if let Some(t) = libx264_threads_for_concurrent(cfg.concurrent_writers) {
                cmd.args(["-threads", &t.to_string()]);
            }
        } else {
            configure_encoder_args_full(
                &mut cmd,
                selected,
                cfg.codec,
                cfg.crf,
                cfg.draft,
                libx264_threads_for_concurrent(cfg.concurrent_writers),
                !allow_audio,
                input_nv12,
            );
        }
        if allow_audio {
            let is_wav = cfg.audio_source.as_ref().is_some_and(|a| {
                a.source_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("wav"))
            });
            if is_wav {
                cmd.args([
                    "-map", "0:v:0", "-map", "1:a?", "-c:a", "aac", "-b:a", "192k",
                ]);
            } else {
                cmd.args(["-map", "0:v:0", "-map", "1:a?", "-c:a", "copy"]);
            }
        }
        if input_nv12 {
            cmd.args(["-color_range", "tv"]);
        }
        if cfg.codec.is_mp4_bt709() {
            cmd.args([
                "-color_primaries",
                "bt709",
                "-colorspace",
                "bt709",
                "-color_trc",
                "bt709",
                "-movflags",
                "+faststart",
            ]);
            if rate_den == 1 && !(cfg.frame_count * 1000).is_multiple_of(cfg.fps.max(1) as usize) {
                cmd.args(["-movie_timescale", &(cfg.fps * 1000).to_string()]);
            }
        } else if cfg.codec == VideoCodec::Prores4444 {
            cmd.args(["-movflags", "+faststart"]);
        }
        cmd.arg(&tmp_path);
        cmd.stdin(Stdio::piped()).stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn ffmpeg ({})", ffmpeg.display()))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to open ffmpeg stdin"))?;
        let stderr_worker = child.stderr.take().map(spawn_stderr_reader);

        let (tx, rx) = bounded::<Vec<u8>>(4);
        let (recycle_tx, recycle_rx) = bounded::<Vec<u8>>(4);
        for _ in 0..4 {
            let _ = recycle_tx.send(Vec::with_capacity(frame_bytes));
        }

        let worker = std::thread::spawn(move || -> Result<()> {
            while let Ok(buf) = rx.recv() {
                stdin
                    .write_all(&buf)
                    .context("failed writing raw video frame to ffmpeg pipe")?;
                let _ = recycle_tx.try_send(buf);
            }
            stdin.flush().context("failed flushing ffmpeg stdin")?;
            Ok(())
        });

        Ok(Self {
            tx: Some(tx),
            recycle_rx,
            worker: Some(worker),
            stderr_worker,
            child: Some(child),
            tmp_path,
            final_path: final_path.to_path_buf(),
            ffprobe_path: ffprobe,
            width: cfg.width,
            height: cfg.height,
            fps_rate,
            fps_f64,
            allow_audio,
            frame_count: cfg.frame_count,
            frame_bytes,
            encoder: if cfg.lossless_data {
                "libx264-lossless-444"
            } else {
                selected.ffmpeg_encoder_name(cfg.codec)
            },
            expected_codec: if cfg.lossless_data {
                "h264"
            } else {
                cfg.codec.ffprobe_codec_name()
            },
            png_seq_dir: None,
            png_seq_written: 0,
            finished: false,
        })
    }

    pub fn encoder(&self) -> &'static str {
        self.encoder
    }

    pub fn take_buffer(&self) -> Vec<u8> {
        self.recycle_rx
            .try_recv()
            .unwrap_or_else(|_| Vec::with_capacity(self.frame_bytes))
    }

    pub fn try_take_buffer(&self) -> Option<Vec<u8>> {
        self.recycle_rx.try_recv().ok()
    }

    pub fn send_frame(&mut self, buf: Vec<u8>) -> Result<()> {
        if let Some(ref dir) = self.png_seq_dir {
            let idx = self.png_seq_written + 1;
            let frame_path = dir.join(format!("frame_{idx:06}.png"));
            crate::inspect::write_png_rgba(&frame_path, self.width, self.height, &buf)?;
            self.png_seq_written = idx;
            return Ok(());
        }
        let send_err = match self.tx.as_ref() {
            Some(tx) => tx.send(buf).err(),
            None => bail!("video writer already closed"),
        };
        if send_err.is_some() {
            drop(self.tx.take());
            let worker_msg = self
                .worker
                .take()
                .and_then(|w| w.join().ok())
                .and_then(Result::err)
                .map(|e| format!("{e:#}"));
            let status_msg = self
                .child
                .take()
                .and_then(|mut c| c.wait().ok())
                .map(|s| s.to_string());
            let stderr_msg = self
                .stderr_worker
                .take()
                .and_then(|sw| sw.join().ok())
                .unwrap_or_default();
            let _ = std::fs::remove_file(&self.tmp_path);
            self.finished = true;
            let detail = if !stderr_msg.trim().is_empty() {
                stderr_msg.trim().to_string()
            } else {
                worker_msg.unwrap_or_else(|| "pipe closed".to_string())
            };
            bail!(
                "ffmpeg ({}) failed mid-render ({}): {}",
                self.encoder,
                status_msg.unwrap_or_else(|| "unknown status".to_string()),
                detail
            );
        }
        Ok(())
    }

    pub fn close_stdin(&mut self) {
        drop(self.tx.take());
    }

    pub fn finish(mut self) -> Result<VideoProbeMeta> {
        self.finished = true;
        if self.png_seq_dir.is_some() {
            return Ok(VideoProbeMeta {
                codec_name: "png".to_string(),
                width: self.width,
                height: self.height,
                r_frame_rate: self.fps_rate.clone(),
                nb_read_frames: self.png_seq_written as u64,
                duration: self.png_seq_written as f64 / self.fps_f64.max(1e-6),
                color_space: "srgb".to_string(),
            });
        }
        self.close_stdin();
        let worker_res = self
            .worker
            .take()
            .expect("worker present")
            .join()
            .map_err(|_| anyhow!("ffmpeg writer thread panicked"))?;

        let status = self
            .child
            .take()
            .expect("child present")
            .wait()
            .context("failed waiting for ffmpeg exit")?;
        let stderr = self
            .stderr_worker
            .take()
            .and_then(|sw| sw.join().ok())
            .unwrap_or_default();
        if !status.success() {
            let _ = std::fs::remove_file(&self.tmp_path);
            bail!(
                "ffmpeg ({}) exited with {}: {}",
                self.encoder,
                status,
                stderr.trim()
            );
        }
        worker_res?;

        let meta = verify_mp4_ext(
            &self.ffprobe_path,
            &self.tmp_path,
            self.width,
            self.height,
            &self.fps_rate,
            self.fps_f64,
            self.frame_count,
            self.allow_audio,
            self.expected_codec,
        )
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&self.tmp_path);
        })?;

        std::fs::rename(&self.tmp_path, &self.final_path).with_context(|| {
            format!(
                "failed to move verified MP4 from {} to {}",
                self.tmp_path.display(),
                self.final_path.display()
            )
        })?;

        Ok(meta)
    }
}
