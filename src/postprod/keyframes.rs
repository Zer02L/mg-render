//! Shared 4-channel Ramer–Douglas–Peucker keyframe simplification for `PostParams` generators.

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

/// Multi-channel Ramer–Douglas–Peucker simplification using max L∞ error across all 4 channels.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_collinear_endpoints_and_corner_peaks() {
        let frames: Vec<usize> = (0..11).collect();
        let values: Vec<[f32; 4]> = frames
            .iter()
            .map(|&f| {
                let x = f as f32 / 10.0;
                let y = if f <= 5 {
                    f as f32 / 5.0
                } else {
                    (10 - f) as f32 / 5.0
                };
                [x, y, x - 0.5, 0.0]
            })
            .collect();
        let simp = simplify_keyframes_rdp(&frames, &values, 0.01);
        assert_eq!(simp.len(), 3);
        assert_eq!(simp[0].0, 0);
        assert_eq!(simp[1].0, 5);
        assert_eq!(simp[2].0, 10);
    }

    #[test]
    fn zero_epsilon_keeps_all_frames() {
        let frames = vec![0, 1, 2, 3];
        let values = vec![[0.0; 4], [0.1; 4], [0.2; 4], [0.3; 4]];
        assert_eq!(simplify_keyframes_rdp(&frames, &values, 0.0).len(), 4);
    }
}
