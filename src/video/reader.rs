use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;

use super::writer::spawn_stderr_reader;

#[derive(Clone, Debug)]
pub struct MaskVideoConfig {
    pub path: PathBuf,
    pub invert: bool,
}

#[derive(Clone, Debug)]
pub struct VideoReaderConfig {
    pub width: u32,
    pub height: u32,
    pub scale_needed: bool,
    pub crop: Option<[u32; 4]>, // [x, y, w, h] applied before scale
    pub start_frame: usize,
    pub frame_count: Option<usize>,
    pub r_frame_rate: String,
    pub mask_video: Option<MaskVideoConfig>,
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
    crop: Option<[u32; 4]>,
    width: u32,
    height: u32,
    scale_needed: bool,
) -> String {
    let mut filters = Vec::with_capacity(4);
    if let Some(f) = only_frame {
        filters.push(format!("select=eq(n\\,{f})"));
    } else if start_frame > 0 {
        filters.push(format!("select=gte(n\\,{start_frame})"));
    }
    if let Some([cx, cy, cw, ch]) = crop {
        filters.push(format!("crop={cw}:{ch}:{cx}:{cy}"));
    }
    if scale_needed {
        filters.push(format!("scale={width}:{height}:flags=lanczos"));
    }
    filters.push("format=rgba".to_string());
    filters.join(",")
}

fn build_mask_filter_complex(
    start_frame: usize,
    width: u32,
    height: u32,
    scale_needed: bool,
    r_frame_rate: &str,
    invert: bool,
) -> String {
    let rate = if r_frame_rate.is_empty() {
        "24/1"
    } else {
        r_frame_rate
    };
    let mut v_parts = Vec::with_capacity(4);
    if start_frame > 0 {
        v_parts.push(format!("select=gte(n\\,{start_frame})"));
    }
    v_parts.push(format!("setpts=N/({rate})/TB"));
    if scale_needed {
        v_parts.push(format!("scale={width}:{height}:flags=lanczos"));
    }
    v_parts.push("format=rgba".to_string());

    let mut m_parts = Vec::with_capacity(6);
    m_parts.push(format!("fps={rate}"));
    if start_frame > 0 {
        m_parts.push(format!("select=gte(n\\,{start_frame})"));
    }
    m_parts.push(format!("setpts=N/({rate})/TB"));
    m_parts.push(format!(
        "scale={width}:{height}:flags=lanczos:out_range=full"
    ));
    m_parts.push("format=gray".to_string());
    if invert {
        m_parts.push("negate".to_string());
    }

    format!(
        "[0:v]{}[v0];[1:v]{}[m0];[v0][m0]alphamerge=shortest=1,format=rgba[out]",
        v_parts.join(","),
        m_parts.join(",")
    )
}

impl VideoReader {
    pub fn spawn(ffmpeg: &Path, input: &Path, cfg: &VideoReaderConfig) -> Result<Self> {
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-v", "error", "-nostdin", "-i"]);
        cmd.arg(input);
        if let Some(ref mask) = cfg.mask_video {
            cmd.arg("-i").arg(&mask.path);
            let fc = build_mask_filter_complex(
                cfg.start_frame,
                cfg.width,
                cfg.height,
                cfg.scale_needed,
                &cfg.r_frame_rate,
                mask.invert,
            );
            cmd.args(["-filter_complex", &fc, "-map", "[out]"]);
        } else {
            let vf = build_decode_filter(
                cfg.start_frame,
                None,
                cfg.crop,
                cfg.width,
                cfg.height,
                cfg.scale_needed,
            );
            cmd.args(["-vf", &vf]);
        }
        cmd.args(["-fps_mode", "passthrough"]);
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
/// Uses hybrid `-ss <target - 2s> -copyts` seek for frames `>= 60` with automatic fallback to linear `select`.
#[allow(
    clippy::too_many_arguments,
    reason = "video reader constructor specifies explicit pipe/seek/format options"
)]
pub fn decode_single_frame(
    ffmpeg: &Path,
    input: &Path,
    frame_idx: usize,
    out_w: u32,
    out_h: u32,
    scale_needed: bool,
    fps: f64,
    start_time: f64,
) -> Result<Vec<u8>> {
    let expected = (out_w as usize) * (out_h as usize) * 4;
    if frame_idx >= 60 && fps.is_finite() && fps > 0.0 {
        let base_ts = if start_time.is_finite() {
            start_time
        } else {
            0.0
        };
        let target_ts = base_ts + (frame_idx as f64) / fps;
        let seek_sec = (target_ts - 2.0).max(0.0);
        if seek_sec > 0.0 {
            let t_lo = target_ts - 0.5 / fps;
            let mut vf = vec![format!("select=gte(t\\,{t_lo:.6})")];
            if scale_needed {
                vf.push(format!("scale={out_w}:{out_h}:flags=lanczos"));
            }
            vf.push("format=rgba".to_string());
            let mut cmd = Command::new(ffmpeg);
            cmd.args([
                "-v",
                "error",
                "-nostdin",
                "-ss",
                &format!("{seek_sec:.6}"),
                "-copyts",
                "-i",
            ]);
            cmd.arg(input);
            cmd.args([
                "-vf",
                &vf.join(","),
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
            if let Ok(out) = cmd.output()
                && out.status.success()
                && out.stdout.len() == expected
            {
                return Ok(out.stdout);
            }
        }
    }

    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-i"]);
    cmd.arg(input);
    let vf = build_decode_filter(0, Some(frame_idx), None, out_w, out_h, scale_needed);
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
    if out.stdout.len() != expected {
        bail!(
            "frame {frame_idx} out of range or truncated in {} (got {} bytes, expected {expected})",
            input.display(),
            out.stdout.len()
        );
    }
    Ok(out.stdout)
}
