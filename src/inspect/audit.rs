use serde::Serialize;
use std::collections::HashMap;

const MAX_AUDIT_EDGE: usize = 128;
const MAX_BLACK_SAMPLE: usize = 16;

#[derive(Clone, Debug, Serialize)]
pub struct ReviewFlag {
    pub shot: usize,
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<usize>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShotTemporalAudit {
    pub shot: usize,
    pub name: String,
    pub first_frame: usize,
    pub frame_count: usize,
    pub mean_luma: f64,
    pub min_luma: f64,
    pub max_luma: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cut_delta: Option<f64>,
    pub median_delta: f64,
    pub max_delta: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_delta_frame: Option<usize>,
    pub black_frame_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub black_frames_sample: Vec<usize>,
    pub max_held_run: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_start_frame: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TemporalAuditReport {
    pub sample_grid: [usize; 2],
    pub total_frames: usize,
    pub shots: Vec<ShotTemporalAudit>,
    pub review_flags: Vec<ReviewFlag>,
}

struct ActiveShot {
    shot: usize,
    name: String,
    first_frame: usize,
    frame_count: usize,
    sum_mean_luma: f64,
    min_luma: f64,
    max_luma: f64,
    cut_delta: Option<f64>,
    deltas: Vec<(usize, f64)>,
    black_frame_count: usize,
    black_frames_sample: Vec<usize>,
    cur_held_run: usize,
    cur_held_start: Option<usize>,
    max_held_run: usize,
    held_start_frame: Option<usize>,
}

impl ActiveShot {
    fn new(shot: usize, name: String, first_frame: usize, cut_delta: Option<f64>) -> Self {
        Self {
            shot,
            name,
            first_frame,
            frame_count: 0,
            sum_mean_luma: 0.0,
            min_luma: f64::INFINITY,
            max_luma: f64::NEG_INFINITY,
            cut_delta,
            deltas: Vec::new(),
            black_frame_count: 0,
            black_frames_sample: Vec::new(),
            cur_held_run: 0,
            cur_held_start: None,
            max_held_run: 0,
            held_start_frame: None,
        }
    }

    fn finalize(self) -> ShotTemporalAudit {
        let mean_luma = if self.frame_count > 0 {
            self.sum_mean_luma / self.frame_count as f64
        } else {
            0.0
        };
        let min_luma = if self.min_luma.is_finite() {
            self.min_luma
        } else {
            0.0
        };
        let max_luma = if self.max_luma.is_finite() {
            self.max_luma
        } else {
            0.0
        };

        let mut max_delta = 0.0_f64;
        let mut max_delta_frame = None;
        for &(f, d) in &self.deltas {
            if max_delta_frame.is_none() || d > max_delta {
                max_delta = d;
                max_delta_frame = Some(f);
            }
        }

        let median_delta = if self.deltas.is_empty() {
            0.0
        } else {
            let mut vals: Vec<f64> = self.deltas.iter().map(|&(_, d)| d).collect();
            vals.sort_by(f64::total_cmp);
            let mid = vals.len() / 2;
            if vals.len() % 2 == 1 {
                vals[mid]
            } else {
                0.5 * (vals[mid - 1] + vals[mid])
            }
        };

        ShotTemporalAudit {
            shot: self.shot,
            name: self.name,
            first_frame: self.first_frame,
            frame_count: self.frame_count,
            mean_luma: round3(mean_luma),
            min_luma: round3(min_luma),
            max_luma: round3(max_luma),
            cut_delta: self.cut_delta.map(round3),
            median_delta: round3(median_delta),
            max_delta: round3(max_delta),
            max_delta_frame,
            black_frame_count: self.black_frame_count,
            black_frames_sample: self.black_frames_sample,
            max_held_run: self.max_held_run,
            held_start_frame: self.held_start_frame,
        }
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Lightweight streaming temporal frame auditor operating on an aspect-preserving
/// subsampled luma grid (max edge 128 px).
pub struct TemporalAuditor {
    width: usize,
    height: usize,
    sample_w: usize,
    sample_h: usize,
    xs_px: Vec<usize>,
    ys_row: Vec<usize>,
    curr_luma: Vec<u8>,
    prev_luma: Vec<u8>,
    has_prev: bool,
    prev_frame_idx: usize,
    total_frames: usize,
    shot_names: HashMap<usize, String>,
    opening_luma: Option<(usize, usize, f64, u8)>,
    active: Option<ActiveShot>,
    completed_shots: Vec<ShotTemporalAudit>,
}

impl TemporalAuditor {
    pub fn new(width: u32, height: u32, shot_names: HashMap<usize, String>) -> Self {
        let w = width.max(1) as usize;
        let h = height.max(1) as usize;
        let (sample_w, sample_h) = if w >= h {
            let sw = w.min(MAX_AUDIT_EDGE);
            let sh = ((h as f64) * (sw as f64) / (w as f64))
                .round()
                .clamp(1.0, MAX_AUDIT_EDGE as f64) as usize;
            (sw, sh)
        } else {
            let sh = h.min(MAX_AUDIT_EDGE);
            let sw = ((w as f64) * (sh as f64) / (h as f64))
                .round()
                .clamp(1.0, MAX_AUDIT_EDGE as f64) as usize;
            (sw, sh)
        };

        let xs_px: Vec<usize> = (0..sample_w)
            .map(|col| ((col * 2 + 1) * w / (2 * sample_w)).min(w - 1))
            .collect();
        let ys_row: Vec<usize> = (0..sample_h)
            .map(|row| ((row * 2 + 1) * h / (2 * sample_h)).min(h - 1))
            .collect();
        let n = sample_w * sample_h;

        Self {
            width: w,
            height: h,
            sample_w,
            sample_h,
            xs_px,
            ys_row,
            curr_luma: vec![0u8; n],
            prev_luma: vec![0u8; n],
            has_prev: false,
            prev_frame_idx: 0,
            total_frames: 0,
            shot_names,
            opening_luma: None,
            active: None,
            completed_shots: Vec::new(),
        }
    }

    fn shot_name(&self, shot_num: usize) -> String {
        self.shot_names
            .get(&shot_num)
            .cloned()
            .unwrap_or_else(|| format!("shot-{shot_num:02}"))
    }

    pub fn capture(&mut self, frame_idx: usize, shot_num: usize, rgba: &[u8]) {
        if rgba.len() < self.width * self.height * 4 {
            return;
        }
        let mut sum_luma: u64 = 0;
        let mut frame_max_luma: u8 = 0;
        let mut dst = 0usize;
        for &row in &self.ys_row {
            let row_off = row * self.width * 4;
            for &col in &self.xs_px {
                let off = row_off + col * 4;
                let r = rgba[off] as u32;
                let g = rgba[off + 1] as u32;
                let b = rgba[off + 2] as u32;
                let y = ((54 * r + 183 * g + 19 * b) >> 8) as u8;
                self.curr_luma[dst] = y;
                sum_luma += y as u64;
                if y > frame_max_luma {
                    frame_max_luma = y;
                }
                dst += 1;
            }
        }
        self.record_frame_stats(frame_idx, shot_num, sum_luma, frame_max_luma);
    }

    pub fn capture_nv12(&mut self, frame_idx: usize, shot_num: usize, nv12: &[u8]) {
        if nv12.len() < self.width * self.height {
            return;
        }
        let mut sum_luma: u64 = 0;
        let mut frame_max_luma: u8 = 0;
        let mut dst = 0usize;
        for &row in &self.ys_row {
            let row_off = row * self.width;
            for &col in &self.xs_px {
                let y_tv = nv12[row_off + col];
                let y = (((y_tv.saturating_sub(16) as u32) * 255 + 109) / 219).min(255) as u8;
                self.curr_luma[dst] = y;
                sum_luma += y as u64;
                if y > frame_max_luma {
                    frame_max_luma = y;
                }
                dst += 1;
            }
        }
        self.record_frame_stats(frame_idx, shot_num, sum_luma, frame_max_luma);
    }

    fn record_frame_stats(
        &mut self,
        frame_idx: usize,
        shot_num: usize,
        sum_luma: u64,
        frame_max_luma: u8,
    ) {
        let n = self.sample_w * self.sample_h;
        let frame_mean = sum_luma as f64 / n as f64;
        let mad = if self.has_prev {
            let diff_sum: u64 = self
                .curr_luma
                .iter()
                .zip(self.prev_luma.iter())
                .map(|(&a, &b)| a.abs_diff(b) as u64)
                .sum();
            Some(diff_sum as f64 / n as f64)
        } else {
            None
        };

        if self.opening_luma.is_none() {
            self.opening_luma = Some((frame_idx, shot_num, frame_mean, frame_max_luma));
        }

        let switching_shot = self.active.as_ref().is_some_and(|act| act.shot != shot_num);
        if switching_shot && let Some(prev_act) = self.active.take() {
            self.completed_shots.push(prev_act.finalize());
        }

        if self.active.is_none() {
            let name = self.shot_name(shot_num);
            let cut_delta = if switching_shot { mad } else { None };
            self.active = Some(ActiveShot::new(shot_num, name, frame_idx, cut_delta));
        } else if let (Some(act), Some(d)) = (self.active.as_mut(), mad) {
            act.deltas.push((frame_idx, d));
            if d < 0.05 {
                if act.cur_held_run == 0 {
                    act.cur_held_start = Some(self.prev_frame_idx);
                }
                act.cur_held_run += 1;
                if act.cur_held_run > act.max_held_run {
                    act.max_held_run = act.cur_held_run;
                    act.held_start_frame = act.cur_held_start;
                }
            } else {
                act.cur_held_run = 0;
                act.cur_held_start = None;
            }
        }

        if let Some(act) = self.active.as_mut() {
            act.frame_count += 1;
            act.sum_mean_luma += frame_mean;
            if frame_mean < act.min_luma {
                act.min_luma = frame_mean;
            }
            if frame_mean > act.max_luma {
                act.max_luma = frame_mean;
            }
            if frame_max_luma < 6 {
                act.black_frame_count += 1;
                if act.black_frames_sample.len() < MAX_BLACK_SAMPLE {
                    act.black_frames_sample.push(frame_idx);
                }
            }
        }

        std::mem::swap(&mut self.curr_luma, &mut self.prev_luma);
        self.has_prev = true;
        self.prev_frame_idx = frame_idx;
        self.total_frames += 1;
    }

    pub fn finish(mut self) -> Option<TemporalAuditReport> {
        if let Some(act) = self.active.take() {
            self.completed_shots.push(act.finalize());
        }
        if self.total_frames == 0 {
            return None;
        }

        let mut review_flags = Vec::new();
        if let Some((f0, shot0, mean0, max0)) = self.opening_luma
            && mean0 < 4.0
            && max0 >= 6
        {
            review_flags.push(ReviewFlag {
                shot: shot0,
                name: self.shot_name(shot0),
                kind: "dark_opening".to_string(),
                frame: Some(f0),
                message: format!("dark opening frame (mean luma {mean0:.2})"),
            });
        }

        for s in &self.completed_shots {
            if s.black_frame_count > 0 {
                let first = s.black_frames_sample.first().copied();
                review_flags.push(ReviewFlag {
                    shot: s.shot,
                    name: s.name.clone(),
                    kind: "black_frame".to_string(),
                    frame: first,
                    message: format!(
                        "{} near-black frame(s) (first at f{})",
                        s.black_frame_count,
                        first.unwrap_or(s.first_frame)
                    ),
                });
            }
            if s.frame_count >= 6 && s.max_held_run >= 4 {
                review_flags.push(ReviewFlag {
                    shot: s.shot,
                    name: s.name.clone(),
                    kind: "held_frames".to_string(),
                    frame: s.held_start_frame,
                    message: format!(
                        "{} consecutive near-identical frames starting at f{}",
                        s.max_held_run + 1,
                        s.held_start_frame.unwrap_or(s.first_frame)
                    ),
                });
            }
            if s.frame_count >= 4 && s.max_delta > (s.median_delta * 9.0).max(19.0) {
                review_flags.push(ReviewFlag {
                    shot: s.shot,
                    name: s.name.clone(),
                    kind: "motion_spike".to_string(),
                    frame: s.max_delta_frame,
                    message: format!(
                        "motion spike delta {:.2} vs median {:.2}",
                        s.max_delta, s.median_delta
                    ),
                });
            }
            if let Some(cd) = s.cut_delta
                && cd < 1.5
            {
                review_flags.push(ReviewFlag {
                    shot: s.shot,
                    name: s.name.clone(),
                    kind: "weak_cut".to_string(),
                    frame: Some(s.first_frame),
                    message: format!("weak cut boundary (delta {cd:.2} across shot change)"),
                });
            }
        }

        Some(TemporalAuditReport {
            sample_grid: [self.sample_w, self.sample_h],
            total_frames: self.total_frames,
            shots: self.completed_shots,
            review_flags,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(w: u32, h: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut buf = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&[r, g, b, 255]);
        }
        buf
    }

    fn shot_names() -> HashMap<usize, String> {
        HashMap::from([(1, "s01".to_string()), (2, "s02".to_string())])
    }

    #[test]
    fn smooth_motion_emits_no_flags() {
        let mut aud = TemporalAuditor::new(64, 36, shot_names());
        for f in 0..10 {
            let v = (40 + f * 8) as u8;
            aud.capture(f, 1, &solid_rgba(64, 36, v, v, v));
        }
        for f in 10..20 {
            let v = (200 - (f - 10) * 6) as u8;
            aud.capture(f, 2, &solid_rgba(64, 36, v, v, v));
        }
        let rep = aud.finish().unwrap();
        assert_eq!(rep.sample_grid, [64, 36]);
        assert_eq!(rep.total_frames, 20);
        assert_eq!(rep.shots.len(), 2);
        assert!(
            rep.review_flags.is_empty(),
            "unexpected flags: {:?}",
            rep.review_flags
        );
    }

    #[test]
    fn detects_black_held_spike_and_weak_cut() {
        let mut aud = TemporalAuditor::new(32, 18, shot_names());
        aud.capture(0, 1, &solid_rgba(32, 18, 60, 60, 60));
        aud.capture(1, 1, &solid_rgba(32, 18, 0, 0, 0));
        for f in 2..=7 {
            aud.capture(f, 1, &solid_rgba(32, 18, 80, 80, 80));
        }
        aud.capture(8, 1, &solid_rgba(32, 18, 220, 220, 220));
        // Weak cut: identical frame across shot boundary 1 -> 2.
        for f in 9..13 {
            aud.capture(f, 2, &solid_rgba(32, 18, 220, 220, 220));
        }
        let rep = aud.finish().unwrap();
        let kinds: Vec<&str> = rep.review_flags.iter().map(|f| f.kind.as_str()).collect();
        assert!(kinds.contains(&"black_frame"), "flags: {kinds:?}");
        assert!(kinds.contains(&"held_frames"), "flags: {kinds:?}");
        assert!(kinds.contains(&"motion_spike"), "flags: {kinds:?}");
        assert!(kinds.contains(&"weak_cut"), "flags: {kinds:?}");
    }

    #[test]
    fn detects_dark_opening_without_duplicating_pure_black() {
        let mut aud = TemporalAuditor::new(32, 18, shot_names());
        let mut buf = solid_rgba(32, 18, 2, 2, 2);
        buf[0] = 30;
        buf[1] = 30;
        buf[2] = 30;
        aud.capture(0, 1, &buf);
        for f in 1..6 {
            let v = (40 + f * 10) as u8;
            aud.capture(f, 1, &solid_rgba(32, 18, v, v, v));
        }
        let rep = aud.finish().unwrap();
        let kinds: Vec<&str> = rep.review_flags.iter().map(|f| f.kind.as_str()).collect();
        assert_eq!(kinds, vec!["dark_opening"]);
    }

    #[test]
    fn aspect_preserving_sample_grid_caps_at_128() {
        let landscape = TemporalAuditor::new(1920, 1080, HashMap::new());
        assert_eq!(landscape.sample_w, 128);
        assert_eq!(landscape.sample_h, 72);

        let portrait = TemporalAuditor::new(1080, 1920, HashMap::new());
        assert_eq!(portrait.sample_w, 72);
        assert_eq!(portrait.sample_h, 128);
    }

    #[test]
    fn capture_nv12_detects_same_flags_as_rgba() {
        let nv12_solid = |w: u32, h: u32, full_y: u8| -> Vec<u8> {
            let y_len = (w * h) as usize;
            let y_tv = (16.0 + 219.0 * (full_y as f32 / 255.0))
                .round()
                .clamp(0.0, 255.0) as u8;
            let mut buf = vec![y_tv; y_len + y_len / 2];
            buf[y_len..].fill(128);
            buf
        };
        let mut aud = TemporalAuditor::new(32, 18, shot_names());
        aud.capture_nv12(0, 1, &nv12_solid(32, 18, 60));
        aud.capture_nv12(1, 1, &nv12_solid(32, 18, 0));
        for f in 2..=7 {
            aud.capture_nv12(f, 1, &nv12_solid(32, 18, 80));
        }
        aud.capture_nv12(8, 1, &nv12_solid(32, 18, 220));
        for f in 9..13 {
            aud.capture_nv12(f, 2, &nv12_solid(32, 18, 220));
        }
        let rep = aud.finish().unwrap();
        let kinds: Vec<&str> = rep.review_flags.iter().map(|f| f.kind.as_str()).collect();
        assert!(kinds.contains(&"black_frame"), "flags: {kinds:?}");
        assert!(kinds.contains(&"held_frames"), "flags: {kinds:?}");
        assert!(kinds.contains(&"motion_spike"), "flags: {kinds:?}");
        assert!(kinds.contains(&"weak_cut"), "flags: {kinds:?}");
    }
}
