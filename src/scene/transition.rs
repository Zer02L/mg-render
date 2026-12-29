//! Declarative shot transition specifications and RGBA frame blending helpers.

use anyhow::{Result, bail};
use serde::Serialize;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    #[default]
    Crossfade,
    Wipe,
    DipBlack,
    Wgsl,
}

impl TransitionKind {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "crossfade" | "fade" | "dissolve" => Ok(Self::Crossfade),
            "wipe" => Ok(Self::Wipe),
            "dip_black" | "dip" | "dip-black" => Ok(Self::DipBlack),
            "wgsl" | "shader" => Ok(Self::Wgsl),
            other => bail!(
                "invalid transition type {other:?}; expected \"crossfade\", \"wipe\", \"dip_black\", or \"wgsl\""
            ),
        }
    }

    #[allow(
        dead_code,
        reason = "variant/field retained across GPU and CPU transition paths"
    )]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Crossfade => "crossfade",
            Self::Wipe => "wipe",
            Self::DipBlack => "dip_black",
            Self::Wgsl => "wgsl",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct TransitionSpec {
    pub kind: TransitionKind,
    pub frames: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shader: Option<String>,
}

/// Blend outgoing frame `a` (previous shot) and incoming frame `b` (current shot) at `t` in `[0, 1]`.
pub fn blend_transition_rgba(
    kind: TransitionKind,
    a: &[u8],
    b: &[u8],
    width: u32,
    height: u32,
    t: f32,
) -> Vec<u8> {
    let u = t.clamp(0.0, 1.0);
    let len = (width as usize) * (height as usize) * 4;
    let mut out = vec![0u8; len];
    match kind {
        TransitionKind::Crossfade | TransitionKind::Wgsl => {
            let s = u * u * (3.0 - 2.0 * u); // smoothstep
            let inv = 1.0 - s;
            for i in 0..len {
                out[i] = (a[i] as f32 * inv + b[i] as f32 * s + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
        TransitionKind::DipBlack => {
            if u < 0.5 {
                let k = (1.0 - u * 2.0).clamp(0.0, 1.0);
                for (d, s) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(a[..len].as_chunks::<4>().0.iter())
                {
                    d[0] = (s[0] as f32 * k + 0.5) as u8;
                    d[1] = (s[1] as f32 * k + 0.5) as u8;
                    d[2] = (s[2] as f32 * k + 0.5) as u8;
                    d[3] = 255;
                }
            } else {
                let k = ((u - 0.5) * 2.0).clamp(0.0, 1.0);
                for (d, s) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(b[..len].as_chunks::<4>().0.iter())
                {
                    d[0] = (s[0] as f32 * k + 0.5) as u8;
                    d[1] = (s[1] as f32 * k + 0.5) as u8;
                    d[2] = (s[2] as f32 * k + 0.5) as u8;
                    d[3] = 255;
                }
            }
        }
        TransitionKind::Wipe => {
            let split = (width as f32 * u).round() as u32;
            let row_bytes = width as usize * 4;
            let split_bytes = (split.min(width) as usize) * 4;
            for y in 0..height as usize {
                let ro = y * row_bytes;
                out[ro..ro + split_bytes].copy_from_slice(&b[ro..ro + split_bytes]);
                out[ro + split_bytes..ro + row_bytes]
                    .copy_from_slice(&a[ro + split_bytes..ro + row_bytes]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blends_crossfade_wipe_and_dip_black() {
        let a = vec![200u8, 0, 0, 255, 200, 0, 0, 255];
        let b = vec![0u8, 0, 200, 255, 0, 0, 200, 255];
        let cf = blend_transition_rgba(TransitionKind::Crossfade, &a, &b, 2, 1, 0.5);
        assert_eq!(cf[0], 100);
        assert_eq!(cf[2], 100);

        let dip = blend_transition_rgba(TransitionKind::DipBlack, &a, &b, 2, 1, 0.5);
        assert_eq!(dip[0], 0);
        assert_eq!(dip[2], 0);

        let wipe = blend_transition_rgba(TransitionKind::Wipe, &a, &b, 2, 1, 0.5);
        assert_eq!(wipe[2], 200); // left pixel = incoming B
        assert_eq!(wipe[4], 200); // right pixel = outgoing A
    }
}
