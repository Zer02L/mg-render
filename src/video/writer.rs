use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use super::discover::{
    ResolvedEncoder, configure_encoder_args, configure_hw_device_args,
    libx264_threads_for_concurrent,
};
use super::probe::{VideoProbeMeta, verify_mp4};

#[derive(Copy, Clone, Debug)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frame_count: usize,
    pub draft: bool,
    pub concurrent_writers: usize,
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
    fps: u32,
    frame_count: usize,
    frame_bytes: usize,
    encoder: &'static str,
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
            let _ = std::fs::remove_file(&self.tmp_path);
        }
    }
}

fn spawn_stderr_reader(mut stderr: impl Read + Send + 'static) -> JoinHandle<String> {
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

        let tmp_name = format!(
            ".{}.tmp-{}.mp4",
            final_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("output"),
            std::process::id()
        );
        let tmp_path = final_path.with_file_name(tmp_name);

        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-v", "error", "-nostdin", "-y"]);
        configure_hw_device_args(&mut cmd, selected);
        cmd.args([
            "-f",
            "rawvideo",
            "-framerate",
            &cfg.fps.to_string(),
            "-pixel_format",
            "rgba",
            "-video_size",
            &format!("{}x{}", cfg.width, cfg.height),
            "-i",
            "pipe:0",
        ]);
        configure_encoder_args(
            &mut cmd,
            selected,
            cfg.draft,
            libx264_threads_for_concurrent(cfg.concurrent_writers),
        );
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
        if !(cfg.frame_count * 1000).is_multiple_of(cfg.fps as usize) {
            cmd.args(["-movie_timescale", &(cfg.fps * 1000).to_string()]);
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

        let frame_bytes = (cfg.width as usize) * (cfg.height as usize) * 4;
        let (tx, rx) = bounded::<Vec<u8>>(4);
        let (recycle_tx, recycle_rx) = bounded::<Vec<u8>>(4);
        for _ in 0..4 {
            let _ = recycle_tx.send(Vec::with_capacity(frame_bytes));
        }

        let worker = std::thread::spawn(move || -> Result<()> {
            while let Ok(buf) = rx.recv() {
                stdin
                    .write_all(&buf)
                    .context("failed writing raw RGBA frame to ffmpeg pipe")?;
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
            fps: cfg.fps,
            frame_count: cfg.frame_count,
            frame_bytes,
            encoder: selected.as_str(),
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

        let meta = verify_mp4(
            &self.ffprobe_path,
            &self.tmp_path,
            self.width,
            self.height,
            self.fps,
            self.frame_count,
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
