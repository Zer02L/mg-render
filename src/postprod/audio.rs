use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use serde_json::{Value, json};
use std::f64::consts::{FRAC_1_SQRT_2, TAU};
use std::io::Read;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum AudioBand {
    #[default]
    All,
    Bass,
    Mid,
    High,
    Overall,
}

impl AudioBand {
    pub fn channel_index(self) -> Option<usize> {
        match self {
            Self::All => None,
            Self::Bass => Some(0),
            Self::Mid => Some(1),
            Self::High => Some(2),
            Self::Overall => Some(3),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AudioKeysConfig {
    pub fps: f64,
    pub start_frame: usize,
    pub frame_count: usize,
    pub audio_start_time: f64,
    pub sample_rate: u32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

#[derive(Clone, Debug)]
pub struct AudioEnvelope {
    pub frames: Vec<usize>,
    /// Normalized `[bass, mid, high, overall]` values in `[0.0, 1.0]`.
    pub values: Vec<[f32; 4]>,
}

/// Direct Form I biquad filter (Audio EQ Cookbook coefficients).
#[derive(Copy, Clone, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    fn from_coeffs(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        let inv = 1.0 / a0;
        Self {
            b0: b0 * inv,
            b1: b1 * inv,
            b2: b2 * inv,
            a1: a1 * inv,
            a2: a2 * inv,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn lowpass(fs: f64, f0: f64, q: f64) -> Self {
        let w0 = TAU * f0 / fs;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        Self::from_coeffs(
            (1.0 - cos_w0) * 0.5,
            1.0 - cos_w0,
            (1.0 - cos_w0) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        )
    }

    fn bandpass(fs: f64, f0: f64, q: f64) -> Self {
        let w0 = TAU * f0 / fs;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        Self::from_coeffs(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
    }

    fn highpass(fs: f64, f0: f64, q: f64) -> Self {
        let w0 = TAU * f0 / fs;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        Self::from_coeffs(
            (1.0 + cos_w0) * 0.5,
            -(1.0 + cos_w0),
            (1.0 + cos_w0) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        )
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

fn percentile_98(mut vals: Vec<f32>) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(f32::total_cmp);
    let idx = ((vals.len() - 1) as f64 * 0.98).round() as usize;
    vals[idx.min(vals.len() - 1)]
}

/// Stream mono `f32le` PCM into a 4-channel `[bass, mid, high, overall]` smoothed envelope.
pub fn analyze_pcm_stream(reader: &mut impl Read, cfg: &AudioKeysConfig) -> Result<AudioEnvelope> {
    if cfg.frame_count == 0 {
        bail!("frame_count must be >= 1 for audio analysis");
    }
    if !cfg.fps.is_finite() || cfg.fps <= 0.0 {
        bail!("fps must be finite and > 0 (got {})", cfg.fps);
    }
    if cfg.sample_rate == 0 {
        bail!("sample_rate must be > 0");
    }
    if !cfg.attack_ms.is_finite() || cfg.attack_ms <= 0.0 {
        bail!("attack_ms must be > 0 (got {})", cfg.attack_ms);
    }
    if !cfg.release_ms.is_finite() || cfg.release_ms <= 0.0 {
        bail!("release_ms must be > 0 (got {})", cfg.release_ms);
    }

    let fs = cfg.sample_rate as f64;
    let mut lp = Biquad::lowpass(fs, 120.0, FRAC_1_SQRT_2);
    let mut bp = Biquad::bandpass(fs, 600.0, 0.5);
    let mut hp = Biquad::highpass(fs, 2200.0, FRAC_1_SQRT_2);

    let mut energy = vec![[0.0_f64; 4]; cfg.frame_count];
    let mut counts = vec![0usize; cfg.frame_count];

    let base_t = (cfg.start_frame as f64) / cfg.fps;
    const CHUNK_SAMPLES: usize = 4096;
    let mut buf = vec![0u8; CHUNK_SAMPLES * 4];
    let mut leftover = Vec::<u8>::with_capacity(4);
    let mut sample_idx: u64 = 0;
    let max_needed_t = base_t + (cfg.frame_count as f64) / cfg.fps - cfg.audio_start_time + 0.1;

    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("failed reading PCM f32le stream"),
        };

        let mut slice_start = 0usize;
        if !leftover.is_empty() {
            let need = 4 - leftover.len();
            let take = need.min(n);
            leftover.extend_from_slice(&buf[..take]);
            slice_start = take;
            if leftover.len() == 4 {
                let s = f32::from_le_bytes([leftover[0], leftover[1], leftover[2], leftover[3]]);
                leftover.clear();
                let x = if s.is_finite() { s as f64 } else { 0.0 };
                let yb = lp.process(x);
                let ym = bp.process(x);
                let yh = hp.process(x);
                let t = cfg.audio_start_time + (sample_idx as f64) / fs;
                let f_rel = (t - base_t) * cfg.fps;
                if f_rel >= 0.0 {
                    let f_idx = f_rel.floor() as usize;
                    if f_idx < cfg.frame_count {
                        energy[f_idx][0] += yb * yb;
                        energy[f_idx][1] += ym * ym;
                        energy[f_idx][2] += yh * yh;
                        energy[f_idx][3] += x * x;
                        counts[f_idx] += 1;
                    }
                }
                sample_idx += 1;
            }
        }

        let rem = &buf[slice_start..n];
        let (chunks, tail) = rem.as_chunks::<4>();
        for bytes in chunks {
            let s = f32::from_le_bytes(*bytes);
            let x = if s.is_finite() { s as f64 } else { 0.0 };
            let yb = lp.process(x);
            let ym = bp.process(x);
            let yh = hp.process(x);
            let t = cfg.audio_start_time + (sample_idx as f64) / fs;
            let f_rel = (t - base_t) * cfg.fps;
            if f_rel >= 0.0 {
                let f_idx = f_rel.floor() as usize;
                if f_idx < cfg.frame_count {
                    energy[f_idx][0] += yb * yb;
                    energy[f_idx][1] += ym * ym;
                    energy[f_idx][2] += yh * yh;
                    energy[f_idx][3] += x * x;
                    counts[f_idx] += 1;
                }
            }
            sample_idx += 1;
        }
        if !tail.is_empty() {
            leftover.extend_from_slice(tail);
        }
        let _ = max_needed_t;
    }

    let dt = (1.0 / cfg.fps) as f32;
    let alpha_a = 1.0 - (-dt / (cfg.attack_ms / 1000.0)).exp();
    let alpha_r = 1.0 - (-dt / (cfg.release_ms / 1000.0)).exp();

    let mut smoothed = vec![[0.0_f32; 4]; cfg.frame_count];
    let mut env = [0.0_f32; 4];
    for i in 0..cfg.frame_count {
        let c = counts[i];
        let rms = if c > 0 {
            let inv = 1.0 / c as f64;
            [
                (energy[i][0] * inv).sqrt() as f32,
                (energy[i][1] * inv).sqrt() as f32,
                (energy[i][2] * inv).sqrt() as f32,
                (energy[i][3] * inv).sqrt() as f32,
            ]
        } else {
            [0.0; 4]
        };
        for ch in 0..4 {
            let alpha = if rms[ch] > env[ch] { alpha_a } else { alpha_r };
            env[ch] += alpha * (rms[ch] - env[ch]);
        }
        smoothed[i] = env;
    }

    // Normalize each band by its 98th percentile (silence guard prevents NaN/noise amplification).
    for ch in 0..4 {
        let p98 = percentile_98(smoothed.iter().map(|v| v[ch]).collect());
        if p98 < 1e-6 {
            for v in &mut smoothed {
                v[ch] = 0.0;
            }
        } else {
            let inv = 1.0 / p98;
            for v in &mut smoothed {
                v[ch] = (v[ch] * inv).clamp(0.0, 1.0);
            }
        }
    }

    let frames = (0..cfg.frame_count).map(|i| cfg.start_frame + i).collect();
    Ok(AudioEnvelope {
        frames,
        values: smoothed,
    })
}

fn rdp_recurse(
    frames: &[usize],
    values: &[[f32; 4]],
    start: usize,
    end: usize,
    eps: f32,
    keep: &mut [bool],
) {
    if end <= start + 1 {
        return;
    }
    let f0 = frames[start] as f64;
    let f1 = frames[end] as f64;
    let span = (f1 - f0).max(1e-9);
    let v0 = values[start];
    let v1 = values[end];

    let mut max_err = -1.0_f32;
    let mut split_idx = start;
    for i in (start + 1)..end {
        let u = ((frames[i] as f64 - f0) / span) as f32;
        let vi = values[i];
        let mut err = 0.0_f32;
        for ch in 0..4 {
            let interp = v0[ch] + (v1[ch] - v0[ch]) * u;
            err = err.max((vi[ch] - interp).abs());
        }
        if err > max_err {
            max_err = err;
            split_idx = i;
        }
    }
    if max_err > eps && split_idx > start && split_idx < end {
        keep[split_idx] = true;
        rdp_recurse(frames, values, start, split_idx, eps, keep);
        rdp_recurse(frames, values, split_idx, end, eps, keep);
    }
}

/// Multi-channel Ramer–Douglas–Peucker simplification using max L∞ error across all 4 bands.
pub fn simplify_keyframes_rdp(
    frames: &[usize],
    values: &[[f32; 4]],
    eps: f32,
) -> Vec<(usize, [f32; 4])> {
    let n = frames.len().min(values.len());
    if n == 0 {
        return Vec::new();
    }
    if n <= 2 || eps <= 0.0 {
        return (0..n).map(|i| (frames[i], values[i])).collect();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    rdp_recurse(frames, values, 0, n - 1, eps, &mut keep);
    let mut out = Vec::new();
    for i in 0..n {
        if keep[i] {
            out.push((frames[i], values[i]));
        }
    }
    out
}

fn round4(v: f32) -> f32 {
    (v * 10000.0).round() / 10000.0
}

/// Serialize simplified keyframes into a `params.json` object accepted by `PostParams`.
pub fn build_params_json(
    slot_name: &str,
    keyframes: &[(usize, [f32; 4])],
    base_vec: Option<[f32; 4]>,
    component: Option<usize>,
    band: AudioBand,
    min_val: f32,
    max_val: f32,
) -> Value {
    let map_val = |v: f32| round4(min_val + (max_val - min_val) * v.clamp(0.0, 1.0));
    let kfs: Vec<Value> = keyframes
        .iter()
        .map(|&(frame, vals)| {
            let value_json = if let Some(comp) = component {
                let ch = band.channel_index().unwrap_or(3);
                let mut vec = base_vec.unwrap_or([0.0; 4]);
                vec[comp.min(3)] = map_val(vals[ch]);
                json!([
                    round4(vec[0]),
                    round4(vec[1]),
                    round4(vec[2]),
                    round4(vec[3])
                ])
            } else if let Some(ch) = band.channel_index() {
                json!(map_val(vals[ch]))
            } else {
                json!([
                    map_val(vals[0]),
                    map_val(vals[1]),
                    map_val(vals[2]),
                    map_val(vals[3]),
                ])
            };
            json!({ "frame": frame, "value": value_json })
        })
        .collect();
    let mut obj = serde_json::Map::new();
    obj.insert(
        slot_name.to_string(),
        json!({ "easing": "linear", "keyframes": kfs }),
    );
    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postprod::PostParams;
    use std::io::Cursor;

    fn sine_pcm(freq_hz: f64, sr: u32, duration_s: f64, amp: f32) -> Vec<u8> {
        let total = (sr as f64 * duration_s).round() as usize;
        let mut out = Vec::with_capacity(total * 4);
        for i in 0..total {
            let t = i as f64 / sr as f64;
            let s = (TAU * freq_hz * t).sin() as f32 * amp;
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    #[test]
    fn separates_bass_and_high_sine_waves() {
        let sr = 44100;
        let mut pcm = sine_pcm(60.0, sr, 0.5, 0.8);
        pcm.extend_from_slice(&sine_pcm(4000.0, sr, 0.5, 0.8));
        let cfg = AudioKeysConfig {
            fps: 24.0,
            start_frame: 0,
            frame_count: 24,
            audio_start_time: 0.0,
            sample_rate: sr,
            attack_ms: 10.0,
            release_ms: 120.0,
        };
        let env = analyze_pcm_stream(&mut Cursor::new(pcm), &cfg).unwrap();
        assert_eq!(env.frames.len(), 24);
        // Frame 6 is firmly in the 60 Hz bass segment; frame 18 is in the 4000 Hz high segment.
        assert!(
            env.values[6][0] > env.values[6][2] * 2.0,
            "expected bass > high at f6: {:?}",
            env.values[6]
        );
        assert!(
            env.values[18][2] > env.values[18][0] * 2.0,
            "expected high > bass at f18: {:?}",
            env.values[18]
        );
    }

    #[test]
    fn silence_produces_zeros_and_no_nans() {
        let sr = 44100;
        let pcm = vec![0u8; sr as usize * 4];
        let cfg = AudioKeysConfig {
            fps: 24.0,
            start_frame: 0,
            frame_count: 12,
            audio_start_time: 0.0,
            sample_rate: sr,
            attack_ms: 12.0,
            release_ms: 180.0,
        };
        let env = analyze_pcm_stream(&mut Cursor::new(pcm), &cfg).unwrap();
        for v in env.values {
            assert_eq!(v, [0.0; 4]);
        }
    }

    #[test]
    fn rdp_simplifies_within_epsilon_and_json_validates() {
        let frames: Vec<usize> = (0..50).collect();
        let mut vals = vec![[0.0; 4]; 50];
        for (i, v) in vals.iter_mut().enumerate() {
            let x = if i < 25 {
                i as f32 / 25.0
            } else {
                (50 - i) as f32 / 25.0
            };
            *v = [x, x * 0.5, 0.0, x];
        }
        let eps = 0.02;
        let simp = simplify_keyframes_rdp(&frames, &vals, eps);
        assert!(
            simp.len() < 10,
            "expected triangle wave to compress heavily, got {} keys",
            simp.len()
        );
        assert_eq!(simp.first().unwrap().0, 0);
        assert_eq!(simp.last().unwrap().0, 49);

        let j = build_params_json(
            "params0",
            &simp,
            Some([0.0, 0.45, 2.0, 0.25]),
            Some(0),
            AudioBand::Bass,
            0.0,
            2.0,
        );
        let parsed = PostParams::parse_json(&j.to_string(), "audio.json").unwrap();
        let mid = parsed.eval(25, 25.0 / 24.0, 24.0)[0];
        assert!(mid[0] > 1.8, "expected peak near 2.0, got {mid:?}");
        assert!((mid[1] - 0.45).abs() < 1e-3, "base components preserved");
        assert!((mid[2] - 2.0).abs() < 1e-3);
    }

    #[test]
    fn attack_is_faster_than_release() {
        let sr = 44100;
        let mut pcm = vec![0u8; (sr as usize / 4) * 4]; // 0.25s silence
        pcm.extend_from_slice(&sine_pcm(100.0, sr, 0.25, 0.9)); // 0.25s loud
        pcm.extend_from_slice(&vec![0u8; (sr as usize / 2) * 4]); // 0.5s silence
        let cfg = AudioKeysConfig {
            fps: 24.0,
            start_frame: 0,
            frame_count: 24,
            audio_start_time: 0.0,
            sample_rate: sr,
            attack_ms: 10.0,
            release_ms: 250.0,
        };
        let env = analyze_pcm_stream(&mut Cursor::new(pcm), &cfg).unwrap();
        // Rising step happens at frame 6 -> by frame 7 should already be high.
        // Falling step happens at frame 12 -> by frame 14 should still have tail > 0.2.
        assert!(
            env.values[7][3] > 0.7,
            "fast attack expected: {:?}",
            env.values[7]
        );
        assert!(
            env.values[14][3] > 0.2,
            "smooth release expected: {:?}",
            env.values[14]
        );
    }
}
