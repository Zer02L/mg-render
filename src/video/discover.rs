use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VideoCodec {
    #[default]
    H264,
    Hevc,
    Vp9Alpha,
    Prores4444,
    Gif,
    PngSeq,
}

impl VideoCodec {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Vp9Alpha => "vp9-alpha",
            Self::Prores4444 => "prores4444",
            Self::Gif => "gif",
            Self::PngSeq => "png-seq",
        }
    }

    pub const fn ffprobe_codec_name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Vp9Alpha => "vp9",
            Self::Prores4444 => "prores",
            Self::Gif => "gif",
            Self::PngSeq => "png",
        }
    }

    pub const fn default_extension(self) -> &'static str {
        match self {
            Self::H264 | Self::Hevc => "mp4",
            Self::Vp9Alpha => "webm",
            Self::Prores4444 => "mov",
            Self::Gif => "gif",
            Self::PngSeq => "png-seq",
        }
    }

    pub const fn is_alpha(self) -> bool {
        matches!(
            self,
            Self::Vp9Alpha | Self::Prores4444 | Self::Gif | Self::PngSeq
        )
    }

    pub const fn requires_rgba(self) -> bool {
        self.is_alpha()
    }

    pub const fn is_png_seq(self) -> bool {
        matches!(self, Self::PngSeq)
    }

    pub const fn supports_audio(self) -> bool {
        matches!(
            self,
            Self::H264 | Self::Hevc | Self::Vp9Alpha | Self::Prores4444
        )
    }

    pub const fn is_mp4_bt709(self) -> bool {
        matches!(self, Self::H264 | Self::Hevc)
    }
}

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

impl HwAccel {
    const fn specific_encoder(self) -> Option<SelectedEncoder> {
        match self {
            Self::Off | Self::Auto => None,
            Self::Nvenc => Some(SelectedEncoder::Nvenc),
            Self::Vaapi => Some(SelectedEncoder::Vaapi),
            Self::Videotoolbox => Some(SelectedEncoder::Videotoolbox),
            Self::Qsv => Some(SelectedEncoder::Qsv),
            Self::Amf => Some(SelectedEncoder::Amf),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SelectedEncoder {
    Libx264,
    Nvenc,
    Vaapi,
    Videotoolbox,
    Qsv,
    Amf,
}

impl SelectedEncoder {
    pub(crate) const fn ffmpeg_encoder_name(self, codec: VideoCodec) -> &'static str {
        match codec {
            VideoCodec::Vp9Alpha => return "libvpx-vp9",
            VideoCodec::Prores4444 => return "prores_ks",
            VideoCodec::Gif => return "gif",
            VideoCodec::PngSeq => return "png-seq",
            VideoCodec::H264 | VideoCodec::Hevc => {}
        }
        match (self, codec) {
            (Self::Libx264, VideoCodec::H264) => "libx264",
            (Self::Nvenc, VideoCodec::H264) => "h264_nvenc",
            (Self::Vaapi, VideoCodec::H264) => "h264_vaapi",
            (Self::Videotoolbox, VideoCodec::H264) => "h264_videotoolbox",
            (Self::Qsv, VideoCodec::H264) => "h264_qsv",
            (Self::Amf, VideoCodec::H264) => "h264_amf",
            (Self::Libx264, VideoCodec::Hevc) => "libx265",
            (Self::Nvenc, VideoCodec::Hevc) => "hevc_nvenc",
            (Self::Vaapi, VideoCodec::Hevc) => "hevc_vaapi",
            (Self::Videotoolbox, VideoCodec::Hevc) => "hevc_videotoolbox",
            (Self::Qsv, VideoCodec::Hevc) => "hevc_qsv",
            (Self::Amf, VideoCodec::Hevc) => "hevc_amf",
            _ => "libx264",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FfmpegStatus {
    pub ffmpeg_path: Option<String>,
    pub ffprobe_path: Option<String>,
    pub version: Option<String>,
    pub has_libx264: bool,
    pub has_libx265: bool,
    pub codecs: Vec<String>,
    pub hw_encoders: Vec<String>,
    pub ok: bool,
    pub hint: Option<String>,
}

const KNOWN_HW_ENCODERS: [&str; 10] = [
    "h264_nvenc",
    "h264_vaapi",
    "h264_videotoolbox",
    "h264_qsv",
    "h264_amf",
    "hevc_nvenc",
    "hevc_vaapi",
    "hevc_videotoolbox",
    "hevc_qsv",
    "hevc_amf",
];

pub(crate) fn parse_hw_encoders(encoders_stdout: &str) -> Vec<String> {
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

pub(crate) fn has_encoder_token(encoders_stdout: &str, target: &str) -> bool {
    encoders_stdout.lines().any(|line| {
        let mut tokens = line.split_whitespace();
        let _flags = tokens.next();
        tokens.next() == Some(target)
    })
}

#[derive(Clone, Debug)]
pub struct ResolvedEncoder {
    pub(crate) ffmpeg: PathBuf,
    pub(crate) ffprobe: PathBuf,
    pub(crate) selected: SelectedEncoder,
}

pub fn find_ffmpeg_ffprobe() -> Result<(PathBuf, PathBuf)> {
    let ffmpeg = find_exe("ffmpeg", "MG_RENDER_FFMPEG").ok_or_else(|| {
        anyhow!("ffmpeg not found (set MG_RENDER_FFMPEG or use --no-video / --still)")
    })?;
    let ffprobe = find_exe("ffprobe", "MG_RENDER_FFPROBE").ok_or_else(|| {
        anyhow!("ffprobe not found (set MG_RENDER_FFPROBE or use --no-video / --still)")
    })?;
    Ok((ffmpeg, ffprobe))
}

pub fn resolve_video_encoder(hw: HwAccel, draft: bool) -> Result<ResolvedEncoder> {
    resolve_video_encoder_for_codec(hw, VideoCodec::H264, draft)
}

pub fn resolve_video_encoder_for_codec(
    hw: HwAccel,
    codec: VideoCodec,
    draft: bool,
) -> Result<ResolvedEncoder> {
    let (ffmpeg, ffprobe) = find_ffmpeg_ffprobe()?;
    let selected = resolve_encoder_for_codec(&ffmpeg, hw, codec, draft);
    Ok(ResolvedEncoder {
        ffmpeg,
        ffprobe,
        selected,
    })
}

pub(crate) fn libx264_threads_for_concurrent(concurrent_writers: usize) -> Option<usize> {
    if concurrent_writers <= 1 {
        return None;
    }
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    Some((cores / concurrent_writers).clamp(2, 4))
}

#[allow(
    clippy::too_many_arguments,
    reason = "ffmpeg discovery helper accepts explicit probe options"
)]
pub(crate) fn configure_encoder_args_full(
    cmd: &mut Command,
    enc: SelectedEncoder,
    codec: VideoCodec,
    crf: Option<u8>,
    draft: bool,
    libx264_threads: Option<usize>,
    include_an: bool,
    input_nv12: bool,
) {
    let q_val = crf.unwrap_or(match (codec, draft) {
        (VideoCodec::H264, true) => 22,
        (VideoCodec::H264, false) => 18,
        (VideoCodec::Hevc, true) => 26,
        (VideoCodec::Hevc, false) => 24,
        (VideoCodec::Vp9Alpha, true) => 34,
        (VideoCodec::Vp9Alpha, false) => 28,
        (VideoCodec::Prores4444, _) | (VideoCodec::Gif, _) | (VideoCodec::PngSeq, _) => 0,
    });
    let q_str = q_val.to_string();
    let enc_name = enc.ffmpeg_encoder_name(codec);

    match codec {
        VideoCodec::Vp9Alpha => {
            if include_an {
                cmd.arg("-an");
            }
            cmd.args([
                "-c:v",
                "libvpx-vp9",
                "-pix_fmt",
                "yuva420p",
                "-auto-alt-ref",
                "0",
                "-b:v",
                "0",
                "-crf",
                &q_str,
                "-row-mt",
                "1",
                "-deadline",
                if draft { "realtime" } else { "good" },
                "-cpu-used",
                if draft { "6" } else { "3" },
            ]);
            return;
        }
        VideoCodec::Prores4444 => {
            if include_an {
                cmd.arg("-an");
            }
            cmd.args([
                "-c:v",
                "prores_ks",
                "-profile:v",
                "4",
                "-vendor",
                "apl0",
                "-pix_fmt",
                "yuva444p10le",
            ]);
            return;
        }
        VideoCodec::Gif => {
            cmd.args([
                "-vf",
                "split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3",
                "-loop",
                "0",
                "-an",
            ]);
            return;
        }
        VideoCodec::PngSeq => return,
        VideoCodec::H264 | VideoCodec::Hevc => {}
    }

    match enc {
        SelectedEncoder::Libx264 => {
            if input_nv12 {
                cmd.args(["-vf", "format=yuv420p"]);
            } else {
                cmd.args([
                    "-vf",
                    "scale=out_color_matrix=bt709:flags=lanczos,format=yuv420p",
                ]);
            }
            if include_an {
                cmd.arg("-an");
            }
            cmd.args(["-c:v", enc_name]);
            if codec == VideoCodec::Hevc {
                cmd.args([
                    "-tag:v",
                    "hvc1",
                    "-preset",
                    if draft { "ultrafast" } else { "medium" },
                    "-crf",
                    &q_str,
                    "-x265-params",
                    "log-level=error",
                ]);
            } else {
                cmd.args([
                    "-preset",
                    if draft { "ultrafast" } else { "fast" },
                    "-crf",
                    &q_str,
                ]);
            }
            if let Some(t) = libx264_threads {
                cmd.args(["-threads", &t.to_string()]);
            }
        }
        SelectedEncoder::Nvenc => {
            if !input_nv12 {
                cmd.args([
                    "-vf",
                    "scale=out_color_matrix=bt709:flags=lanczos,format=yuv420p",
                ]);
            }
            if include_an {
                cmd.arg("-an");
            }
            cmd.args(["-c:v", enc_name]);
            if codec == VideoCodec::Hevc {
                cmd.args(["-tag:v", "hvc1"]);
            }
            cmd.args(["-preset", if draft { "p1" } else { "p4" }]);
            if codec == VideoCodec::Hevc && !draft {
                cmd.args([
                    "-tune",
                    "hq",
                    "-rc",
                    "vbr",
                    "-cq",
                    &q_str,
                    "-b:v",
                    "0",
                    "-spatial-aq",
                    "1",
                    "-temporal-aq",
                    "1",
                ]);
            } else {
                if !draft {
                    cmd.args(["-tune", "hq"]);
                }
                cmd.args(["-rc", "constqp", "-qp", &q_str]);
            }
        }
        SelectedEncoder::Vaapi => {
            if input_nv12 {
                cmd.args(["-vf", "hwupload"]);
            } else {
                cmd.args([
                    "-vf",
                    "scale=out_color_matrix=bt709:flags=lanczos,format=nv12,hwupload",
                ]);
            }
            if include_an {
                cmd.arg("-an");
            }
            cmd.args(["-c:v", enc_name]);
            if codec == VideoCodec::Hevc {
                cmd.args(["-tag:v", "hvc1"]);
            }
            cmd.args(["-qp", &q_str]);
        }
        SelectedEncoder::Videotoolbox => {
            if input_nv12 {
                cmd.args(["-vf", "format=yuv420p"]);
            } else {
                cmd.args([
                    "-vf",
                    "scale=out_color_matrix=bt709:flags=lanczos,format=yuv420p",
                ]);
            }
            if include_an {
                cmd.arg("-an");
            }
            cmd.args(["-c:v", enc_name]);
            if codec == VideoCodec::Hevc {
                cmd.args(["-tag:v", "hvc1"]);
            }
            cmd.args(["-q:v", if draft { "55" } else { "75" }]);
        }
        SelectedEncoder::Qsv => {
            if !input_nv12 {
                cmd.args([
                    "-vf",
                    "scale=out_color_matrix=bt709:flags=lanczos,format=nv12",
                ]);
            }
            if include_an {
                cmd.arg("-an");
            }
            cmd.args(["-c:v", enc_name]);
            if codec == VideoCodec::Hevc {
                cmd.args(["-tag:v", "hvc1"]);
            }
            cmd.args([
                "-preset",
                if draft { "veryfast" } else { "medium" },
                "-global_quality",
                &q_str,
            ]);
        }
        SelectedEncoder::Amf => {
            if !input_nv12 {
                cmd.args([
                    "-vf",
                    "scale=out_color_matrix=bt709:flags=lanczos,format=nv12",
                ]);
            }
            if include_an {
                cmd.arg("-an");
            }
            cmd.args(["-c:v", enc_name]);
            if codec == VideoCodec::Hevc {
                cmd.args(["-tag:v", "hvc1"]);
            }
            cmd.args([
                "-quality",
                if draft { "speed" } else { "quality" },
                "-rc",
                "cqp",
                "-qp_i",
                &q_str,
                "-qp_p",
                &q_str,
            ]);
        }
    }
}

pub(crate) fn configure_encoder_args(
    cmd: &mut Command,
    enc: SelectedEncoder,
    codec: VideoCodec,
    draft: bool,
    libx264_threads: Option<usize>,
) {
    configure_encoder_args_full(cmd, enc, codec, None, draft, libx264_threads, true, false);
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

pub(crate) fn configure_hw_device_args(cmd: &mut Command, enc: SelectedEncoder) {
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

fn probe_hw_encoder(
    ffmpeg: &Path,
    enc: SelectedEncoder,
    codec: VideoCodec,
    draft: bool,
) -> Result<()> {
    let enc_name = enc.ffmpeg_encoder_name(codec);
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
    configure_encoder_args(&mut cmd, enc, codec, draft, None);
    cmd.args(["-f", "null", "-"]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let out = cmd
        .output()
        .with_context(|| format!("failed to probe {enc_name}"))?;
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

fn resolve_encoder_for_codec(
    ffmpeg: &Path,
    hw: HwAccel,
    codec: VideoCodec,
    draft: bool,
) -> SelectedEncoder {
    if !codec.is_mp4_bt709() || hw == HwAccel::Off {
        return SelectedEncoder::Libx264;
    }

    let encoders_stdout = query_encoders(ffmpeg).unwrap_or_default();
    let sw_fallback_name = SelectedEncoder::Libx264.ffmpeg_encoder_name(codec);

    if let Some(target) = hw.specific_encoder() {
        let target_name = target.ffmpeg_encoder_name(codec);
        if !has_encoder_token(&encoders_stdout, target_name) {
            eprintln!(
                "warning: hardware encoder {target_name} unavailable (not listed in `ffmpeg -encoders`); falling back to {sw_fallback_name}"
            );
            return SelectedEncoder::Libx264;
        }
        if let Err(e) = probe_hw_encoder(ffmpeg, target, codec, draft) {
            eprintln!(
                "warning: hardware encoder {target_name} unavailable ({e}); falling back to {sw_fallback_name}"
            );
            return SelectedEncoder::Libx264;
        }
        return target;
    }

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
        let enc_name = enc.ffmpeg_encoder_name(codec);
        if !has_encoder_token(&encoders_stdout, enc_name) {
            continue;
        }
        if enc == SelectedEncoder::Vaapi && find_vaapi_device().is_none() {
            continue;
        }
        match probe_hw_encoder(ffmpeg, enc, codec, draft) {
            Ok(()) => return enc,
            Err(e) => tried.push(format!("{enc_name}: {e}")),
        }
    }
    if !tried.is_empty() {
        eprintln!(
            "warning: hardware encoding unavailable ({}); falling back to {sw_fallback_name}",
            tried.join("; ")
        );
    }
    SelectedEncoder::Libx264
}

pub fn probe_ffmpeg() -> FfmpegStatus {
    let ffmpeg = find_exe("ffmpeg", "MG_RENDER_FFMPEG");
    let ffprobe = find_exe("ffprobe", "MG_RENDER_FFPROBE");

    let mut version = None;
    let mut has_libx264 = false;
    let mut has_libx265 = false;
    let mut hw_encoders = Vec::new();
    if let Some(ref exe) = ffmpeg {
        if let Ok(out) = Command::new(exe).arg("-version").output() {
            let txt = String::from_utf8_lossy(&out.stdout);
            version = txt.lines().next().map(|s| s.to_string());
        }
        if let Some(txt) = query_encoders(exe) {
            has_libx264 = has_encoder_token(&txt, "libx264");
            has_libx265 = has_encoder_token(&txt, "libx265");
            hw_encoders = parse_hw_encoders(&txt);
        }
    }

    let mut codecs = Vec::new();
    if has_libx264 || hw_encoders.iter().any(|e| e.starts_with("h264_")) {
        codecs.push("h264".to_string());
    }
    if has_libx265 || hw_encoders.iter().any(|e| e.starts_with("hevc_")) {
        codecs.push("hevc".to_string());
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
        has_libx265,
        codecs,
        hw_encoders,
        ok,
        hint,
    }
}
