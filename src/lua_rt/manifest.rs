//! Parsers for declarative Luau scene manifest tables (`transition`, `bpm`, `master`, `audio`).

use anyhow::{Context, Result, bail};
use mlua::Table;

#[cfg(feature = "audio-mix")]
use crate::audio_mix::{AudioClipSpec, AudioRole, DuckConfig, DuckCurve, MasterConfig};
use crate::scene::{TransitionKind, TransitionSpec};

use super::BeatGrid;

pub(super) fn parse_shot_transition(
    shot_tbl: &Table,
    scene_name: &str,
    shot_num: usize,
    shot_frames: usize,
) -> Result<Option<TransitionSpec>> {
    let Some(tr_tbl) = shot_tbl.get::<Option<Table>>("transition")? else {
        return Ok(None);
    };
    let kind_raw: String = tr_tbl
        .get::<Option<String>>("type")?
        .unwrap_or_else(|| "crossfade".to_string());
    let kind = TransitionKind::parse(&kind_raw)
        .with_context(|| format!("{scene_name}: shot #{shot_num} transition"))?;
    let frames_raw: i64 = tr_tbl.get::<Option<i64>>("frames")?.unwrap_or(12);
    if frames_raw < 1 || frames_raw as usize > shot_frames {
        bail!(
            "{scene_name}: shot #{shot_num} transition `frames` must be in 1..={shot_frames} (got {frames_raw})"
        );
    }
    let shader: Option<String> = tr_tbl.get("shader")?;
    if kind == TransitionKind::Wgsl && shader.as_deref().is_none_or(|s| s.trim().is_empty()) {
        bail!(
            "{scene_name}: shot #{shot_num} transition type \"wgsl\" requires a relative `shader = \"path.wgsl\"` field"
        );
    }
    Ok(Some(TransitionSpec {
        kind,
        frames: frames_raw as usize,
        shader,
    }))
}

pub(super) fn parse_beat_grid(
    root: &Table,
    fps: u32,
    scene_name: &str,
) -> Result<Option<BeatGrid>> {
    let Some(bpm) = root.get::<Option<f64>>("bpm")? else {
        return Ok(None);
    };
    if !bpm.is_finite() || !(1.0..=600.0).contains(&bpm) {
        bail!("{scene_name}: `bpm` must be finite and in 1..=600 (got {bpm})");
    }
    let beat_offset_sec = if let Some(f) = root.get::<Option<f64>>("beat_offset_frame")? {
        f / fps.max(1) as f64
    } else {
        root.get::<Option<f64>>("beat_offset")?.unwrap_or(0.0)
    };
    if !beat_offset_sec.is_finite() {
        bail!("{scene_name}: `beat_offset` must be finite");
    }
    let bpb_raw = root.get::<Option<i64>>("beats_per_bar")?.unwrap_or(4);
    if !(1..=32).contains(&bpb_raw) {
        bail!("{scene_name}: `beats_per_bar` must be in 1..=32 (got {bpb_raw})");
    }
    Ok(Some(BeatGrid {
        bpm,
        beat_offset_sec,
        beats_per_bar: bpb_raw as u32,
    }))
}

#[cfg(feature = "audio-mix")]
pub(super) fn parse_audio_master(root: &Table, scene_name: &str) -> Result<Option<MasterConfig>> {
    let Some(mt) = root.get::<Option<Table>>("master")? else {
        return Ok(None);
    };
    let target_lufs = mt.get::<Option<f32>>("lufs")?;
    if let Some(v) = target_lufs
        && (!v.is_finite() || !(-60.0..=0.0).contains(&v))
    {
        bail!("{scene_name}: `master.lufs` must be in -60..=0 (got {v})");
    }
    let max_true_peak_db = mt.get::<Option<f32>>("true_peak_db")?.or(Some(-1.0));
    if let Some(v) = max_true_peak_db
        && (!v.is_finite() || !(-24.0..=0.0).contains(&v))
    {
        bail!("{scene_name}: `master.true_peak_db` must be in -24..=0 (got {v})");
    }
    Ok(Some(MasterConfig {
        target_lufs,
        max_true_peak_db,
    }))
}

#[cfg(feature = "audio-mix")]
pub(super) fn parse_audio_clips(
    root: &Table,
    fps: u32,
    beat_grid: Option<BeatGrid>,
    scene_name: &str,
) -> Result<Vec<AudioClipSpec>> {
    let Some(tbl) = root.get::<Option<Table>>("audio")? else {
        return Ok(Vec::new());
    };
    let mut clips = Vec::new();
    for (idx, item) in tbl.sequence_values::<Table>().enumerate() {
        let t = item?;
        let src: String = if let Some(sfx) = t.get::<Option<String>>("sfx")? {
            if !crate::audio_mix::is_valid_sfx(&sfx) {
                bail!(
                    "{scene_name}: audio[{}] unknown sfx {sfx:?} (expected one of: {})",
                    idx + 1,
                    crate::audio_mix::SFX_NAMES.join(", ")
                );
            }
            format!(
                "{}{}",
                crate::audio_mix::SFX_PREFIX,
                sfx.trim().to_ascii_lowercase()
            )
        } else {
            t.get("src").with_context(|| {
                format!(
                    "{scene_name}: audio[{}] must contain string `src` or procedural `sfx`",
                    idx + 1
                )
            })?
        };
        let at_beat = t.get::<Option<f64>>("at_beat")?;
        let at_frame = t.get::<Option<f64>>("at_frame")?;
        let at_raw = t.get::<Option<f64>>("at")?;
        let at_sec = if let Some(b) = at_beat {
            if at_frame.is_some() || at_raw.is_some() {
                bail!(
                    "{scene_name}: audio[{}] cannot combine `at_beat` with `at` or `at_frame`",
                    idx + 1
                );
            }
            let Some(bg) = beat_grid else {
                bail!(
                    "{scene_name}: audio[{}] uses `at_beat`, but scene does not define `bpm`",
                    idx + 1
                );
            };
            (bg.beat_offset_sec + b * 60.0 / bg.bpm).max(0.0)
        } else if let Some(f) = at_frame {
            f.max(0.0) / fps.max(1) as f64
        } else {
            at_raw.unwrap_or(0.0).max(0.0)
        };
        let trim_start_sec = t.get::<Option<f64>>("trim_start")?.unwrap_or(0.0).max(0.0);
        let duration_sec = t.get::<Option<f64>>("duration")?.filter(|d| *d > 0.0);
        let loop_clip = t.get::<Option<bool>>("loop")?.unwrap_or(false);
        let gain_db = t.get::<Option<f32>>("gain_db")?.unwrap_or(0.0);
        let pan = t.get::<Option<f32>>("pan")?.unwrap_or(0.0).clamp(-1.0, 1.0);
        let fade_in_sec = t.get::<Option<f32>>("fade_in")?.unwrap_or(0.0).max(0.0);
        let fade_out_sec = t.get::<Option<f32>>("fade_out")?.unwrap_or(0.0).max(0.0);
        let role = match t.get::<Option<String>>("role")? {
            Some(r) => AudioRole::parse(&r)
                .with_context(|| format!("{scene_name}: audio[{}] role", idx + 1))?,
            None => AudioRole::Sfx,
        };
        let duck = match t.get::<Option<Table>>("duck")? {
            Some(dt) => {
                let mut d = DuckConfig::default();
                if let Some(v) = dt.get::<Option<f32>>("depth_db")? {
                    d.depth_db = v;
                }
                if let Some(v) = dt.get::<Option<f32>>("attack_ms")? {
                    d.attack_ms = v.max(0.0);
                }
                if let Some(v) = dt.get::<Option<f32>>("hold_ms")? {
                    d.hold_ms = v.max(0.0);
                }
                if let Some(v) = dt.get::<Option<f32>>("release_ms")? {
                    d.release_ms = v.max(0.0);
                }
                if let Some(v) = dt.get::<Option<f32>>("merge_gap_ms")? {
                    d.merge_gap_ms = v.max(0.0);
                }
                if let Some(c) = dt.get::<Option<String>>("curve")? {
                    d.curve = DuckCurve::parse(&c)
                        .with_context(|| format!("{scene_name}: audio[{}] duck.curve", idx + 1))?;
                }
                Some(d)
            }
            None => None,
        };
        clips.push(AudioClipSpec {
            src,
            at_sec,
            trim_start_sec,
            duration_sec,
            loop_clip,
            gain_db,
            pan,
            fade_in_sec,
            fade_out_sec,
            role,
            duck,
        });
    }
    Ok(clips)
}
