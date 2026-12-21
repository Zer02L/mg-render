use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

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
    value: [f32; 4],
    easing: Option<Easing>,
}

#[derive(Clone, Debug)]
enum ParamTrack {
    Static([f32; 4]),
    Animated {
        default_easing: Easing,
        keyframes: Vec<Keyframe>,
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
                keyframes.push(Keyframe { at, value, easing });
            }
            Ok(ParamTrack::Animated {
                default_easing,
                keyframes,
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
        let root: Value = serde_json::from_str(json_str)
            .with_context(|| format!("{name}: invalid JSON params"))?;
        let obj = root
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("{name}: root JSON must be an object"))?;
        let mut slots: [ParamTrack; 8] = Default::default();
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
            slots[slot_idx] = parse_track(v, k)?;
        }
        Ok(Self { slots })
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
                } => {
                    let mut sorted: Vec<(f64, &Keyframe)> = keyframes
                        .iter()
                        .map(|kf| (kf.at.as_seconds(fps), kf))
                        .collect();
                    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

                    if time_s <= sorted[0].0 {
                        sorted[0].1.value
                    } else if let Some(last) = sorted.last()
                        && time_s >= last.0
                    {
                        last.1.value
                    } else {
                        let mut val = sorted[0].1.value;
                        for pair in sorted.windows(2) {
                            let (t0, k0) = pair[0];
                            let (t1, k1) = pair[1];
                            if time_s >= t0 && time_s <= t1 {
                                let span = t1 - t0;
                                if span <= 1e-9 {
                                    val = k1.value;
                                } else {
                                    let raw_u = ((time_s - t0) / span) as f32;
                                    let u = k0.easing.unwrap_or(*default_easing).apply(raw_u);
                                    for c in 0..4 {
                                        val[c] = k0.value[c] + (k1.value[c] - k0.value[c]) * u;
                                    }
                                }
                                break;
                            }
                        }
                        val
                    }
                }
            };
        }
        let _ = frame_idx;
        out
    }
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
