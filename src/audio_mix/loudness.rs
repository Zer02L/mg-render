//! Pure-Rust ITU-R BS.1770-4 loudness meter (K-weighting, gated LUFS, short-term LUFS, LRA),
//! 4x oversampled True Peak estimator (`dBTP`), optional master loudness normalization, and
//! deterministic Audio QA checks (clipping, DC offset, pop discontinuities, silence segments).

use serde::Serialize;

use super::{MIX_SAMPLE_RATE, db_to_linear};

const SILENCE_FLOOR_LUFS: f64 = -120.0;
const ABSOLUTE_GATE_LUFS: f64 = -70.0;
const RELATIVE_GATE_LU: f64 = -10.0;
const LRA_RELATIVE_GATE_LU: f64 = -20.0;
const MAX_MASTER_GAIN_DB: f32 = 24.0;
const MIN_MASTER_GAIN_DB: f32 = -36.0;

#[derive(Clone, Debug)]
pub struct MasterConfig {
    pub target_lufs: Option<f32>,
    pub max_true_peak_db: Option<f32>,
}

impl Default for MasterConfig {
    fn default() -> Self {
        Self {
            target_lufs: None,
            max_true_peak_db: Some(-1.0),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioReviewFlag {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_sec: Option<f64>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SilenceSegment {
    pub start_sec: f64,
    pub end_sec: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioAuditReport {
    pub sample_rate: u32,
    pub duration_sec: f64,
    pub integrated_lufs: f64,
    pub short_term_max_lufs: f64,
    pub loudness_range_lu: f64,
    pub true_peak_dbtp: f64,
    pub sample_peak_dbfs: f64,
    pub dc_offset: f64,
    pub clipping_samples: usize,
    pub pop_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub silence_segments: Vec<SilenceSegment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_flags: Vec<AudioReviewFlag>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub master_gain_db_applied: Option<f64>,
}

/// Direct Form II transposed biquad filter (used for BS.1770-4 K-weighting at 48 kHz).
#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    const fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Exact ITU-R BS.1770-4 K-weighting cascade for `48 kHz`:
/// Stage 1: pre-filter high shelf (+4 dB @ ~1681.97 Hz)
/// Stage 2: RLB high-pass (~38.14 Hz)
struct KWeightFilter {
    shelf: Biquad,
    hp: Biquad,
}

impl KWeightFilter {
    const fn new_48k() -> Self {
        Self {
            shelf: Biquad::new(
                1.535_124_859_586_97,
                -2.691_696_189_406_38,
                1.198_392_810_852_85,
                -1.690_659_293_182_41,
                0.732_480_774_215_85,
            ),
            hp: Biquad::new(1.0, -2.0, 1.0, -1.990_047_454_833_98, 0.990_072_250_366_21),
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        self.hp.process(self.shelf.process(x))
    }
}

#[inline]
fn energy_to_lufs(mean_sq: f64) -> f64 {
    if !mean_sq.is_finite() || mean_sq <= 1e-12 {
        return SILENCE_FLOOR_LUFS;
    }
    (-0.691 + 10.0 * mean_sq.log10()).max(SILENCE_FLOOR_LUFS)
}

#[inline]
fn linear_to_db(v: f64) -> f64 {
    if !v.is_finite() || v <= 1e-9 {
        return SILENCE_FLOOR_LUFS;
    }
    20.0 * v.log10()
}

/// 4-phase 12-tap polyphase FIR coefficients for BS.1770-4 4x oversampled True Peak estimation
/// (symmetric windowed-sinc low-pass kernels).
const TRUE_PEAK_PHASES: [[f64; 12]; 3] = [
    [
        0.001_708_984_375,
        -0.029_174_804_687_5,
        -0.018_920_898_437_5,
        0.088_012_695_312_5,
        0.312_5,
        0.869_873_046_875,
        -0.251_464_843_75,
        0.095_214_843_75,
        -0.039_916_992_187_5,
        0.013_916_015_625,
        -0.002_685_546_875,
        -0.000_976_562_5,
    ],
    [
        -0.001_220_703_125,
        0.016_601_562_5,
        -0.035_400_390_625,
        0.082_519_531_25,
        -0.194_091_796_875,
        0.630_126_953_125,
        0.630_126_953_125,
        -0.194_091_796_875,
        0.082_519_531_25,
        -0.035_400_390_625,
        0.016_601_562_5,
        -0.001_220_703_125,
    ],
    [
        -0.000_976_562_5,
        -0.002_685_546_875,
        0.013_916_015_625,
        -0.039_916_992_187_5,
        0.095_214_843_75,
        -0.251_464_843_75,
        0.869_873_046_875,
        0.312_5,
        0.088_012_695_312_5,
        -0.018_920_898_437_5,
        -0.029_174_804_687_5,
        0.001_708_984_375,
    ],
];

fn estimate_true_peak_linear(samples: &[[f32; 2]]) -> f64 {
    let mut peak = 0.0_f64;
    if samples.is_empty() {
        return 0.0;
    }
    for s in samples {
        let a = (s[0].abs() as f64).max(s[1].abs() as f64);
        if a.is_finite() && a > peak {
            peak = a;
        }
    }
    if samples.len() < 12 {
        return peak;
    }
    // Evaluate interpolated peaks between sample[i+5] and sample[i+6].
    for win in samples.windows(12) {
        for ch in [0usize, 1usize] {
            for coeffs in &TRUE_PEAK_PHASES {
                let mut acc = 0.0_f64;
                for (s, &c) in win.iter().zip(coeffs.iter()) {
                    let v = s[ch];
                    if v.is_finite() {
                        acc += v as f64 * c;
                    }
                }
                let a = acc.abs();
                if a > peak {
                    peak = a;
                }
            }
        }
    }
    peak
}

/// Measure ITU-R BS.1770-4 loudness + QA metrics for a 48 kHz stereo buffer.
pub fn analyze_audio(
    samples: &[[f32; 2]],
    sample_rate: u32,
    master_gain_db_applied: Option<f64>,
) -> AudioAuditReport {
    let sr = sample_rate.max(1);
    let duration_sec = samples.len() as f64 / sr as f64;
    if samples.is_empty() {
        return AudioAuditReport {
            sample_rate: sr,
            duration_sec: 0.0,
            integrated_lufs: SILENCE_FLOOR_LUFS,
            short_term_max_lufs: SILENCE_FLOOR_LUFS,
            loudness_range_lu: 0.0,
            true_peak_dbtp: SILENCE_FLOOR_LUFS,
            sample_peak_dbfs: SILENCE_FLOOR_LUFS,
            dc_offset: 0.0,
            clipping_samples: 0,
            pop_count: 0,
            silence_segments: Vec::new(),
            review_flags: Vec::new(),
            master_gain_db_applied,
        };
    }

    // Pass 1: K-weight stereo energy per 100 ms sub-block + peak / DC / clipping / pops.
    let hop_samples = (sr as usize / 10).max(1); // 100 ms
    let mut kw_l = KWeightFilter::new_48k();
    let mut kw_r = KWeightFilter::new_48k();

    let mut hop_energy = Vec::with_capacity(samples.len() / hop_samples + 1);
    let mut hop_rms_sq = Vec::with_capacity(samples.len() / hop_samples + 1);
    let mut acc_kw = 0.0_f64;
    let mut acc_raw_sq = 0.0_f64;
    let mut hop_count = 0usize;

    let mut sum_l = 0.0_f64;
    let mut sum_r = 0.0_f64;
    let mut sample_peak = 0.0_f64;
    let mut clipping_samples = 0usize;
    let mut pop_count = 0usize;
    let mut first_pop_sec: Option<f64> = None;
    let mut prev_l = 0.0_f64;
    let mut prev_r = 0.0_f64;

    // Track local envelope (simple leaky peak) so loud clean transients (drums) aren't flagged as pops.
    let mut local_env = 0.0_f64;
    let env_decay = (-1.0 / (sr as f64 * 0.020)).exp();

    for (i, &[lf, rf]) in samples.iter().enumerate() {
        let l = if lf.is_finite() { lf as f64 } else { 0.0 };
        let r = if rf.is_finite() { rf as f64 } else { 0.0 };

        sum_l += l;
        sum_r += r;
        let abs_max = l.abs().max(r.abs());
        if abs_max > sample_peak {
            sample_peak = abs_max;
        }
        if l.abs() >= 0.999 || r.abs() >= 0.999 {
            clipping_samples += 1;
        }

        if i > 0 {
            let dl = (l - prev_l).abs();
            let dr = (r - prev_r).abs();
            let d = dl.max(dr);
            let thresh = (0.45_f64).max(local_env * 2.2);
            if d > thresh && (d > 0.35 && local_env < 0.08 || d > 0.95) {
                pop_count += 1;
                if first_pop_sec.is_none() {
                    first_pop_sec = Some(i as f64 / sr as f64);
                }
            }
        }
        local_env = local_env.max(abs_max) * env_decay + abs_max * (1.0 - env_decay);
        prev_l = l;
        prev_r = r;

        let kl = kw_l.process(l);
        let kr = kw_r.process(r);
        acc_kw += kl * kl + kr * kr;
        acc_raw_sq += 0.5 * (l * l + r * r);
        hop_count += 1;

        if hop_count == hop_samples {
            hop_energy.push(acc_kw / hop_count as f64);
            hop_rms_sq.push(acc_raw_sq / hop_count as f64);
            acc_kw = 0.0;
            acc_raw_sq = 0.0;
            hop_count = 0;
        }
    }
    if hop_count > 0 {
        hop_energy.push(acc_kw / hop_count as f64);
        hop_rms_sq.push(acc_raw_sq / hop_count as f64);
    }

    // 400 ms gating blocks (4 consecutive 100 ms hops).
    let mut blocks_400 = Vec::new();
    if hop_energy.len() >= 4 {
        for w in hop_energy.windows(4) {
            let mean_sq = 0.25 * (w[0] + w[1] + w[2] + w[3]);
            blocks_400.push(mean_sq);
        }
    } else if !hop_energy.is_empty() {
        let sum: f64 = hop_energy.iter().sum();
        blocks_400.push(sum / hop_energy.len() as f64);
    }

    // Integrated LUFS (BS.1770-4 two-stage gating).
    let abs_passed: Vec<f64> = blocks_400
        .iter()
        .copied()
        .filter(|&e| energy_to_lufs(e) > ABSOLUTE_GATE_LUFS)
        .collect();
    let integrated_lufs = if abs_passed.is_empty() {
        SILENCE_FLOOR_LUFS
    } else {
        let ungated_mean = abs_passed.iter().sum::<f64>() / abs_passed.len() as f64;
        let rel_thresh = energy_to_lufs(ungated_mean) + RELATIVE_GATE_LU;
        let rel_passed: Vec<f64> = abs_passed
            .iter()
            .copied()
            .filter(|&e| energy_to_lufs(e) > rel_thresh)
            .collect();
        if rel_passed.is_empty() {
            SILENCE_FLOOR_LUFS
        } else {
            let mean = rel_passed.iter().sum::<f64>() / rel_passed.len() as f64;
            energy_to_lufs(mean)
        }
    };

    // Short-term LUFS (3.0 s = 30 hops of 100 ms) + Loudness Range (LRA).
    let mut st_values = Vec::new();
    let mut short_term_max_lufs = SILENCE_FLOOR_LUFS;
    if hop_energy.len() >= 30 {
        let mut rolling = 0.0_f64;
        for (idx, &e) in hop_energy.iter().enumerate() {
            rolling += e;
            if idx >= 30 {
                rolling -= hop_energy[idx - 30];
            }
            if idx >= 29 {
                let lufs = energy_to_lufs(rolling / 30.0);
                if lufs > short_term_max_lufs {
                    short_term_max_lufs = lufs;
                }
                if lufs > ABSOLUTE_GATE_LUFS {
                    st_values.push(lufs);
                }
            }
        }
    } else {
        short_term_max_lufs = integrated_lufs;
    }

    let loudness_range_lu = if st_values.len() >= 2 {
        let lin_mean = st_values
            .iter()
            .map(|&l| 10.0_f64.powf((l + 0.691) / 10.0))
            .sum::<f64>()
            / st_values.len() as f64;
        let lra_gate = energy_to_lufs(lin_mean) + LRA_RELATIVE_GATE_LU;
        let mut gated: Vec<f64> = st_values.into_iter().filter(|&l| l > lra_gate).collect();
        if gated.len() >= 2 {
            gated.sort_by(f64::total_cmp);
            let p10 = gated[(gated.len() - 1) * 10 / 100];
            let p95 = gated[(gated.len() - 1) * 95 / 100];
            (p95 - p10).max(0.0)
        } else {
            0.0
        }
    } else {
        0.0
    };

    let true_peak_lin = estimate_true_peak_linear(samples);
    let true_peak_dbtp = linear_to_db(true_peak_lin);
    let sample_peak_dbfs = linear_to_db(sample_peak);

    let dc_l = sum_l / samples.len() as f64;
    let dc_r = sum_r / samples.len() as f64;
    let dc_offset = dc_l.abs().max(dc_r.abs());

    // Silence segments (>= 1.0 s below -60 dBFS RMS).
    const SILENCE_RMS_SQ: f64 = 1e-6; // -60 dBFS
    let mut silence_segments = Vec::new();
    let mut run_start: Option<usize> = None;
    for (idx, &sq) in hop_rms_sq.iter().enumerate() {
        if sq < SILENCE_RMS_SQ {
            if run_start.is_none() {
                run_start = Some(idx);
            }
        } else if let Some(s) = run_start.take()
            && idx - s >= 10
        {
            silence_segments.push(SilenceSegment {
                start_sec: s as f64 * 0.1,
                end_sec: (idx as f64 * 0.1).min(duration_sec),
            });
        }
    }
    if let Some(s) = run_start
        && hop_rms_sq.len() - s >= 10
    {
        silence_segments.push(SilenceSegment {
            start_sec: s as f64 * 0.1,
            end_sec: duration_sec,
        });
    }

    // Populate non-fatal review flags.
    let mut review_flags = Vec::new();
    if clipping_samples > 0 {
        review_flags.push(AudioReviewFlag {
            kind: "audio_clipping".to_string(),
            time_sec: None,
            message: format!(
                "{clipping_samples} sample(s) hit >= -0.01 dBFS (true peak {true_peak_dbtp:.2} dBTP)"
            ),
        });
    }
    if pop_count > 0 {
        review_flags.push(AudioReviewFlag {
            kind: "audio_pop".to_string(),
            time_sec: first_pop_sec,
            message: format!("{pop_count} abrupt sample discontinuity event(s) detected"),
        });
    }
    if dc_offset > 0.01 {
        review_flags.push(AudioReviewFlag {
            kind: "audio_dc_offset".to_string(),
            time_sec: None,
            message: format!("DC offset {dc_offset:.4} exceeds 0.01 threshold"),
        });
    }
    if integrated_lufs > SILENCE_FLOOR_LUFS + 1.0 {
        if integrated_lufs < -28.0 {
            review_flags.push(AudioReviewFlag {
                kind: "audio_too_quiet".to_string(),
                time_sec: None,
                message: format!(
                    "integrated loudness {integrated_lufs:.1} LUFS is below -28 LUFS; consider master = {{ lufs = -14 }}"
                ),
            });
        } else if integrated_lufs > -8.0 {
            review_flags.push(AudioReviewFlag {
                kind: "audio_too_loud".to_string(),
                time_sec: None,
                message: format!(
                    "integrated loudness {integrated_lufs:.1} LUFS exceeds -8 LUFS; risk of distortion"
                ),
            });
        }
    }

    AudioAuditReport {
        sample_rate: sr,
        duration_sec,
        integrated_lufs,
        short_term_max_lufs,
        loudness_range_lu,
        true_peak_dbtp,
        sample_peak_dbfs,
        dc_offset,
        clipping_samples,
        pop_count,
        silence_segments,
        review_flags,
        master_gain_db_applied,
    }
}

/// Apply optional BS.1770-4 scalar gain normalization + true-peak ceiling before `soft_limit`.
/// Returns the gain in dB actually applied (if any).
pub fn apply_master_normalization(samples: &mut [[f32; 2]], master: &MasterConfig) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    let pre = analyze_audio(samples, MIX_SAMPLE_RATE, None);
    let mut gain_db = 0.0_f64;
    let mut changed = false;

    if let Some(target_lufs) = master.target_lufs
        && target_lufs.is_finite()
        && pre.integrated_lufs > ABSOLUTE_GATE_LUFS
    {
        gain_db = (target_lufs as f64 - pre.integrated_lufs)
            .clamp(MIN_MASTER_GAIN_DB as f64, MAX_MASTER_GAIN_DB as f64);
        changed = true;
    }

    if let Some(ceiling_db) = master.max_true_peak_db
        && ceiling_db.is_finite()
        && pre.true_peak_dbtp > SILENCE_FLOOR_LUFS + 1.0
        && pre.true_peak_dbtp + gain_db > ceiling_db as f64
    {
        gain_db = ceiling_db as f64 - pre.true_peak_dbtp;
        changed = true;
    }

    if !changed || gain_db.abs() < 1e-4 {
        return None;
    }
    let gain = db_to_linear(gain_db as f32);
    for s in samples.iter_mut() {
        s[0] *= gain;
        s[1] *= gain;
    }
    Some(gain_db)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_stereo(freq: f64, amp: f32, secs: f64) -> Vec<[f32; 2]> {
        let n = (MIX_SAMPLE_RATE as f64 * secs).round() as usize;
        (0..n)
            .map(|i| {
                let v = (std::f64::consts::TAU * freq * i as f64 / MIX_SAMPLE_RATE as f64).sin()
                    as f32
                    * amp;
                [v, v]
            })
            .collect()
    }

    #[test]
    fn sine_1khz_minus20_dbfs_measures_near_expected_lufs() {
        // Stereo identical 1 kHz sine of amplitude A has mean square A^2 per channel,
        // summed L+R = 2 * A^2 => LUFS ≈ -0.691 + 10*log10(2*A^2) ≈ dBFS + 2.32 (K-weight ≈ 0 dB @ 1k).
        // More accurately for A=0.1 (-20 dBFS peak, -23 dBFS RMS): L+R gives ~ -20.0 LUFS.
        let sig = sine_stereo(1000.0, 0.1, 2.0);
        let rep = analyze_audio(&sig, MIX_SAMPLE_RATE, None);
        assert!(
            (rep.integrated_lufs - (-20.0)).abs() < 0.8,
            "expected ~-20 LUFS, got {:.2}",
            rep.integrated_lufs
        );
        assert!(
            (rep.true_peak_dbtp - (-20.0)).abs() < 0.5,
            "expected ~-20 dBTP, got {:.2}",
            rep.true_peak_dbtp
        );
        assert_eq!(rep.clipping_samples, 0);
        assert_eq!(rep.pop_count, 0);
    }

    #[test]
    fn detects_clipping_dc_offset_and_pops() {
        let mut sig = vec![[0.05f32, 0.05f32]; MIX_SAMPLE_RATE as usize];
        sig[10_000] = [1.0, 1.0];
        sig[10_001] = [-1.0, -1.0];
        let rep = analyze_audio(&sig, MIX_SAMPLE_RATE, None);
        assert!(rep.clipping_samples >= 2);
        assert!(rep.pop_count >= 1);
        assert!(rep.dc_offset > 0.04);
        let kinds: Vec<&str> = rep.review_flags.iter().map(|f| f.kind.as_str()).collect();
        assert!(kinds.contains(&"audio_clipping"));
        assert!(kinds.contains(&"audio_pop"));
        assert!(kinds.contains(&"audio_dc_offset"));
    }

    #[test]
    fn master_normalization_hits_target_and_respects_peak_ceiling() {
        let mut sig = sine_stereo(1000.0, 0.05, 1.5);
        let cfg = MasterConfig {
            target_lufs: Some(-14.0),
            max_true_peak_db: Some(-1.0),
        };
        let applied = apply_master_normalization(&mut sig, &cfg);
        assert!(applied.is_some());
        let post = analyze_audio(&sig, MIX_SAMPLE_RATE, applied);
        assert!(
            (post.integrated_lufs - (-14.0)).abs() < 0.5,
            "got {:.2} LUFS",
            post.integrated_lufs
        );
        assert!(
            post.true_peak_dbtp <= -0.95,
            "got {:.2} dBTP",
            post.true_peak_dbtp
        );
    }

    #[test]
    fn silence_is_not_boosted_and_never_nans() {
        let mut sig = vec![[0.0f32, 0.0f32]; MIX_SAMPLE_RATE as usize];
        let cfg = MasterConfig {
            target_lufs: Some(-14.0),
            max_true_peak_db: Some(-1.0),
        };
        assert!(apply_master_normalization(&mut sig, &cfg).is_none());
        let rep = analyze_audio(&sig, MIX_SAMPLE_RATE, None);
        assert!(rep.integrated_lufs.is_finite());
        assert!(rep.true_peak_dbtp.is_finite());
        assert!(!rep.silence_segments.is_empty());
    }
}
