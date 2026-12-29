//! Pure-Rust audio mixer and auto-ducking engine (`audio-mix` feature).
//! Supports declarative Luau `audio = { ... }` timelines with `voice`, `music`, and `sfx` roles,
//! automatic voice-driven ducking (`Linear`, `EqualPower`, `SCurve`, `Exponential`), constant-power
//! panning, fades, looping, soft limiting (`-1 dBFS`), built-in WAV I/O, and FFmpeg-pipe decoding
//! for compressed formats (`.mp3`, `.ogg`, `.flac`, `.m4a`, etc.).

pub mod loudness;

use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use crate::assets::AssetRegistry;
pub use loudness::{
    AudioAuditReport, AudioReviewFlag, MasterConfig, SilenceSegment, analyze_audio,
    apply_master_normalization,
};

pub const MIX_SAMPLE_RATE: u32 = 48_000;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum AudioRole {
    Voice,
    Music,
    #[default]
    Sfx,
}

impl AudioRole {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "voice" | "speech" | "narration" => Ok(Self::Voice),
            "music" | "bgm" => Ok(Self::Music),
            "sfx" | "fx" => Ok(Self::Sfx),
            other => {
                bail!("invalid audio role {other:?}; expected \"voice\", \"music\", or \"sfx\"")
            }
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DuckCurve {
    Linear,
    #[default]
    EqualPower,
    SCurve,
    Exponential,
}

impl DuckCurve {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "linear" => Ok(Self::Linear),
            "equal_power" | "equalpower" => Ok(Self::EqualPower),
            "s_curve" | "scurve" | "smoothstep" => Ok(Self::SCurve),
            "exponential" | "exp" => Ok(Self::Exponential),
            other => bail!(
                "invalid duck curve {other:?}; expected \"linear\", \"equal_power\", \"s_curve\", or \"exponential\""
            ),
        }
    }

    #[inline]
    pub fn shape(self, t: f32) -> f32 {
        let u = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => u,
            Self::EqualPower => (u * std::f32::consts::FRAC_PI_2).sin(),
            Self::SCurve => u * u * (3.0 - 2.0 * u),
            Self::Exponential => u * u,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DuckConfig {
    pub depth_db: f32,
    pub attack_ms: f32,
    pub hold_ms: f32,
    pub release_ms: f32,
    pub merge_gap_ms: f32,
    pub curve: DuckCurve,
}

impl Default for DuckConfig {
    fn default() -> Self {
        Self {
            depth_db: -12.0,
            attack_ms: 120.0,
            hold_ms: 250.0,
            release_ms: 450.0,
            merge_gap_ms: 200.0,
            curve: DuckCurve::EqualPower,
        }
    }
}

#[derive(Clone, Debug)]
pub struct AudioClipSpec {
    pub src: String,
    pub at_sec: f64,
    pub trim_start_sec: f64,
    pub duration_sec: Option<f64>,
    pub loop_clip: bool,
    pub gain_db: f32,
    pub pan: f32,
    pub fade_in_sec: f32,
    pub fade_out_sec: f32,
    pub role: AudioRole,
    pub duck: Option<DuckConfig>,
}

#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return 0.0;
    }
    10.0_f32.powf(db / 20.0)
}

#[inline]
pub fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.891_250_9; // -1 dBFS
    let a = sample.abs();
    if a <= KNEE {
        return sample;
    }
    let sign = sample.signum();
    let over = (a - KNEE) / (1.0 - KNEE);
    let limited = KNEE + (1.0 - KNEE) * over.tanh();
    (sign * limited).clamp(-1.0, 1.0)
}

pub fn resolve_sandboxed_audio_path(registry: &AssetRegistry, rel_path: &str) -> Result<PathBuf> {
    let p = Path::new(rel_path);
    if p.is_absolute() || rel_path.contains('\0') {
        bail!("audio: path must be relative inside scene dir or --assets-dir: {rel_path:?}");
    }
    for comp in p.components() {
        if matches!(comp, Component::ParentDir) {
            bail!("audio: parent traversal '..' is disallowed: {rel_path:?}");
        }
    }
    let mut searched = Vec::new();
    for root in registry.allowed_roots() {
        let candidate = root.join(p);
        searched.push(candidate.display().to_string());
        if candidate.is_file() {
            let canon = candidate.canonicalize().with_context(|| {
                format!("audio: failed to canonicalize {}", candidate.display())
            })?;
            let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            if !canon.starts_with(&root_canon) {
                bail!("audio: symlink escapes allowed root: {rel_path:?}");
            }
            return Ok(canon);
        }
    }
    bail!(
        "audio: file not found {rel_path:?} (searched: {})",
        searched.join(", ")
    );
}

/// Decode a WAV file (PCM 16/24/32-bit or IEEE float 32-bit) in pure Rust and resample to `MIX_SAMPLE_RATE`.
pub fn decode_wav_bytes(bytes: &[u8]) -> Result<Vec<[f32; 2]>> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("invalid WAV header");
    }
    let mut pos = 12usize;
    let mut audio_format = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let end = pos.saturating_add(size).min(bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            audio_format = u16::from_le_bytes(bytes[pos..pos + 2].try_into().unwrap());
            channels = u16::from_le_bytes(bytes[pos + 2..pos + 4].try_into().unwrap());
            sample_rate = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap());
            bits_per_sample = u16::from_le_bytes(bytes[pos + 14..pos + 16].try_into().unwrap());
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..end]);
        }
        pos = end + (size & 1);
    }

    let raw = data_slice.ok_or_else(|| anyhow::anyhow!("WAV missing `data` chunk"))?;
    if channels == 0 || sample_rate == 0 {
        bail!("WAV has invalid channels={channels} or sample_rate={sample_rate}");
    }
    let bps = (bits_per_sample / 8) as usize;
    if bps == 0 {
        bail!("WAV has invalid bits_per_sample={bits_per_sample}");
    }
    let frame_stride = bps * channels as usize;
    let n_frames = raw.len() / frame_stride;
    let mut stereo = Vec::with_capacity(n_frames);

    let read_sample = |off: usize| -> Result<f32> {
        match (audio_format, bits_per_sample) {
            (1, 16) => {
                Ok(i16::from_le_bytes(raw[off..off + 2].try_into().unwrap()) as f32 / 32768.0)
            }
            (1, 24) => {
                let b0 = raw[off] as i32;
                let b1 = raw[off + 1] as i32;
                let b2 = raw[off + 2] as i32;
                let v = ((b0 | (b1 << 8) | (b2 << 16)) << 8) >> 8;
                Ok(v as f32 / 8_388_608.0)
            }
            (1, 32) => Ok(
                i32::from_le_bytes(raw[off..off + 4].try_into().unwrap()) as f32 / 2_147_483_648.0,
            ),
            (3, 32) => Ok(f32::from_le_bytes(raw[off..off + 4].try_into().unwrap())),
            (fmt, bits) => bail!("unsupported WAV format={fmt} bits={bits}"),
        }
    };

    for i in 0..n_frames {
        let base = i * frame_stride;
        let l = read_sample(base)?;
        let r = if channels >= 2 {
            read_sample(base + bps)?
        } else {
            l
        };
        stereo.push([l, r]);
    }

    if sample_rate == MIX_SAMPLE_RATE || stereo.is_empty() {
        return Ok(stereo);
    }
    // Linear resample to MIX_SAMPLE_RATE.
    let out_len =
        ((stereo.len() as f64) * (MIX_SAMPLE_RATE as f64) / (sample_rate as f64)).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    let ratio = sample_rate as f64 / MIX_SAMPLE_RATE as f64;
    for i in 0..out_len {
        let p = i as f64 * ratio;
        let i0 = (p.floor() as usize).min(stereo.len() - 1);
        let i1 = (i0 + 1).min(stereo.len() - 1);
        let frac = (p - i0 as f64) as f32;
        out.push([
            stereo[i0][0] + (stereo[i1][0] - stereo[i0][0]) * frac,
            stereo[i0][1] + (stereo[i1][1] - stereo[i0][1]) * frac,
        ]);
    }
    Ok(out)
}

pub fn decode_audio_to_stereo_f32(
    path: &Path,
    ffmpeg_path: Option<&Path>,
) -> Result<Vec<[f32; 2]>> {
    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    if is_wav {
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read WAV {}", path.display()))?;
        if let Ok(samples) = decode_wav_bytes(&bytes) {
            return Ok(samples);
        }
    }
    let ff = ffmpeg_path.ok_or_else(|| {
        anyhow::anyhow!(
            "audio: decoding {} requires ffmpeg (only standard PCM/float WAV decodes natively)",
            path.display()
        )
    })?;
    let out = Command::new(ff)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-acodec", "pcm_f32le", "-ar"])
        .arg(MIX_SAMPLE_RATE.to_string())
        .args(["-ac", "2", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("failed to spawn ffmpeg to decode {}", path.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("ffmpeg failed decoding {}: {}", path.display(), err.trim());
    }
    let mut stereo = Vec::with_capacity(out.stdout.len() / 8);
    for chunk in out.stdout.as_chunks::<8>().0 {
        let l = f32::from_le_bytes(chunk[0..4].try_into().unwrap());
        let r = f32::from_le_bytes(chunk[4..8].try_into().unwrap());
        stereo.push([l, r]);
    }
    Ok(stereo)
}

/// Build a `[0.0, 1.0]` ducking activity curve (0 = silent, 1 = voice active) from a voice bus.
pub fn compute_duck_activity(voice_bus: &[[f32; 2]], cfg: &DuckConfig) -> Vec<f32> {
    let n = voice_bus.len();
    if n == 0 {
        return Vec::new();
    }
    let sr = MIX_SAMPLE_RATE as f32;
    let block = ((sr * 0.010) as usize).max(1); // 10 ms RMS blocks
    let thresh = db_to_linear(-38.0);
    let mut raw_blocks = Vec::with_capacity(n.div_ceil(block));
    for chunk in voice_bus.chunks(block) {
        let sum_sq: f32 = chunk
            .iter()
            .map(|&[l, r]| {
                let m = 0.5 * (l + r);
                m * m
            })
            .sum();
        let rms = (sum_sq / chunk.len() as f32).sqrt();
        raw_blocks.push(rms >= thresh);
    }

    // Merge short silences between spoken words.
    let merge_blocks = (cfg.merge_gap_ms.max(0.0) / 10.0).round() as usize;
    let mut active_blocks = raw_blocks.clone();
    let mut gap_start: Option<usize> = None;
    let mut seen_voice = false;
    for (i, &is_on) in raw_blocks.iter().enumerate() {
        if is_on {
            if seen_voice
                && let Some(gs) = gap_start
                && i - gs <= merge_blocks
            {
                for flag in &mut active_blocks[gs..i] {
                    *flag = true;
                }
            }
            seen_voice = true;
            gap_start = None;
        } else if seen_voice && gap_start.is_none() {
            gap_start = Some(i);
        }
    }

    // Extend active segments by hold_ms.
    let hold_blocks = (cfg.hold_ms.max(0.0) / 10.0).round() as usize;
    let mut held_blocks = active_blocks.clone();
    let mut hold_left = 0usize;
    for (i, &on) in active_blocks.iter().enumerate() {
        if on {
            hold_left = hold_blocks;
        } else if hold_left > 0 {
            held_blocks[i] = true;
            hold_left -= 1;
        }
    }

    // Smooth per-sample attack / release ramp.
    let attack_step = if cfg.attack_ms > 0.5 {
        1.0 / (sr * (cfg.attack_ms / 1000.0))
    } else {
        1.0
    };
    let release_step = if cfg.release_ms > 0.5 {
        1.0 / (sr * (cfg.release_ms / 1000.0))
    } else {
        1.0
    };

    let mut env = vec![0.0f32; n];
    let mut cur = 0.0f32;
    for (i, out) in env.iter_mut().enumerate() {
        let target = if held_blocks[i / block] { 1.0 } else { 0.0 };
        if target > cur {
            cur = (cur + attack_step).min(1.0);
        } else if target < cur {
            cur = (cur - release_step).max(0.0);
        }
        *out = cur;
    }
    env
}

pub fn mix_audio_clips(
    clips: &[AudioClipSpec],
    registry: &AssetRegistry,
    total_samples: usize,
    ffmpeg_path: Option<&Path>,
) -> Result<Vec<[f32; 2]>> {
    let (mix, _) = mix_audio_clips_with_master(clips, registry, total_samples, ffmpeg_path, None)?;
    Ok(mix)
}

pub fn mix_audio_clips_with_master(
    clips: &[AudioClipSpec],
    registry: &AssetRegistry,
    total_samples: usize,
    ffmpeg_path: Option<&Path>,
    master: Option<&MasterConfig>,
) -> Result<(Vec<[f32; 2]>, Option<AudioAuditReport>)> {
    let mut mix = vec![[0.0f32; 2]; total_samples];
    if clips.is_empty() || total_samples == 0 {
        return Ok((mix, None));
    }

    // Pass 1: decode and render each clip into its own stem (so voice bus drives ducking cleanly).
    let mut rendered: Vec<(usize, Vec<[f32; 2]>)> = Vec::with_capacity(clips.len());
    let mut voice_bus = vec![[0.0f32; 2]; total_samples];
    let mut any_voice = false;

    for (idx, clip) in clips.iter().enumerate() {
        let canon = resolve_sandboxed_audio_path(registry, &clip.src)?;
        registry.record_dependency_file(&canon);
        let src = decode_audio_to_stereo_f32(&canon, ffmpeg_path)?;
        if src.is_empty() {
            continue;
        }
        let start_dst = (clip.at_sec.max(0.0) * MIX_SAMPLE_RATE as f64).round() as usize;
        if start_dst >= total_samples {
            continue;
        }
        let trim_src = (clip.trim_start_sec.max(0.0) * MIX_SAMPLE_RATE as f64).round() as usize;
        let max_len = match clip.duration_sec {
            Some(d) if d > 0.0 => (d * MIX_SAMPLE_RATE as f64).round() as usize,
            _ if clip.loop_clip => total_samples - start_dst,
            _ => src.len().saturating_sub(trim_src),
        };
        let play_len = max_len.min(total_samples - start_dst);
        if play_len == 0 {
            continue;
        }

        let gain = db_to_linear(clip.gain_db);
        // Constant-power pan (-1..=1)
        let angle = (clip.pan.clamp(-1.0, 1.0) + 1.0) * 0.5 * std::f32::consts::FRAC_PI_2;
        let gl = angle.cos() * std::f32::consts::SQRT_2 * gain;
        let gr = angle.sin() * std::f32::consts::SQRT_2 * gain;
        let fade_in = (clip.fade_in_sec.max(0.0) * MIX_SAMPLE_RATE as f32).round() as usize;
        let fade_out = (clip.fade_out_sec.max(0.0) * MIX_SAMPLE_RATE as f32).round() as usize;

        let mut stem = vec![[0.0f32; 2]; total_samples];
        for i in 0..play_len {
            let si = if clip.loop_clip {
                (trim_src + i) % src.len()
            } else {
                let pos = trim_src + i;
                if pos >= src.len() {
                    break;
                }
                pos
            };
            let mut env = 1.0f32;
            if fade_in > 0 && i < fade_in {
                env *= i as f32 / fade_in as f32;
            }
            if fade_out > 0 && play_len - i <= fade_out {
                env *= (play_len - 1 - i) as f32 / fade_out as f32;
            }
            let l = src[si][0] * gl * env;
            let r = src[si][1] * gr * env;
            stem[start_dst + i] = [l, r];
            if clip.role == AudioRole::Voice {
                voice_bus[start_dst + i][0] += l;
                voice_bus[start_dst + i][1] += r;
                any_voice = true;
            }
        }
        rendered.push((idx, stem));
    }

    // Pass 2: apply voice ducking per clip and sum with soft limiter.
    for (idx, stem) in rendered {
        let clip = &clips[idx];
        if any_voice
            && let Some(ref duck) = clip.duck
            && clip.role != AudioRole::Voice
        {
            let activity = compute_duck_activity(&voice_bus, duck);
            let min_gain = db_to_linear(duck.depth_db.min(0.0));
            for i in 0..total_samples {
                let shaped = duck.curve.shape(activity[i]);
                let g = 1.0 + (min_gain - 1.0) * shaped;
                mix[i][0] += stem[i][0] * g;
                mix[i][1] += stem[i][1] * g;
            }
        } else {
            for i in 0..total_samples {
                mix[i][0] += stem[i][0];
                mix[i][1] += stem[i][1];
            }
        }
    }

    let applied_gain = master.and_then(|cfg| apply_master_normalization(&mut mix, cfg));

    for sample in &mut mix {
        sample[0] = soft_limit(sample[0]);
        sample[1] = soft_limit(sample[1]);
    }
    let audit = analyze_audio(&mix, MIX_SAMPLE_RATE, applied_gain);
    Ok((mix, Some(audit)))
}

pub fn write_wav_i16_atomic(path: &Path, samples: &[[f32; 2]], sample_rate: u32) -> Result<()> {
    let data_bytes = (samples.len() * 4) as u32;
    crate::commands::write_file_atomic(path, |tmp| {
        let mut f = std::fs::File::create(tmp)
            .with_context(|| format!("failed to create WAV {}", tmp.display()))?;
        f.write_all(b"RIFF")?;
        f.write_all(&(36 + data_bytes).to_le_bytes())?;
        f.write_all(b"WAVE")?;
        f.write_all(b"fmt ")?;
        f.write_all(&16u32.to_le_bytes())?; // PCM fmt chunk size
        f.write_all(&1u16.to_le_bytes())?; // PCM format
        f.write_all(&2u16.to_le_bytes())?; // stereo
        f.write_all(&sample_rate.to_le_bytes())?;
        f.write_all(&(sample_rate * 4).to_le_bytes())?; // byte rate
        f.write_all(&4u16.to_le_bytes())?; // block align
        f.write_all(&16u16.to_le_bytes())?; // bits per sample
        f.write_all(b"data")?;
        f.write_all(&data_bytes.to_le_bytes())?;
        let mut buf = Vec::with_capacity(samples.len().min(4096) * 4);
        for chunk in samples.chunks(4096) {
            buf.clear();
            for &[l, r] in chunk {
                let li = (l.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                let ri = (r.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                buf.extend_from_slice(&li.to_le_bytes());
                buf.extend_from_slice(&ri.to_le_bytes());
            }
            f.write_all(&buf)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_wav(samples: &[[f32; 2]], sr: u32) -> Vec<u8> {
        let data_bytes = (samples.len() * 4) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&sr.to_le_bytes());
        out.extend_from_slice(&(sr * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for &[l, r] in samples {
            out.extend_from_slice(&((l * 32767.0) as i16).to_le_bytes());
            out.extend_from_slice(&((r * 32767.0) as i16).to_le_bytes());
        }
        out
    }

    #[test]
    fn wav_roundtrip_and_ducking_attenuates_music() {
        let dir = std::env::temp_dir().join(format!("mg-audio-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let total = MIX_SAMPLE_RATE as usize; // 1.0 sec
        let mut voice = vec![[0.0f32; 2]; total];
        for (i, s) in voice.iter_mut().enumerate().skip(12_000).take(24_000) {
            let v = (i as f32 * 0.05).sin() * 0.5;
            *s = [v, v];
        }
        let music = vec![[0.4f32, 0.4f32]; total];
        std::fs::write(
            dir.join("voice.wav"),
            encode_test_wav(&voice, MIX_SAMPLE_RATE),
        )
        .unwrap();
        std::fs::write(
            dir.join("music.wav"),
            encode_test_wav(&music, MIX_SAMPLE_RATE),
        )
        .unwrap();

        let reg = AssetRegistry::new(dir.clone(), None);
        let clips = vec![
            AudioClipSpec {
                src: "voice.wav".into(),
                at_sec: 0.0,
                trim_start_sec: 0.0,
                duration_sec: None,
                loop_clip: false,
                gain_db: 0.0,
                pan: 0.0,
                fade_in_sec: 0.0,
                fade_out_sec: 0.0,
                role: AudioRole::Voice,
                duck: None,
            },
            AudioClipSpec {
                src: "music.wav".into(),
                at_sec: 0.0,
                trim_start_sec: 0.0,
                duration_sec: None,
                loop_clip: false,
                gain_db: 0.0,
                pan: 0.0,
                fade_in_sec: 0.0,
                fade_out_sec: 0.0,
                role: AudioRole::Music,
                duck: Some(DuckConfig {
                    depth_db: -18.0,
                    attack_ms: 20.0,
                    hold_ms: 50.0,
                    release_ms: 60.0,
                    merge_gap_ms: 50.0,
                    curve: DuckCurve::EqualPower,
                }),
            },
        ];
        // Check duck activity drops music during speech.
        let act = compute_duck_activity(&voice, clips[1].duck.as_ref().unwrap());
        assert!(act[2_000] < 0.05, "before voice activity should be near 0");
        assert!(act[24_000] > 0.9, "during voice activity should be near 1");

        let mixed = mix_audio_clips(&clips, &reg, total, None).unwrap();
        assert_eq!(mixed.len(), total);
        assert!(mixed.iter().all(|s| s[0].is_finite() && s[0].abs() <= 1.0));
        // Before speech music stays ~0.4 (constant-power center pan = 1.0).
        assert!((mixed[1_000][0] - 0.4).abs() < 0.05);

        let out_wav = dir.join("mix.wav");
        write_wav_i16_atomic(&out_wav, &mixed, MIX_SAMPLE_RATE).unwrap();
        let decoded = decode_wav_bytes(&std::fs::read(&out_wav).unwrap()).unwrap();
        assert_eq!(decoded.len(), total);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duck_curves_are_monotonic_and_bounded() {
        for curve in [
            DuckCurve::Linear,
            DuckCurve::EqualPower,
            DuckCurve::SCurve,
            DuckCurve::Exponential,
        ] {
            let mut prev = -0.1f32;
            for step in 0..=10 {
                let v = curve.shape(step as f32 / 10.0);
                assert!((0.0..=1.0).contains(&v));
                assert!(v >= prev - 1e-6);
                prev = v;
            }
        }
    }
}
