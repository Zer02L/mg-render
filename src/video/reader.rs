use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use super::writer::spawn_stderr_reader;

#[derive(Clone, Debug)]
pub struct VideoReaderConfig {
    pub width: u32,
    pub height: u32,
    pub scale_needed: bool,
    pub start_frame: usize,
    pub frame_count: Option<usize>,
}

pub struct VideoReader {
    rx: Option<Receiver<Result<Vec<u8>>>>,
    recycle_tx: Sender<Vec<u8>>,
    worker: Option<JoinHandle<()>>,
    stderr_worker: Option<JoinHandle<String>>,
    child: Option<Child>,
    finished: bool,
}

impl Drop for VideoReader {
    fn drop(&mut self) {
        if !self.finished {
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
        }
    }
}

fn read_exact_or_eof(reader: &mut impl Read, buf: &mut [u8]) -> Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                if filled == 0 {
                    return Ok(false);
                }
                bail!(
                    "unexpected EOF mid-frame while decoding raw RGBA ({filled}/{} bytes)",
                    buf.len()
                );
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("failed reading decoded RGBA frame from ffmpeg"),
        }
    }
    Ok(true)
}

fn build_decode_filter(
    start_frame: usize,
    only_frame: Option<usize>,
    width: u32,
    height: u32,
    scale_needed: bool,
) -> String {
    let mut filters = Vec::with_capacity(3);
    if let Some(f) = only_frame {
        filters.push(format!("select=eq(n\\,{f})"));
    } else if start_frame > 0 {
        filters.push(format!("select=gte(n\\,{start_frame})"));
    }
    if scale_needed {
        filters.push(format!("scale={width}:{height}:flags=lanczos"));
    }
    filters.push("format=rgba".to_string());
    filters.join(",")
}

impl VideoReader {
    pub fn spawn(ffmpeg: &Path, input: &Path, cfg: &VideoReaderConfig) -> Result<Self> {
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-v", "error", "-nostdin", "-i"]);
        cmd.arg(input);
        let vf = build_decode_filter(
            cfg.start_frame,
            None,
            cfg.width,
            cfg.height,
            cfg.scale_needed,
        );
        cmd.args(["-vf", &vf, "-fps_mode", "passthrough"]);
        if let Some(count) = cfg.frame_count {
            cmd.args(["-frames:v", &count.to_string()]);
        }
        cmd.args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn ffmpeg decoder ({})", ffmpeg.display()))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("failed to open ffmpeg stdout"))?;
        let stderr_worker = child.stderr.take().map(spawn_stderr_reader);

        let frame_bytes = (cfg.width as usize) * (cfg.height as usize) * 4;
        let (tx, rx) = bounded::<Result<Vec<u8>>>(3);
        let (recycle_tx, recycle_rx) = bounded::<Vec<u8>>(3);
        for _ in 0..3 {
            let _ = recycle_tx.send(vec![0u8; frame_bytes]);
        }

        let worker = std::thread::spawn(move || {
            loop {
                let mut buf = recycle_rx
                    .try_recv()
                    .unwrap_or_else(|_| vec![0u8; frame_bytes]);
                buf.resize(frame_bytes, 0);
                match read_exact_or_eof(&mut stdout, &mut buf) {
                    Ok(true) => {
                        if tx.send(Ok(buf)).is_err() {
                            break;
                        }
                    }
                    Ok(false) => break,
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });

        Ok(Self {
            rx: Some(rx),
            recycle_tx,
            worker: Some(worker),
            stderr_worker,
            child: Some(child),
            finished: false,
        })
    }

    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(ref rx) = self.rx else {
            return Ok(None);
        };
        match rx.recv() {
            Ok(Ok(frame)) => Ok(Some(frame)),
            Ok(Err(e)) => Err(e),
            Err(_) => Ok(None),
        }
    }

    pub fn recycle(&self, buf: Vec<u8>) {
        let _ = self.recycle_tx.try_send(buf);
    }

    pub fn finish(mut self) -> Result<()> {
        self.finished = true;
        drop(self.rx.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let status = self
            .child
            .take()
            .expect("child present")
            .wait()
            .context("failed waiting for ffmpeg decoder exit")?;
        let stderr = self
            .stderr_worker
            .take()
            .and_then(|sw| sw.join().ok())
            .unwrap_or_default();
        if !status.success() {
            bail!("ffmpeg decoder exited with {status}: {}", stderr.trim());
        }
        Ok(())
    }
}

/// Extract a single exact frame from a video file as tightly packed RGBA8.
pub fn decode_single_frame(
    ffmpeg: &Path,
    input: &Path,
    frame_idx: usize,
    out_w: u32,
    out_h: u32,
    scale_needed: bool,
) -> Result<Vec<u8>> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-i"]);
    cmd.arg(input);
    let vf = build_decode_filter(0, Some(frame_idx), out_w, out_h, scale_needed);
    cmd.args([
        "-vf",
        &vf,
        "-fps_mode",
        "passthrough",
        "-frames:v",
        "1",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = cmd
        .output()
        .with_context(|| format!("failed to extract frame {frame_idx} with ffmpeg"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!(
            "ffmpeg failed extracting frame {frame_idx} from {}: {}",
            input.display(),
            stderr.trim()
        );
    }
    let expected = (out_w as usize) * (out_h as usize) * 4;
    if out.stdout.len() != expected {
        bail!(
            "frame {frame_idx} out of range or truncated in {} (got {} bytes, expected {expected})",
            input.display(),
            out.stdout.len()
        );
    }
    Ok(out.stdout)
}
