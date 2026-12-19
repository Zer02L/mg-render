use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use crossbeam_channel::{Receiver, Sender, bounded};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::thread::JoinHandle;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HwAccel {
    #[default]
    Off,
    Auto,
    Nvenc,
    Vaapi,
    Videotoolbox,
    Qsv,
    Amf,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SelectedEncoder {
    Libx264,
    Nvenc,
    Vaapi,
    Videotoolbox,
    Qsv,
    Amf,
}

impl SelectedEncoder {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Libx264 => "libx264",
            Self::Nvenc => "h264_nvenc",
            Self::Vaapi => "h264_vaapi",
            Self::Videotoolbox => "h264_videotoolbox",
            Self::Qsv => "h264_qsv",
            Self::Amf => "h264_amf",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FfmpegStatus {
    pub ffmpeg_path: Option<String>,
    pub ffprobe_path: Option<String>,
    pub version: Option<String>,
    pub has_libx264: bool,
    pub hw_encoders: Vec<String>,
    pub ok: bool,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct VideoProbeMeta {
    pub codec_name: String,
    pub width: u32,
    pub height: u32,
    pub r_frame_rate: String,
    pub nb_read_frames: u64,
    pub duration: f64,
    pub color_space: String,
}

const KNOWN_HW_ENCODERS: [&str; 5] = [
    "h264_nvenc",
    "h264_vaapi",
    "h264_videotoolbox",
    "h264_qsv",
    "h264_amf",
];

fn parse_hw_encoders(encoders_stdout: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in encoders_stdout.lines() {
        let mut tokens = line.split_whitespace();
        let _flags = tokens.next();
        let Some(name) = tokens.next() else {
            continue;
        };
        if KNOWN_HW_ENCODERS.contains(&name) && !found.iter().any(|s| s == name) {
            found.push(name.to_string());
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn find_nix_ffmpeg_bin() -> Option<PathBuf> {
    static CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let entries = std::fs::read_dir("/nix/store").ok()?;
            let mut full_bins: Vec<(String, PathBuf)> = Vec::new();
            let mut headless_bins: Vec<(String, PathBuf)> = Vec::new();

            for entry in entries.flatten() {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if !name_str.contains("-ffmpeg-") || !name_str.ends_with("-bin") {
                    continue;
                }
                let bin_dir = entry.path().join("bin");
                if bin_dir.join("ffmpeg").is_file() && bin_dir.join("ffprobe").is_file() {
                    // Sort by the suffix after "-ffmpeg-" so version wins over random store hash.
                    let sort_key = name_str
                        .split_once("-ffmpeg-")
                        .map(|(_, rest)| rest.to_string())
                        .unwrap_or_else(|| name_str.to_string());
                    if name_str.contains("headless") {
                        headless_bins.push((sort_key, bin_dir));
                    } else {
                        full_bins.push((sort_key, bin_dir));
                    }
                }
            }

            full_bins.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            headless_bins.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            full_bins
                .pop()
                .or_else(|| headless_bins.pop())
                .map(|(_, p)| p)
        })
        .clone()
}

fn find_exe(name: &str, env_var: &str) -> Option<PathBuf> {
    if let Ok(val) = std::env::var(env_var) {
        let p = PathBuf::from(val);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{name}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    for dir in [
        "/run/current-system/sw/bin",
        "/usr/bin",
        "/usr/local/bin",
        "/opt/homebrew/bin",
    ] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(nix_bin) = find_nix_ffmpeg_bin() {
        let candidate = nix_bin.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn query_encoders(ffmpeg: &Path) -> Option<String> {
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn has_encoder_token(encoders_stdout: &str, target: &str) -> bool {
    encoders_stdout.lines().any(|line| {
        let mut tokens = line.split_whitespace();
        let _flags = tokens.next();
        tokens.next() == Some(target)
    })
}

#[derive(Clone, Debug)]
pub struct ResolvedEncoder {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    selected: SelectedEncoder,
}

pub fn resolve_video_encoder(hw: HwAccel, draft: bool) -> Result<ResolvedEncoder> {
    let ffmpeg = find_exe("ffmpeg", "MG_RENDER_FFMPEG").ok_or_else(|| {
        anyhow!("ffmpeg not found (set MG_RENDER_FFMPEG or use --no-video / --still)")
    })?;
    let ffprobe = find_exe("ffprobe", "MG_RENDER_FFPROBE").ok_or_else(|| {
        anyhow!("ffprobe not found (set MG_RENDER_FFPROBE or use --no-video / --still)")
    })?;
    let selected = resolve_encoder(&ffmpeg, hw, draft);
    Ok(ResolvedEncoder {
        ffmpeg,
        ffprobe,
        selected,
    })
}

fn libx264_threads_for_concurrent(concurrent_writers: usize) -> Option<usize> {
    if concurrent_writers <= 1 {
        return None;
    }
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    Some((cores / concurrent_writers).clamp(2, 4))
}

fn configure_encoder_args(
    cmd: &mut Command,
    enc: SelectedEncoder,
    draft: bool,
    libx264_threads: Option<usize>,
) {
    match enc {
        SelectedEncoder::Libx264 => {
            cmd.args([
                "-vf",
                "scale=out_color_matrix=bt709:flags=lanczos,format=yuv420p",
                "-an",
                "-c:v",
                "libx264",
                "-preset",
                if draft { "ultrafast" } else { "fast" },
                "-crf",
                if draft { "22" } else { "14" },
            ]);
            if let Some(t) = libx264_threads {
                cmd.args(["-threads", &t.to_string()]);
            }
        }
        SelectedEncoder::Nvenc => {
            cmd.args([
                "-vf",
                "scale=out_color_matrix=bt709:flags=lanczos,format=yuv420p",
                "-an",
                "-c:v",
                "h264_nvenc",
                "-preset",
                if draft { "p1" } else { "p4" },
            ]);
            if !draft {
                cmd.args(["-tune", "hq"]);
            }
            cmd.args(["-rc", "constqp", "-qp", if draft { "22" } else { "14" }]);
        }
        SelectedEncoder::Vaapi => {
            cmd.args([
                "-vf",
                "scale=out_color_matrix=bt709:flags=lanczos,format=nv12,hwupload",
                "-an",
                "-c:v",
                "h264_vaapi",
                "-qp",
                if draft { "24" } else { "16" },
            ]);
        }
        SelectedEncoder::Videotoolbox => {
            cmd.args([
                "-vf",
                "scale=out_color_matrix=bt709:flags=lanczos,format=yuv420p",
                "-an",
                "-c:v",
                "h264_videotoolbox",
                "-q:v",
                if draft { "55" } else { "75" },
            ]);
        }
        SelectedEncoder::Qsv => {
            cmd.args([
                "-vf",
                "scale=out_color_matrix=bt709:flags=lanczos,format=nv12",
                "-an",
                "-c:v",
                "h264_qsv",
                "-preset",
                if draft { "veryfast" } else { "medium" },
                "-global_quality",
                if draft { "22" } else { "16" },
            ]);
        }
        SelectedEncoder::Amf => {
            cmd.args([
                "-vf",
                "scale=out_color_matrix=bt709:flags=lanczos,format=nv12",
                "-an",
                "-c:v",
                "h264_amf",
                "-quality",
                if draft { "speed" } else { "quality" },
                "-rc",
                "cqp",
                "-qp_i",
                if draft { "22" } else { "14" },
                "-qp_p",
                if draft { "22" } else { "14" },
            ]);
        }
    }
}

fn find_vaapi_device() -> Option<String> {
    if let Ok(val) = std::env::var("MG_RENDER_VAAPI_DEVICE")
        && !val.trim().is_empty()
        && Path::new(val.trim()).exists()
    {
        return Some(val.trim().to_string());
    }
    for idx in 128..=135 {
        let candidate = format!("/dev/dri/renderD{idx}");
        if Path::new(&candidate).exists() {
            return Some(candidate);
        }
    }
    None
}

fn configure_hw_device_args(cmd: &mut Command, enc: SelectedEncoder) {
    if enc == SelectedEncoder::Vaapi
        && let Some(dev) = find_vaapi_device()
    {
        cmd.args([
            "-init_hw_device",
            &format!("vaapi=va:{dev}"),
            "-filter_hw_device",
            "va",
        ]);
    }
}

fn probe_hw_encoder(ffmpeg: &Path, enc: SelectedEncoder, draft: bool) -> Result<()> {
    if enc == SelectedEncoder::Vaapi && find_vaapi_device().is_none() {
        bail!("no /dev/dri/renderD128..135 node found (set MG_RENDER_VAAPI_DEVICE)");
    }
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-v", "error", "-nostdin"]);
    configure_hw_device_args(&mut cmd, enc);
    cmd.args([
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=256x128:r=24:d=0.05",
        "-frames:v",
        "1",
    ]);
    configure_encoder_args(&mut cmd, enc, draft, None);
    cmd.args(["-f", "null", "-"]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let out = cmd
        .output()
        .with_context(|| format!("failed to probe {}", enc.as_str()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let first_err = stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("encoder init failed");
        bail!("{}", first_err.trim());
    }
    Ok(())
}

fn resolve_encoder(ffmpeg: &Path, hw: HwAccel, draft: bool) -> SelectedEncoder {
    if hw == HwAccel::Off {
        return SelectedEncoder::Libx264;
    }

    let encoders_stdout = query_encoders(ffmpeg).unwrap_or_default();

    match hw {
        HwAccel::Off => SelectedEncoder::Libx264,
        HwAccel::Auto => {
            let candidates: &[SelectedEncoder] = if cfg!(target_os = "macos") {
                &[SelectedEncoder::Videotoolbox]
            } else if cfg!(target_os = "windows") {
                &[
                    SelectedEncoder::Nvenc,
                    SelectedEncoder::Qsv,
                    SelectedEncoder::Amf,
                ]
            } else {
                &[
                    SelectedEncoder::Nvenc,
                    SelectedEncoder::Vaapi,
                    SelectedEncoder::Qsv,
                ]
            };
            let mut tried = Vec::new();
            for &enc in candidates {
                if !has_encoder_token(&encoders_stdout, enc.as_str()) {
                    continue;
                }
                if enc == SelectedEncoder::Vaapi && find_vaapi_device().is_none() {
                    continue;
                }
                match probe_hw_encoder(ffmpeg, enc, draft) {
                    Ok(()) => return enc,
                    Err(e) => tried.push(format!("{}: {e}", enc.as_str())),
                }
            }
            if !tried.is_empty() {
                eprintln!(
                    "warning: hardware encoding unavailable ({}); falling back to libx264",
                    tried.join("; ")
                );
            }
            SelectedEncoder::Libx264
        }
        HwAccel::Nvenc | HwAccel::Vaapi | HwAccel::Videotoolbox | HwAccel::Qsv | HwAccel::Amf => {
            let target = match hw {
                HwAccel::Nvenc => SelectedEncoder::Nvenc,
                HwAccel::Vaapi => SelectedEncoder::Vaapi,
                HwAccel::Videotoolbox => SelectedEncoder::Videotoolbox,
                HwAccel::Qsv => SelectedEncoder::Qsv,
                HwAccel::Amf => SelectedEncoder::Amf,
                _ => unreachable!(),
            };
            if !has_encoder_token(&encoders_stdout, target.as_str()) {
                eprintln!(
                    "warning: hardware encoder {} unavailable (not listed in `ffmpeg -encoders`); falling back to libx264",
                    target.as_str()
                );
                return SelectedEncoder::Libx264;
            }
            if let Err(e) = probe_hw_encoder(ffmpeg, target, draft) {
                eprintln!(
                    "warning: hardware encoder {} unavailable ({e}); falling back to libx264",
                    target.as_str()
                );
                return SelectedEncoder::Libx264;
            }
            target
        }
    }
}

pub fn probe_ffmpeg() -> FfmpegStatus {
    let ffmpeg = find_exe("ffmpeg", "MG_RENDER_FFMPEG");
    let ffprobe = find_exe("ffprobe", "MG_RENDER_FFPROBE");

    let mut version = None;
    let mut has_libx264 = false;
    let mut hw_encoders = Vec::new();
    if let Some(ref exe) = ffmpeg {
        if let Ok(out) = Command::new(exe).arg("-version").output() {
            let txt = String::from_utf8_lossy(&out.stdout);
            version = txt.lines().next().map(|s| s.to_string());
        }
        if let Some(txt) = query_encoders(exe) {
            has_libx264 = has_encoder_token(&txt, "libx264");
            hw_encoders = parse_hw_encoders(&txt);
        }
    }

    let ok = ffmpeg.is_some() && ffprobe.is_some() && has_libx264;
    let hint = if !ok {
        let is_nix = Path::new("/etc/NIXOS").exists() || Path::new("/nix/store").is_dir();
        if is_nix {
            Some(
                "ffmpeg/ffprobe (with libx264) not found. On NixOS, run inside `nix-shell -p ffmpeg-full` \
                 or set MG_RENDER_FFMPEG=/path/to/ffmpeg MG_RENDER_FFPROBE=/path/to/ffprobe. \
                 PNG inspection (--still, --contact-sheet, --cuts) still works without ffmpeg."
                    .to_string(),
            )
        } else {
            Some(
                "Install ffmpeg (with libx264) and ffprobe, or set MG_RENDER_FFMPEG / MG_RENDER_FFPROBE. \
                 PNG inspection (--still, --contact-sheet, --cuts) still works without ffmpeg."
                    .to_string(),
            )
        }
    } else {
        None
    };

    FfmpegStatus {
        ffmpeg_path: ffmpeg.map(|p| p.display().to_string()),
        ffprobe_path: ffprobe.map(|p| p.display().to_string()),
        version,
        has_libx264,
        hw_encoders,
        ok,
        hint,
    }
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
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        final_path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        frame_count: usize,
        draft: bool,
        resolved: &ResolvedEncoder,
        concurrent_writers: usize,
    ) -> Result<Self> {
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
            &fps.to_string(),
            "-pixel_format",
            "rgba",
            "-video_size",
            &format!("{width}x{height}"),
            "-i",
            "pipe:0",
        ]);
        configure_encoder_args(
            &mut cmd,
            selected,
            draft,
            libx264_threads_for_concurrent(concurrent_writers),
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
        if !(frame_count * 1000).is_multiple_of(fps as usize) {
            cmd.args(["-movie_timescale", &(fps * 1000).to_string()]);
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

        let frame_bytes = (width as usize) * (height as usize) * 4;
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
            width,
            height,
            fps,
            frame_count,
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

    pub fn finish(mut self) -> Result<VideoProbeMeta> {
        self.finished = true;
        drop(self.tx.take());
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

#[derive(Deserialize)]
struct FfprobeOut {
    streams: Vec<FfprobeStream>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: String,
    codec_name: String,
    width: u32,
    height: u32,
    r_frame_rate: String,
    #[serde(default)]
    nb_frames: Option<String>,
    #[serde(default)]
    nb_read_frames: Option<String>,
    duration: String,
    #[serde(default)]
    color_space: String,
}

fn run_ffprobe_streams(ffprobe: &Path, path: &Path, count_frames: bool) -> Result<FfprobeOut> {
    let mut cmd = Command::new(ffprobe);
    cmd.args(["-v", "error"]);
    if count_frames {
        cmd.arg("-count_frames");
    }
    let entries = if count_frames {
        "stream=codec_type,codec_name,width,height,r_frame_rate,nb_read_frames,duration,color_space"
    } else {
        "stream=codec_type,codec_name,width,height,r_frame_rate,nb_frames,duration,color_space"
    };
    cmd.args(["-of", "json", "-show_entries", entries])
        .arg(path);
    let out = cmd
        .output()
        .with_context(|| format!("failed to run ffprobe on {}", path.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("ffprobe failed: {}", stderr.trim());
    }
    serde_json::from_slice(&out.stdout).context("failed to parse ffprobe JSON output")
}

fn verify_mp4(
    ffprobe: &Path,
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frame_count: usize,
) -> Result<VideoProbeMeta> {
    // Fast header-based verification first; fall back to full `-count_frames` only if `nb_frames` is absent.
    let mut parsed = run_ffprobe_streams(ffprobe, path, false)?;
    if parsed.streams.len() != 1 || parsed.streams[0].codec_type != "video" {
        bail!(
            "expected exactly 1 silent video stream (0 audio) in MP4, found {} stream(s)",
            parsed.streams.len()
        );
    }
    let header_frames = parsed.streams[0]
        .nb_frames
        .as_deref()
        .and_then(|v| v.parse::<u64>().ok());
    let nb_read_frames = match header_frames {
        Some(n) => n,
        None => {
            parsed = run_ffprobe_streams(ffprobe, path, true)?;
            if parsed.streams.len() != 1 || parsed.streams[0].codec_type != "video" {
                bail!(
                    "expected exactly 1 silent video stream (0 audio) in MP4, found {} stream(s)",
                    parsed.streams.len()
                );
            }
            parsed.streams[0]
                .nb_read_frames
                .as_deref()
                .ok_or_else(|| anyhow!("missing nb_read_frames from ffprobe"))?
                .parse()
                .context("invalid nb_read_frames from ffprobe")?
        }
    };
    let s = &parsed.streams[0];
    let duration: f64 = s
        .duration
        .parse()
        .context("invalid duration from ffprobe")?;
    let expected_rate = format!("{fps}/1");
    let expected_dur = frame_count as f64 / fps as f64;

    if s.codec_name != "h264"
        || s.width != width
        || s.height != height
        || s.r_frame_rate != expected_rate
        || nb_read_frames != frame_count as u64
        || s.color_space != "bt709"
        || (duration - expected_dur).abs() > 0.001
    {
        bail!(
            "ffprobe verification mismatch: got codec={} {}x{} rate={} frames={} dur={:.4} cs={}, \
             expected h264 {}x{} rate={} frames={} dur={:.4} cs=bt709",
            s.codec_name,
            s.width,
            s.height,
            s.r_frame_rate,
            nb_read_frames,
            duration,
            s.color_space,
            width,
            height,
            expected_rate,
            frame_count,
            expected_dur
        );
    }

    Ok(VideoProbeMeta {
        codec_name: s.codec_name.clone(),
        width: s.width,
        height: s.height,
        r_frame_rate: s.r_frame_rate.clone(),
        nb_read_frames,
        duration,
        color_space: s.color_space.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hw_encoders_cleanly() {
        let sample = "\
Encoders:
 V....D libx264              libx264 H.264
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder
 V....D h264_vaapi           H.264/AVC (VAAPI)
 V....D av1_nvenc            NVIDIA NVENC av1 encoder
 V....D h264_videotoolbox    VideoToolbox H.264 Encoder
";
        let hw = parse_hw_encoders(sample);
        assert_eq!(hw, vec!["h264_nvenc", "h264_vaapi", "h264_videotoolbox"]);
        assert!(has_encoder_token(sample, "libx264"));
        assert!(!has_encoder_token(sample, "h264_qsv"));
    }

    #[test]
    fn libx264_threads_capped_for_concurrent_writers() {
        assert_eq!(libx264_threads_for_concurrent(0), None);
        assert_eq!(libx264_threads_for_concurrent(1), None);
        let t = libx264_threads_for_concurrent(5).expect("expected thread cap");
        assert!((2..=4).contains(&t), "unexpected cap: {t}");
    }
}
