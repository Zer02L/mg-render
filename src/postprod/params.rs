use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::time::Instant;

use crate::common::SCHEMA_VERSION;
use crate::scene::{ease_in_out, smoothstep};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
enum Easing {
    #[default]
    Linear,
    Step,
    Smoothstep,
    EaseInOut,
}

impl Easing {
    fn parse(s: &str, ctx: &str) -> Result<Self> {
        match s {
            "linear" => Ok(Self::Linear),
            "step" => Ok(Self::Step),
            "smoothstep" => Ok(Self::Smoothstep),
            "ease_in_out" => Ok(Self::EaseInOut),
            other => bail!(
                "{ctx}: unknown easing {other:?}; expected \"linear\", \"step\", \"smoothstep\", or \"ease_in_out\""
            ),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Step => "step",
            Self::Smoothstep => "smoothstep",
            Self::EaseInOut => "ease_in_out",
        }
    }

    fn apply(self, t: f32) -> f32 {
        match self {
            Self::Linear => t.clamp(0.0, 1.0),
            Self::Step => 0.0,
            Self::Smoothstep => smoothstep(0.0, 1.0, t),
            Self::EaseInOut => ease_in_out(t),
        }
    }
}

#[derive(Copy, Clone, Debug)]
enum KeyTime {
    Time(f64),
    Frame(usize),
}

impl KeyTime {
    fn as_seconds(self, fps: f64) -> f64 {
        match self {
            Self::Time(t) => t,
            Self::Frame(f) => f as f64 / fps.max(1e-6),
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct Keyframe {
    at: KeyTime,
    t_sec: f64,
    value: [f32; 4],
    easing: Option<Easing>,
}

#[derive(Clone, Debug)]
enum ParamTrack {
    Static([f32; 4]),
    Animated {
        default_easing: Easing,
        keyframes: Vec<Keyframe>,
        homogeneous: bool,
        baked_fps: Option<f64>,
    },
}

impl Default for ParamTrack {
    fn default() -> Self {
        Self::Static([0.0; 4])
    }
}

/// Keyframed `params0..params7` uniform tracks loaded from `--params params.json`.
#[derive(Clone, Debug, Default)]
pub struct PostParams {
    slots: [ParamTrack; 8],
}

fn parse_scalar_or_vec4(v: &Value, ctx: &str) -> Result<[f32; 4]> {
    match v {
        Value::Number(n) => {
            let f = n
                .as_f64()
                .ok_or_else(|| anyhow::anyhow!("{ctx}: invalid number"))?
                as f32;
            if !f.is_finite() {
                bail!("{ctx}: parameter value must be finite");
            }
            Ok([f, 0.0, 0.0, 0.0])
        }
        Value::Array(arr) => {
            if arr.is_empty() || arr.len() > 4 {
                bail!(
                    "{ctx}: parameter array must contain 1..=4 numbers (got {})",
                    arr.len()
                );
            }
            let mut out = [0.0_f32; 4];
            for (i, item) in arr.iter().enumerate() {
                let f = item
                    .as_f64()
                    .ok_or_else(|| anyhow::anyhow!("{ctx}[{i}]: expected finite number"))?
                    as f32;
                if !f.is_finite() {
                    bail!("{ctx}[{i}]: parameter value must be finite");
                }
                out[i] = f;
            }
            Ok(out)
        }
        _ => bail!("{ctx}: expected number or array of 1..=4 numbers"),
    }
}

fn parse_track(val: &Value, slot_name: &str) -> Result<ParamTrack> {
    match val {
        Value::Number(_) | Value::Array(_) => {
            Ok(ParamTrack::Static(parse_scalar_or_vec4(val, slot_name)?))
        }
        Value::Object(obj) => {
            let mut default_easing = Easing::Linear;
            let mut raw_kfs: Option<&Vec<Value>> = None;
            for (k, v) in obj {
                match k.as_str() {
                    "easing" => {
                        let s = v.as_str().ok_or_else(|| {
                            anyhow::anyhow!("{slot_name}.easing: expected string")
                        })?;
                        default_easing = Easing::parse(s, &format!("{slot_name}.easing"))?;
                    }
                    "keyframes" => {
                        let arr = v.as_array().ok_or_else(|| {
                            anyhow::anyhow!("{slot_name}.keyframes: expected array")
                        })?;
                        raw_kfs = Some(arr);
                    }
                    other => {
                        bail!(
                            "{slot_name}: unknown track key {other:?}; allowed keys: easing, keyframes"
                        );
                    }
                }
            }
            let kfs_arr = raw_kfs
                .ok_or_else(|| anyhow::anyhow!("{slot_name}: track object requires `keyframes`"))?;
            if kfs_arr.is_empty() {
                bail!("{slot_name}.keyframes: must contain at least one keyframe");
            }
            let mut keyframes = Vec::with_capacity(kfs_arr.len());
            for (idx, item) in kfs_arr.iter().enumerate() {
                let ctx = format!("{slot_name}.keyframes[{idx}]");
                let kf_obj = item
                    .as_object()
                    .ok_or_else(|| anyhow::anyhow!("{ctx}: expected object"))?;
                let mut time_opt: Option<f64> = None;
                let mut frame_opt: Option<usize> = None;
                let mut value_opt: Option<[f32; 4]> = None;
                let mut easing: Option<Easing> = None;
                for (k, v) in kf_obj {
                    match k.as_str() {
                        "time" => {
                            let t = v
                                .as_f64()
                                .ok_or_else(|| anyhow::anyhow!("{ctx}.time: expected number"))?;
                            if !t.is_finite() || t < 0.0 {
                                bail!("{ctx}.time: must be finite and >= 0 (got {t})");
                            }
                            time_opt = Some(t);
                        }
                        "frame" => {
                            let f = v.as_u64().ok_or_else(|| {
                                anyhow::anyhow!("{ctx}.frame: expected non-negative integer")
                            })?;
                            frame_opt = Some(f as usize);
                        }
                        "value" => {
                            value_opt = Some(parse_scalar_or_vec4(v, &format!("{ctx}.value"))?);
                        }
                        "easing" => {
                            let s = v
                                .as_str()
                                .ok_or_else(|| anyhow::anyhow!("{ctx}.easing: expected string"))?;
                            easing = Some(Easing::parse(s, &format!("{ctx}.easing"))?);
                        }
                        other => {
                            bail!(
                                "{ctx}: unknown keyframe field {other:?}; allowed: time, frame, value, easing"
                            );
                        }
                    }
                }
                let at = match (time_opt, frame_opt) {
                    (Some(t), None) => KeyTime::Time(t),
                    (None, Some(f)) => KeyTime::Frame(f),
                    _ => bail!("{ctx}: specify exactly one of `time` or `frame`"),
                };
                let value = value_opt
                    .ok_or_else(|| anyhow::anyhow!("{ctx}: missing required field `value`"))?;
                let t_sec = match at {
                    KeyTime::Time(t) => t,
                    KeyTime::Frame(_) => 0.0,
                };
                keyframes.push(Keyframe {
                    at,
                    t_sec,
                    value,
                    easing,
                });
            }
            let all_time = keyframes.iter().all(|kf| matches!(kf.at, KeyTime::Time(_)));
            let all_frame = keyframes
                .iter()
                .all(|kf| matches!(kf.at, KeyTime::Frame(_)));
            let homogeneous = all_time || all_frame;
            if all_time {
                keyframes.sort_by(|a, b| a.t_sec.total_cmp(&b.t_sec));
            } else if all_frame {
                keyframes.sort_by_key(|kf| match kf.at {
                    KeyTime::Frame(f) => f,
                    KeyTime::Time(_) => 0,
                });
            }
            Ok(ParamTrack::Animated {
                default_easing,
                keyframes,
                homogeneous,
                baked_fps: all_time.then_some(0.0), // resolved unconditionally when all_time
            })
        }
        _ => bail!("{slot_name}: expected number, 1..=4 float array, or keyframe track object"),
    }
}

impl PostParams {
    pub fn load_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read params file {}", path.display()))?;
        Self::parse_json(&raw, &path.display().to_string())
    }

    pub fn parse_json(json_str: &str, name: &str) -> Result<Self> {
        let mut params = Self::default();
        params.merge_json(json_str, name)?;
        Ok(params)
    }

    pub fn merge_file(&mut self, path: &Path) -> Result<()> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read params file {}", path.display()))?;
        self.merge_json(&raw, &path.display().to_string())
    }

    pub fn merge_json(&mut self, json_str: &str, name: &str) -> Result<()> {
        let root: Value = serde_json::from_str(json_str)
            .with_context(|| format!("{name}: invalid JSON params"))?;
        let obj = root
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("{name}: root JSON must be an object"))?;
        for (k, v) in obj {
            let slot_idx = match k.as_str() {
                "params0" => 0,
                "params1" => 1,
                "params2" => 2,
                "params3" => 3,
                "params4" => 4,
                "params5" => 5,
                "params6" => 6,
                "params7" => 7,
                other => {
                    bail!("{name}: unknown params key {other:?}; allowed keys: params0..params7");
                }
            };
            self.slots[slot_idx] = parse_track(v, k)?;
        }
        Ok(())
    }

    /// Pre-resolve and sort all keyframe timestamps for `fps` so `eval` runs in `O(log K)` with zero allocations.
    pub fn bake(&mut self, fps: f64) {
        for slot in &mut self.slots {
            if let ParamTrack::Animated {
                keyframes,
                baked_fps,
                ..
            } = slot
            {
                for kf in keyframes.iter_mut() {
                    kf.t_sec = kf.at.as_seconds(fps);
                }
                keyframes.sort_by(|a, b| a.t_sec.total_cmp(&b.t_sec));
                *baked_fps = Some(fps);
            }
        }
    }

    fn eval_sorted_keyframes(
        keyframes: &[Keyframe],
        default_easing: Easing,
        time_s: f64,
        t_of: impl Fn(&Keyframe) -> f64,
    ) -> [f32; 4] {
        let first_t = t_of(&keyframes[0]);
        if time_s <= first_t {
            return keyframes[0].value;
        }
        let last = &keyframes[keyframes.len() - 1];
        if time_s >= t_of(last) {
            return last.value;
        }
        let hi = keyframes.partition_point(|kf| t_of(kf) <= time_s);
        let lo = hi.saturating_sub(1);
        let k0 = &keyframes[lo];
        let k1 = &keyframes[hi];
        let t0 = t_of(k0);
        let t1 = t_of(k1);
        let span = t1 - t0;
        if span <= 1e-9 {
            return k1.value;
        }
        let raw_u = ((time_s - t0) / span) as f32;
        let u = k0.easing.unwrap_or(default_easing).apply(raw_u);
        [
            k0.value[0] + (k1.value[0] - k0.value[0]) * u,
            k0.value[1] + (k1.value[1] - k0.value[1]) * u,
            k0.value[2] + (k1.value[2] - k0.value[2]) * u,
            k0.value[3] + (k1.value[3] - k0.value[3]) * u,
        ]
    }

    /// Return the static value (or first keyframe value) for `params<slot>`, defaulting to zeros.
    pub fn static_slot(&self, slot: usize) -> [f32; 4] {
        let Some(track) = self.slots.get(slot) else {
            return [0.0; 4];
        };
        match track {
            ParamTrack::Static(v) => *v,
            ParamTrack::Animated { keyframes, .. } => {
                keyframes.first().map_or([0.0; 4], |kf| kf.value)
            }
        }
    }

    /// Override a single vector component across a slot (static value or all keyframes).
    pub fn set_component_override(&mut self, slot: usize, comp: usize, val: f32) {
        if slot >= 8 || comp >= 4 || !val.is_finite() {
            return;
        }
        match &mut self.slots[slot] {
            ParamTrack::Static(v) => v[comp] = val,
            ParamTrack::Animated { keyframes, .. } => {
                for kf in keyframes.iter_mut() {
                    kf.value[comp] = val;
                }
            }
        }
    }

    /// Evaluate all 8 parameter vectors at `(frame_idx, time_s, fps)`.
    /// Per-segment easing comes from the segment's starting keyframe (falling back to track default).
    pub fn eval(&self, frame_idx: usize, time_s: f64, fps: f64) -> [[f32; 4]; 8] {
        let mut out = [[0.0_f32; 4]; 8];
        for (idx, slot) in self.slots.iter().enumerate() {
            out[idx] = match slot {
                ParamTrack::Static(v) => *v,
                ParamTrack::Animated {
                    default_easing,
                    keyframes,
                    homogeneous,
                    baked_fps,
                } => {
                    if baked_fps.is_some_and(|bf| (bf - fps).abs() < 1e-9) {
                        Self::eval_sorted_keyframes(keyframes, *default_easing, time_s, |kf| {
                            kf.t_sec
                        })
                    } else if *homogeneous {
                        Self::eval_sorted_keyframes(keyframes, *default_easing, time_s, |kf| {
                            kf.at.as_seconds(fps)
                        })
                    } else {
                        let mut sorted: Vec<Keyframe> = keyframes
                            .iter()
                            .copied()
                            .map(|mut kf| {
                                kf.t_sec = kf.at.as_seconds(fps);
                                kf
                            })
                            .collect();
                        sorted.sort_by(|a, b| a.t_sec.total_cmp(&b.t_sec));
                        Self::eval_sorted_keyframes(&sorted, *default_easing, time_s, |kf| kf.t_sec)
                    }
                }
            };
        }
        let _ = frame_idx;
        out
    }
}

/// Per-slot summary returned by `validate_params_file`.
#[derive(Clone, Debug, Serialize)]
pub struct ParamSlotSummary {
    pub slot: String,
    pub mode: &'static str,
    pub keyframe_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub easing: Option<&'static str>,
}

/// Validation report returned by `mg-render validate --params <params.json>`.
#[derive(Clone, Debug, Serialize)]
pub struct ParamsValidationReport {
    pub schema_version: u32,
    pub ok: bool,
    pub params: String,
    pub slots_configured: usize,
    pub total_keyframes: usize,
    pub slots: Vec<ParamSlotSummary>,
    pub elapsed_ms: f64,
}

/// Validate a `PostParams` JSON file without launching GPU or ffmpeg.
pub fn validate_params_file(path: &Path) -> Result<ParamsValidationReport> {
    let started = Instant::now();
    let path_str = path.display().to_string();
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read params file {path_str}"))?;
    let root: Value =
        serde_json::from_str(&raw).with_context(|| format!("{path_str}: invalid JSON params"))?;
    let obj = root
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("{path_str}: root JSON must be an object"))?;
    let parsed = PostParams::parse_json(&raw, &path_str)?;

    let mut slots = Vec::new();
    let mut total_keyframes = 0usize;
    for (slot_idx, track) in parsed.slots.iter().enumerate() {
        let name = format!("params{slot_idx}");
        if !obj.contains_key(&name) {
            continue;
        }
        let summary = match track {
            ParamTrack::Static(_) => ParamSlotSummary {
                slot: name,
                mode: "static",
                keyframe_count: 0,
                easing: None,
            },
            ParamTrack::Animated {
                default_easing,
                keyframes,
                ..
            } => {
                total_keyframes += keyframes.len();
                ParamSlotSummary {
                    slot: name,
                    mode: "animated",
                    keyframe_count: keyframes.len(),
                    easing: Some(default_easing.as_str()),
                }
            }
        };
        slots.push(summary);
    }

    Ok(ParamsValidationReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        params: path_str,
        slots_configured: slots.len(),
        total_keyframes,
        slots,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_static_and_keyframed_tracks() {
        let json = r#"{
            "params0": 1.5,
            "params1": [0.2, 0.8],
            "params2": {
                "easing": "linear",
                "keyframes": [
                    { "frame": 24, "value": [1.0, 2.0, 3.0, 4.0] },
                    { "frame": 0, "value": [0.0, 0.0, 0.0, 0.0] }
                ]
            },
            "params3": {
                "keyframes": [
                    { "time": 0.0, "value": 0.0, "easing": "step" },
                    { "time": 1.0, "value": 10.0 }
                ]
            },
            "params4": {
                "easing": "smoothstep",
                "keyframes": [
                    { "time": 0.0, "value": 0.0 },
                    { "time": 1.0, "value": 1.0 }
                ]
            }
        }"#;
        let p = PostParams::parse_json(json, "test.json").unwrap();
        let e0 = p.eval(0, 0.0, 24.0);
        assert_eq!(e0[0], [1.5, 0.0, 0.0, 0.0]);
        assert_eq!(e0[1], [0.2, 0.8, 0.0, 0.0]);
        assert_eq!(e0[2], [0.0, 0.0, 0.0, 0.0]);

        let e_mid = p.eval(12, 0.5, 24.0);
        assert!((e_mid[2][0] - 0.5).abs() < 1e-5);
        assert!((e_mid[2][3] - 2.0).abs() < 1e-5);
        assert_eq!(e_mid[3][0], 0.0, "step easing holds start value");
        assert!((e_mid[4][0] - 0.5).abs() < 1e-5);

        let e_q = p.eval(6, 0.25, 24.0);
        // smoothstep(0, 1, 0.25) = 0.15625
        assert!((e_q[4][0] - 0.15625).abs() < 1e-5);

        let e_after = p.eval(48, 2.0, 24.0);
        assert_eq!(
            e_after[2],
            [1.0, 2.0, 3.0, 4.0],
            "clamps after last keyframe"
        );
        assert_eq!(e_after[3][0], 10.0);
    }

    #[test]
    fn merge_json_overrides_only_specified_slots() {
        let mut p = PostParams::parse_json(
            r#"{"params0": [1, 2, 3, 4], "params1": [5, 6]}"#,
            "base.json",
        )
        .unwrap();
        p.merge_json(r#"{"params0": 9.0}"#, "override.json")
            .unwrap();
        let e = p.eval(0, 0.0, 24.0);
        assert_eq!(e[0], [9.0, 0.0, 0.0, 0.0]);
        assert_eq!(e[1], [5.0, 6.0, 0.0, 0.0]);
    }

    #[test]
    fn bake_handles_mixed_time_and_frame_keyframes_out_of_order() {
        let json = r#"{
            "params0": {
                "easing": "linear",
                "keyframes": [
                    { "frame": 48, "value": 4.0 },
                    { "time": 1.0, "value": 2.0 },
                    { "frame": 0, "value": 0.0 }
                ]
            }
        }"#;
        let mut p = PostParams::parse_json(json, "mixed.json").unwrap();
        p.bake(24.0);
        assert!((p.eval(0, 0.0, 24.0)[0][0] - 0.0).abs() < 1e-5);
        assert!((p.eval(12, 0.5, 24.0)[0][0] - 1.0).abs() < 1e-5);
        assert!((p.eval(24, 1.0, 24.0)[0][0] - 2.0).abs() < 1e-5);
        assert!((p.eval(36, 1.5, 24.0)[0][0] - 3.0).abs() < 1e-5);
        assert!((p.eval(48, 2.0, 24.0)[0][0] - 4.0).abs() < 1e-5);
    }

    #[test]
    fn rejects_invalid_params_json() {
        assert!(PostParams::parse_json(r#"{"bogus": 1}"#, "p.json").is_err());
        assert!(PostParams::parse_json(r#"{"params0": [1,2,3,4,5]}"#, "p.json").is_err());
        assert!(PostParams::parse_json(r#"{"params0": {"keyframes": []}}"#, "p.json").is_err());
        assert!(
            PostParams::parse_json(
                r#"{"params0": {"keyframes": [{"time": 0.0, "frame": 0, "value": 1.0}]}}"#,
                "p.json"
            )
            .is_err()
        );
    }
}
