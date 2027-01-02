//! Zero-dependency procedural SFX synthesizers (`sfx:click`, `sfx:thump`, `sfx:whoosh`,
//! `sfx:riser`, `sfx:chime`) for deterministic sound prototyping on `BeatGrid`.

use anyhow::{Result, bail};
use std::f32::consts::TAU;

use super::MIX_SAMPLE_RATE;

pub const SFX_PREFIX: &str = "sfx:";
pub const SFX_NAMES: &[&str] = &["click", "thump", "whoosh", "riser", "chime"];

/// Return the preset name if `src` references a built-in procedural SFX (e.g. `"sfx:whoosh"`).
pub fn parse_sfx_src(src: &str) -> Option<&str> {
    src.strip_prefix(SFX_PREFIX)
        .map(|s| s.trim().to_ascii_lowercase())
        .and_then(|_| src.strip_prefix(SFX_PREFIX).map(str::trim))
}

/// Validate that a procedural SFX name is known.
pub fn is_valid_sfx(name: &str) -> bool {
    SFX_NAMES
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name.trim()))
}

#[inline]
fn default_duration_sec(name: &str) -> f64 {
    match name {
        "click" => 0.045,
        "thump" => 0.28,
        "whoosh" => 0.42,
        "riser" => 1.0,
        "chime" => 0.9,
        _ => 0.3,
    }
}

/// Deterministic xorshift32 PRNG for repeatable filtered noise.
#[inline]
fn next_noise(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

/// Synthesize a stereo `48 kHz` procedural SFX clip.
pub fn synthesize_sfx(name: &str, duration_sec: Option<f64>) -> Result<Vec<[f32; 2]>> {
    let key = name.trim().to_ascii_lowercase();
    if !is_valid_sfx(&key) {
        bail!(
            "unknown procedural sfx {name:?}; expected one of: {}",
            SFX_NAMES.join(", ")
        );
    }
    let dur = duration_sec
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or_else(|| default_duration_sec(&key))
        .clamp(0.01, 15.0);
    let sr = MIX_SAMPLE_RATE as f32;
    let total = (dur * MIX_SAMPLE_RATE as f64).round().max(1.0) as usize;
    let mut out = vec![[0.0f32; 2]; total];
    let mut rng = 0x9E37_79B9u32 ^ (total as u32);

    match key.as_str() {
        "click" => {
            let mut lp = 0.0f32;
            for (i, sample) in out.iter_mut().enumerate() {
                let t = i as f32 / sr;
                let u = i as f32 / total as f32;
                let env = (-u * 14.0).exp() * (1.0 - (-t * 2400.0).exp());
                let body = (TAU * 1850.0 * t).sin() * 0.55;
                let n = next_noise(&mut rng);
                lp += 0.45 * (n - lp);
                let v = ((body + (n - lp) * 0.65) * env).clamp(-1.0, 1.0);
                *sample = [v * 0.85, v * 0.85];
            }
        }
        "thump" => {
            let mut phase = 0.0f32;
            for (i, sample) in out.iter_mut().enumerate() {
                let t = i as f32 / sr;
                let u = i as f32 / total as f32;
                let freq = 48.0 + 140.0 * (-t * 28.0).exp();
                phase += TAU * freq / sr;
                let env = (-u * 7.5).exp() * (1.0 - (-t * 600.0).exp());
                let punch = phase.sin() + 0.25 * (phase * 2.0).sin() * (-t * 40.0).exp();
                let click = next_noise(&mut rng) * (-t * 180.0).exp() * 0.22;
                let v = ((punch * 0.8 + click) * env).clamp(-1.0, 1.0);
                *sample = [v, v];
            }
        }
        "whoosh" => {
            let mut lp_l = 0.0f32;
            let mut lp_r = 0.0f32;
            for (i, sample) in out.iter_mut().enumerate() {
                let u = i as f32 / total as f32;
                let env = (u * std::f32::consts::PI).sin().powf(1.3);
                let cutoff = 0.03 + 0.28 * (u * std::f32::consts::PI).sin();
                let nl = next_noise(&mut rng);
                let nr = next_noise(&mut rng);
                lp_l += cutoff * (nl - lp_l);
                lp_r += cutoff * (nr - lp_r);
                let pan = (u - 0.5) * 0.6;
                let gl = (1.0 - pan).clamp(0.4, 1.0);
                let gr = (1.0 + pan).clamp(0.4, 1.0);
                *sample = [lp_l * env * gl * 1.4, lp_r * env * gr * 1.4];
            }
        }
        "riser" => {
            let mut phase = 0.0f32;
            let mut lp = 0.0f32;
            for (i, sample) in out.iter_mut().enumerate() {
                let u = i as f32 / total as f32;
                let freq = 110.0 * (2.0_f32).powf(u * 3.0);
                phase += TAU * freq / sr;
                let fade_end = ((1.0 - u) * 24.0).clamp(0.0, 1.0);
                let env = u * u * fade_end;
                let tone = (phase.sin() + 0.35 * (phase * 1.5).sin()) * 0.45;
                let n = next_noise(&mut rng);
                lp += (0.04 + 0.32 * u) * (n - lp);
                let v = (tone + lp * 0.65) * env;
                *sample = [v * 0.85, v * 0.9];
            }
        }
        "chime" => {
            for (i, sample) in out.iter_mut().enumerate() {
                let t = i as f32 / sr;
                let env_a = (-t * 4.2).exp() * (1.0 - (-t * 500.0).exp());
                let env_b = (-t * 6.5).exp() * (1.0 - (-t * 500.0).exp());
                let base = 880.0;
                let s1 = (TAU * base * t).sin() * 0.45 * env_a;
                let s2 = (TAU * (base * 1.5) * t).sin() * 0.25 * env_b;
                let s3 = (TAU * (base * 2.0) * t).sin() * 0.16 * env_b;
                let v = (s1 + s2 + s3).clamp(-1.0, 1.0);
                *sample = [v * 0.9, v];
            }
        }
        _ => unreachable!(),
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_all_builtin_sfx_finitely() {
        for name in SFX_NAMES {
            let pcm = synthesize_sfx(name, None).unwrap();
            assert!(!pcm.is_empty(), "empty sfx: {name}");
            assert!(
                pcm.iter().all(|&[l, r]| l.is_finite()
                    && r.is_finite()
                    && l.abs() <= 1.5
                    && r.abs() <= 1.5),
                "bad sample in {name}"
            );
            let peak = pcm
                .iter()
                .map(|&[l, r]| l.abs().max(r.abs()))
                .fold(0.0f32, f32::max);
            assert!(peak > 0.05, "sfx {name} too quiet: {peak}");
        }
        assert!(synthesize_sfx("unknown_fx", None).is_err());
    }
}
