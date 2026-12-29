use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use std::path::Path;

pub const MAX_LUT_BYTES: u64 = 16 * 1024 * 1024;
const PROMOTED_1D_SIZE: usize = 33;

/// Input color space expected by a `.cube` LUT (`srgb` matches most Rec.709/video LUT packs).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum LutSpace {
    #[default]
    Srgb,
    Linear,
}

/// Parsed 3D LUT stored in Adobe `.cube` order (`R` fastest, `G` middle, `B` slowest),
/// matching `wgpu` 3D texture memory layout `(x=R, y=G, z=B)`.
#[derive(Clone, Debug)]
pub struct CubeLut {
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "CPU LUT reference helper used in unit tests")
    )]
    pub title: Option<String>,
    pub size: u32,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    pub data_rgba8: Vec<u8>,
}

fn parse_vec3(parts: &[&str], line_no: usize, name: &str, key: &str) -> Result<[f32; 3]> {
    if parts.len() != 3 {
        bail!("{name}:{line_no}: {key} expects exactly 3 floats");
    }
    let mut out = [0.0_f32; 3];
    for (i, s) in parts.iter().enumerate() {
        let v: f32 = s
            .parse()
            .with_context(|| format!("{name}:{line_no}: invalid float {s:?}"))?;
        if !v.is_finite() {
            bail!("{name}:{line_no}: non-finite value {s:?}");
        }
        out[i] = v;
    }
    Ok(out)
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn sample_1d(table: &[[f32; 3]], channel: usize, t: f32) -> f32 {
    let last = (table.len() - 1) as f32;
    let pos = (t.clamp(0.0, 1.0) * last).clamp(0.0, last);
    let i0 = pos.floor() as usize;
    let i1 = (i0 + 1).min(table.len() - 1);
    let frac = pos - i0 as f32;
    table[i0][channel] + (table[i1][channel] - table[i0][channel]) * frac
}

impl CubeLut {
    pub fn load_file(path: &Path) -> Result<Self> {
        let path_str = path.display().to_string();
        let meta = std::fs::metadata(path)
            .with_context(|| format!("failed to stat LUT file {path_str}"))?;
        if !meta.is_file() {
            bail!("{path_str}: LUT path is not a regular file");
        }
        if meta.len() > MAX_LUT_BYTES {
            bail!(
                "{path_str}: LUT file size ({} B) exceeds MAX_LUT_BYTES ({MAX_LUT_BYTES})",
                meta.len()
            );
        }
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read LUT file {path_str}"))?;
        Self::parse(&raw, &path_str)
    }

    pub fn parse(src: &str, name: &str) -> Result<Self> {
        let mut title: Option<String> = None;
        let mut size_3d: Option<usize> = None;
        let mut size_1d: Option<usize> = None;
        let mut domain_min = [0.0_f32; 3];
        let mut domain_max = [1.0_f32; 3];
        let mut entries: Vec<[f32; 3]> = Vec::new();

        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let stripped = raw_line.split('#').next().unwrap_or("").trim();
            if stripped.is_empty() {
                continue;
            }
            let mut toks = stripped.split_whitespace();
            let first = toks.next().unwrap_or("");
            match first {
                "TITLE" => {
                    let rest = stripped["TITLE".len()..].trim();
                    let unquoted = rest.trim_matches('"').trim();
                    if !unquoted.is_empty() {
                        title = Some(unquoted.to_string());
                    }
                }
                "LUT_3D_SIZE" => {
                    if size_1d.is_some() || size_3d.is_some() {
                        bail!("{name}:{line_no}: duplicate or conflicting LUT size declaration");
                    }
                    let s = toks
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("{name}:{line_no}: missing LUT_3D_SIZE"))?;
                    if toks.next().is_some() {
                        bail!("{name}:{line_no}: LUT_3D_SIZE expects a single integer");
                    }
                    let n: usize = s
                        .parse()
                        .with_context(|| format!("{name}:{line_no}: invalid LUT_3D_SIZE {s:?}"))?;
                    if !(2..=65).contains(&n) {
                        bail!("{name}:{line_no}: LUT_3D_SIZE must be in 2..=65 (got {n})");
                    }
                    size_3d = Some(n);
                    entries.reserve(n * n * n);
                }
                "LUT_1D_SIZE" => {
                    if size_1d.is_some() || size_3d.is_some() {
                        bail!("{name}:{line_no}: duplicate or conflicting LUT size declaration");
                    }
                    let s = toks
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("{name}:{line_no}: missing LUT_1D_SIZE"))?;
                    if toks.next().is_some() {
                        bail!("{name}:{line_no}: LUT_1D_SIZE expects a single integer");
                    }
                    let n: usize = s
                        .parse()
                        .with_context(|| format!("{name}:{line_no}: invalid LUT_1D_SIZE {s:?}"))?;
                    if !(2..=4096).contains(&n) {
                        bail!("{name}:{line_no}: LUT_1D_SIZE must be in 2..=4096 (got {n})");
                    }
                    size_1d = Some(n);
                    entries.reserve(n);
                }
                "DOMAIN_MIN" => {
                    let rest: Vec<&str> = toks.collect();
                    domain_min = parse_vec3(&rest, line_no, name, "DOMAIN_MIN")?;
                }
                "DOMAIN_MAX" => {
                    let rest: Vec<&str> = toks.collect();
                    domain_max = parse_vec3(&rest, line_no, name, "DOMAIN_MAX")?;
                }
                "LUT_1D_INPUT_RANGE" => {
                    let rest: Vec<&str> = toks.collect();
                    if rest.len() != 2 {
                        bail!("{name}:{line_no}: LUT_1D_INPUT_RANGE expects 2 floats");
                    }
                    let lo: f32 = rest[0].parse().with_context(|| {
                        format!("{name}:{line_no}: invalid float {:?}", rest[0])
                    })?;
                    let hi: f32 = rest[1].parse().with_context(|| {
                        format!("{name}:{line_no}: invalid float {:?}", rest[1])
                    })?;
                    if !lo.is_finite() || !hi.is_finite() {
                        bail!("{name}:{line_no}: non-finite LUT_1D_INPUT_RANGE");
                    }
                    domain_min = [lo, lo, lo];
                    domain_max = [hi, hi, hi];
                }
                _ => {
                    let mut all = vec![first];
                    all.extend(toks);
                    if all.len() != 3 {
                        bail!(
                            "{name}:{line_no}: expected RGB triple or known .cube directive (got {stripped:?})"
                        );
                    }
                    entries.push(parse_vec3(&all, line_no, name, "RGB entry")?);
                }
            }
        }

        for i in 0..3 {
            if domain_max[i] <= domain_min[i] {
                bail!(
                    "{name}: DOMAIN_MAX[{i}] ({}) must be > DOMAIN_MIN[{i}] ({})",
                    domain_max[i],
                    domain_min[i]
                );
            }
        }

        match (size_3d, size_1d) {
            (Some(n), None) => {
                let expected = n * n * n;
                if entries.len() != expected {
                    bail!(
                        "{name}: expected {expected} RGB entries for LUT_3D_SIZE {n}, got {}",
                        entries.len()
                    );
                }
                let mut data_rgba8 = Vec::with_capacity(expected * 4);
                for rgb in entries {
                    data_rgba8.extend_from_slice(&[
                        to_u8(rgb[0]),
                        to_u8(rgb[1]),
                        to_u8(rgb[2]),
                        255,
                    ]);
                }
                Ok(Self {
                    title,
                    size: n as u32,
                    domain_min,
                    domain_max,
                    data_rgba8,
                })
            }
            (None, Some(n)) => {
                if entries.len() != n {
                    bail!(
                        "{name}: expected {n} RGB entries for LUT_1D_SIZE {n}, got {}",
                        entries.len()
                    );
                }
                // Promote 1D LUT cleanly to a 33x33x33 3D LUT so GPU sampling stays uniform.
                let s = PROMOTED_1D_SIZE;
                let mut data_rgba8 = Vec::with_capacity(s * s * s * 4);
                let denom = (s - 1) as f32;
                for bi in 0..s {
                    let b = sample_1d(&entries, 2, bi as f32 / denom);
                    for gi in 0..s {
                        let g = sample_1d(&entries, 1, gi as f32 / denom);
                        for ri in 0..s {
                            let r = sample_1d(&entries, 0, ri as f32 / denom);
                            data_rgba8.extend_from_slice(&[to_u8(r), to_u8(g), to_u8(b), 255]);
                        }
                    }
                }
                Ok(Self {
                    title,
                    size: s as u32,
                    domain_min,
                    domain_max,
                    data_rgba8,
                })
            }
            (None, None) => bail!("{name}: missing required LUT_3D_SIZE or LUT_1D_SIZE directive"),
            (Some(_), Some(_)) => bail!("{name}: cannot specify both LUT_3D_SIZE and LUT_1D_SIZE"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_3d_rb_swap_preserving_axis_order() {
        let mut s = String::from("TITLE \"RB Swap\"\n# comment\nLUT_3D_SIZE 2\n");
        for bi in 0..2 {
            for gi in 0..2 {
                for ri in 0..2 {
                    let (r, g, b) = (ri as f32, gi as f32, bi as f32);
                    // Swap R <-> B.
                    s.push_str(&format!("{b:.1} {g:.1} {r:.1}\n"));
                }
            }
        }
        let lut = CubeLut::parse(&s, "swap.cube").unwrap();
        assert_eq!(lut.title.as_deref(), Some("RB Swap"));
        assert_eq!(lut.size, 2);
        assert_eq!(lut.data_rgba8.len(), 2 * 2 * 2 * 4);
        // (x=1, y=0, z=0) -> index 1 -> original red -> swapped to blue (0, 0, 255, 255).
        assert_eq!(&lut.data_rgba8[4..8], &[0, 0, 255, 255]);
        // (x=0, y=0, z=1) -> index 4 -> original blue -> swapped to red (255, 0, 0, 255).
        assert_eq!(&lut.data_rgba8[16..20], &[255, 0, 0, 255]);
    }

    #[test]
    fn promotes_1d_invert_lut_to_33_cubed() {
        let s = "LUT_1D_SIZE 2\n1.0 1.0 1.0\n0.0 0.0 0.0\n";
        let lut = CubeLut::parse(s, "inv.cube").unwrap();
        assert_eq!(lut.size, 33);
        assert_eq!(lut.data_rgba8.len(), 33 * 33 * 33 * 4);
        // (0,0,0) -> (255,255,255,255)
        assert_eq!(&lut.data_rgba8[0..4], &[255, 255, 255, 255]);
        // (32,32,32) -> (0,0,0,255)
        let last = lut.data_rgba8.len() - 4;
        assert_eq!(&lut.data_rgba8[last..], &[0, 0, 0, 255]);
    }

    #[test]
    fn parses_custom_domain_and_rejects_malformed() {
        let ok = "\
LUT_3D_SIZE 2
DOMAIN_MIN 0.1 0.1 0.1
DOMAIN_MAX 0.9 0.9 0.9
0 0 0
1 0 0
0 1 0
1 1 0
0 0 1
1 0 1
0 1 1
1 1 1
";
        let lut = CubeLut::parse(ok, "dom.cube").unwrap();
        assert_eq!(lut.domain_min, [0.1, 0.1, 0.1]);
        assert_eq!(lut.domain_max, [0.9, 0.9, 0.9]);

        assert!(CubeLut::parse("LUT_3D_SIZE 2\n0 0 0\n", "trunc.cube").is_err());
        assert!(CubeLut::parse("0 0 0\n", "nosize.cube").is_err());
        assert!(CubeLut::parse("LUT_3D_SIZE 1\n0 0 0\n", "small.cube").is_err());
        assert!(CubeLut::parse("LUT_3D_SIZE 66\n", "huge.cube").is_err());
        assert!(
            CubeLut::parse("LUT_3D_SIZE 2\nLUT_1D_SIZE 2\n0 0 0\n1 1 1\n", "both.cube").is_err()
        );
        assert!(
            CubeLut::parse(
                "LUT_3D_SIZE 2\nDOMAIN_MIN 0.8 0 0\nDOMAIN_MAX 0.2 1 1\n",
                "baddom.cube"
            )
            .is_err()
        );
    }
}
