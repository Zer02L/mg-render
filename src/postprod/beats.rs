//! Streaming, zero-dependency BPM and onset beat detector (`mg-render beats`).
//! Reads raw mono `f32le` PCM into a tiny ~86 Hz energy-onset envelope (<1 MB per 30 min)
//! and estimates tempo via normalized autocorrelation + adaptive peak picking.

use anyhow::{Context, Result, bail};
use std::io::Read;

#[derive(Clone, Debug)]
pub struct BeatDetectConfig {
    pub sample_rate: u32,
    pub fps: f64,
    pub min_bpm: f64,
    pub max_bpm: f64,
}

#[derive(Clone, Debug)]
pub struct BeatDetectResult {
    pub duration_sec: f64,
    pub bpm: f64,
    pub confidence: f64,
    pub beats_sec: Vec<f64>,
    pub beat_frames: Vec<usize>,
}

const HOP_SAMPLES: usize = 512;

/// Stream mono `f32le` PCM samples into a compact half-wave energy-onset envelope.
pub fn analyze_beats_stream(
    reader: &mut impl Read,
    cfg: &BeatDetectConfig,
) -> Result<BeatDetectResult> {
    if cfg.sample_rate == 0 {
        bail!("sample_rate must be > 0");
    }
    if !cfg.fps.is_finite() || cfg.fps <= 0.0 {
        bail!("fps must be finite and > 0");
    }
    if !cfg.min_bpm.is_finite()
        || !cfg.max_bpm.is_finite()
        || cfg.min_bpm < 30.0
        || cfg.max_bpm <= cfg.min_bpm
    {
        bail!("invalid BPM range {}..={}", cfg.min_bpm, cfg.max_bpm);
    }

    let mut raw = [0u8; HOP_SAMPLES * 4];
    let mut filled = 0usize;
    let mut total_samples: u64 = 0;
    let mut prev_energy = 0.0_f32;
    let mut onset: Vec<f32> = Vec::new();
    let mut max_onset = 0.0_f32;

    loop {
        let n = reader
            .read(&mut raw[filled..])
            .context("failed reading PCM f32le stream for beat detection")?;
        if n == 0 {
            break;
        }
        filled += n;
        if filled < raw.len() {
            continue;
        }
        filled = 0;
        let mut sum_sq = 0.0_f32;
        for chunk in raw.as_chunks::<4>().0 {
            let s = f32::from_le_bytes(*chunk);
            if s.is_finite() {
                sum_sq += s * s;
            }
        }
        let rms = (sum_sq / HOP_SAMPLES as f32).sqrt();
        // Half-wave rectified log-energy flux highlights sharp percussive transients.
        let energy = (1.0 + 100.0 * rms).ln();
        let flux = (energy - prev_energy).max(0.0);
        prev_energy = energy;
        if flux > max_onset {
            max_onset = flux;
        }
        onset.push(flux);
        total_samples += HOP_SAMPLES as u64;
    }

    if filled >= 4 {
        total_samples += (filled / 4) as u64;
    }
    let duration_sec = total_samples as f64 / cfg.sample_rate as f64;
    let env_rate = cfg.sample_rate as f64 / HOP_SAMPLES as f64;

    if onset.len() < 8 || max_onset <= 1e-6 {
        return Ok(BeatDetectResult {
            duration_sec,
            bpm: 0.0,
            confidence: 0.0,
            beats_sec: Vec::new(),
            beat_frames: Vec::new(),
        });
    }

    for v in &mut onset {
        *v /= max_onset;
    }

    let (bpm, confidence) = estimate_bpm_autocorr(&onset, env_rate, cfg.min_bpm, cfg.max_bpm);
    let beats_sec = detect_onset_peaks(&onset, env_rate, bpm);
    let mut beat_frames: Vec<usize> = beats_sec
        .iter()
        .map(|&t| (t * cfg.fps).round() as usize)
        .collect();
    beat_frames.dedup();

    Ok(BeatDetectResult {
        duration_sec,
        bpm: (bpm * 10.0).round() / 10.0,
        confidence: (confidence * 1000.0).round() / 1000.0,
        beats_sec,
        beat_frames,
    })
}

fn estimate_bpm_autocorr(onset: &[f32], env_rate: f64, min_bpm: f64, max_bpm: f64) -> (f64, f64) {
    let min_lag = ((60.0 * env_rate) / max_bpm).floor().max(1.0) as usize;
    let max_lag = ((60.0 * env_rate) / min_bpm)
        .ceil()
        .max(min_lag as f64 + 1.0) as usize;
    let max_lag = max_lag.min(onset.len().saturating_sub(2));
    if max_lag <= min_lag {
        return (120.0, 0.0);
    }

    let mean = onset.iter().copied().sum::<f32>() as f64 / onset.len() as f64;
    let zero: Vec<f64> = onset.iter().map(|&v| v as f64 - mean).collect();
    let denom = zero.iter().map(|v| v * v).sum::<f64>().max(1e-12);

    let mut best_lag = min_lag;
    let mut best_score = f64::NEG_INFINITY;
    let mut raw_best = 0.0_f64;

    for lag in min_lag..=max_lag {
        let mut acc = 0.0_f64;
        let len = zero.len() - lag;
        for i in 0..len {
            acc += zero[i] * zero[i + lag];
        }
        // Normalize by overlap length to avoid bias toward shorter lags.
        let corr = (acc / denom) * (zero.len() as f64 / len.max(1) as f64);
        let bpm = (60.0 * env_rate) / lag as f64;
        // Mild perceptual prior peaking around 120 BPM reduces half/double-time errors.
        let prior = (-(bpm.ln() - 120.0_f64.ln()).powi(2) / (2.0 * 0.48_f64.powi(2))).exp();
        let weighted = corr * (0.65 + 0.35 * prior);
        if weighted > best_score {
            best_score = weighted;
            raw_best = corr;
            best_lag = lag;
        }
    }

    let bpm = (60.0 * env_rate) / best_lag as f64;
    (bpm.clamp(min_bpm, max_bpm), raw_best.clamp(0.0, 1.0))
}

fn detect_onset_peaks(onset: &[f32], env_rate: f64, bpm: f64) -> Vec<f64> {
    let n = onset.len();
    let mean = onset.iter().copied().sum::<f32>() / n as f32;
    let var = onset
        .iter()
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .sum::<f32>()
        / n as f32;
    let std = var.sqrt();
    let threshold = (mean + 1.15 * std).clamp(0.18, 0.72);

    let min_gap_sec = if bpm > 30.0 {
        (60.0 / bpm * 0.45).clamp(0.16, 0.45)
    } else {
        0.22
    };
    let min_gap_hops = (min_gap_sec * env_rate).round().max(1.0) as usize;

    let mut peaks = Vec::new();
    let mut last_idx: Option<usize> = None;
    for i in 1..(n.saturating_sub(1)) {
        let v = onset[i];
        if v < threshold || v < onset[i - 1] || v < onset[i + 1] {
            continue;
        }
        if let Some(prev) = last_idx
            && i - prev < min_gap_hops
        {
            if v > onset[prev] {
                if let Some(slot) = peaks.last_mut() {
                    *slot = (i as f64 / env_rate * 1000.0).round() / 1000.0;
                }
                last_idx = Some(i);
            }
            continue;
        }
        peaks.push((i as f64 / env_rate * 1000.0).round() / 1000.0);
        last_idx = Some(i);
    }
    peaks
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn detects_120_bpm_click_track() {
        let sr = 44100u32;
        let secs = 6.0_f64;
        let total = (sr as f64 * secs) as usize;
        let beat_step = sr as usize / 2; // 120 BPM = 2 beats/s
        let mut pcm = Vec::with_capacity(total * 4);
        for i in 0..total {
            let phase = i % beat_step;
            let s = if phase < 600 {
                let env = 1.0 - phase as f32 / 600.0;
                env * (phase as f32 * 0.35).sin() * 0.9
            } else {
                0.0
            };
            pcm.extend_from_slice(&s.to_le_bytes());
        }
        let res = analyze_beats_stream(
            &mut Cursor::new(pcm),
            &BeatDetectConfig {
                sample_rate: sr,
                fps: 24.0,
                min_bpm: 60.0,
                max_bpm: 180.0,
            },
        )
        .unwrap();
        assert!(
            (117.0..=123.0).contains(&res.bpm),
            "expected ~120 BPM, got {}",
            res.bpm
        );
        assert!(res.confidence > 0.35, "low confidence {}", res.confidence);
        assert!(
            (10..=13).contains(&res.beats_sec.len()),
            "expected ~12 beats, got {:?}",
            res.beats_sec
        );
    }
}
