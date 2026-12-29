//! Pure-Rust subtitle parser for `.srt`, `.vtt`, and word-level JSON (Whisper-compatible).

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleWord {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleCue {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub words: Vec<SubtitleWord>,
}

#[derive(Clone, Debug, Default)]
pub struct SubtitleTrack {
    pub cues: Vec<SubtitleCue>,
}

impl SubtitleTrack {
    pub fn load_file(path: &Path) -> Result<Self> {
        let src = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read subtitle file {}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        match ext.as_str() {
            "srt" => parse_srt(&src),
            "vtt" => parse_vtt(&src),
            "json" => parse_word_json(&src),
            _ => {
                let trimmed = src.trim_start_matches('\u{feff}').trim_start();
                if trimmed.starts_with("WEBVTT") {
                    parse_vtt(&src)
                } else if trimmed.starts_with('{') || trimmed.starts_with('[') {
                    parse_word_json(&src)
                } else {
                    parse_srt(&src)
                }
            }
        }
    }

    pub fn cue_at(&self, time_sec: f64) -> Option<&SubtitleCue> {
        let idx = self.cues.partition_point(|c| c.end <= time_sec);
        let cue = self.cues.get(idx)?;
        if cue.start <= time_sec && time_sec < cue.end {
            Some(cue)
        } else {
            None
        }
    }

    pub fn active_word_index(cue: &SubtitleCue, time_sec: f64) -> Option<usize> {
        if cue.words.is_empty() {
            return None;
        }
        cue.words
            .iter()
            .position(|w| w.start <= time_sec && time_sec < w.end)
            .or_else(|| {
                cue.words
                    .iter()
                    .rposition(|w| w.start <= time_sec)
                    .filter(|_| time_sec < cue.end)
            })
    }
}

fn parse_timestamp(raw: &str) -> Result<f64> {
    let s = raw.trim().replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [m, s] => (0.0, m.parse::<f64>()?, s.parse::<f64>()?),
        [h, m, s] => (h.parse::<f64>()?, m.parse::<f64>()?, s.parse::<f64>()?),
        _ => bail!("invalid subtitle timestamp {raw:?}"),
    };
    if !h.is_finite() || !m.is_finite() || !sec.is_finite() {
        bail!("non-finite subtitle timestamp {raw:?}");
    }
    Ok(h * 3600.0 + m * 60.0 + sec)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn synthesize_words(start: f64, end: f64, text: &str) -> Vec<SubtitleWord> {
    let toks: Vec<&str> = text.split_whitespace().collect();
    if toks.is_empty() || end <= start {
        return Vec::new();
    }
    let total_chars: usize = toks.iter().map(|t| t.chars().count().max(1)).sum();
    let dur = end - start;
    let mut cur = start;
    let mut out = Vec::with_capacity(toks.len());
    for (i, tok) in toks.iter().enumerate() {
        let w = tok.chars().count().max(1) as f64 / total_chars as f64;
        let next = if i + 1 == toks.len() {
            end
        } else {
            cur + dur * w
        };
        out.push(SubtitleWord {
            start: cur,
            end: next,
            text: (*tok).to_string(),
        });
        cur = next;
    }
    out
}

fn parse_cue_blocks(src: &str, skip_webvtt: bool) -> Result<SubtitleTrack> {
    let clean = src.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut cues = Vec::new();
    for (bi, block) in clean.split("\n\n").enumerate() {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        if skip_webvtt
            && (bi == 0 && lines[0].starts_with("WEBVTT")
                || lines[0].starts_with("NOTE")
                || lines[0].starts_with("STYLE")
                || lines[0].starts_with("REGION"))
        {
            continue;
        }
        let Some(arrow_idx) = lines.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let timing = lines[arrow_idx];
        let mut sides = timing.split("-->");
        let start_raw = sides
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing subtitle start time in {timing:?}"))?;
        let end_part = sides
            .next()
            .ok_or_else(|| anyhow::anyhow!("missing subtitle end time in {timing:?}"))?;
        let end_raw = end_part.split_whitespace().next().unwrap_or("");
        let start = parse_timestamp(start_raw)?;
        let end = parse_timestamp(end_raw)?;
        if end <= start {
            continue;
        }
        let text_lines = &lines[arrow_idx + 1..];
        if text_lines.is_empty() {
            continue;
        }
        let text = strip_tags(&text_lines.join("\n"));
        let words = synthesize_words(start, end, &text);
        cues.push(SubtitleCue {
            start,
            end,
            text,
            words,
        });
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(SubtitleTrack { cues })
}

pub fn parse_srt(src: &str) -> Result<SubtitleTrack> {
    parse_cue_blocks(src, false)
}

pub fn parse_vtt(src: &str) -> Result<SubtitleTrack> {
    parse_cue_blocks(src, true)
}

fn json_f64(v: &Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(n) = v.get(*k).and_then(Value::as_f64) {
            return Some(n);
        }
    }
    None
}

fn json_str(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(Value::as_str) {
            return Some(s.trim().to_string());
        }
    }
    None
}

fn parse_word_item(v: &Value) -> Option<SubtitleWord> {
    let text = json_str(v, &["word", "text"])?;
    if text.is_empty() {
        return None;
    }
    let start = json_f64(v, &["start", "t0"])?;
    let end = json_f64(v, &["end", "t1"])?;
    if !start.is_finite() || !end.is_finite() || end <= start {
        return None;
    }
    Some(SubtitleWord { start, end, text })
}

fn parse_cue_item(v: &Value) -> Option<SubtitleCue> {
    let words: Vec<SubtitleWord> = v
        .get("words")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_word_item).collect())
        .unwrap_or_default();
    let start = json_f64(v, &["start", "t0"]).or_else(|| words.first().map(|w| w.start))?;
    let end = json_f64(v, &["end", "t1"]).or_else(|| words.last().map(|w| w.end))?;
    if !start.is_finite() || !end.is_finite() || end <= start {
        return None;
    }
    let text = json_str(v, &["text"]).unwrap_or_else(|| {
        words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    });
    if text.is_empty() {
        return None;
    }
    let words = if words.is_empty() {
        synthesize_words(start, end, &text)
    } else {
        words
    };
    Some(SubtitleCue {
        start,
        end,
        text,
        words,
    })
}

pub fn parse_word_json(src: &str) -> Result<SubtitleTrack> {
    let root: Value = serde_json::from_str(src).with_context(|| "failed to parse subtitle JSON")?;
    let mut cues = Vec::new();
    if let Some(arr) = root.as_array() {
        let mut word_bucket = Vec::new();
        for item in arr {
            if item.get("word").is_some() {
                if let Some(w) = parse_word_item(item) {
                    word_bucket.push(w);
                }
            } else if let Some(c) = parse_cue_item(item) {
                cues.push(c);
            }
        }
        if !word_bucket.is_empty() {
            for chunk in word_bucket.chunks(6) {
                let start = chunk.first().unwrap().start;
                let end = chunk.last().unwrap().end;
                let text = chunk
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                cues.push(SubtitleCue {
                    start,
                    end,
                    text,
                    words: chunk.to_vec(),
                });
            }
        }
    } else if let Some(segs) = root.get("segments").and_then(Value::as_array) {
        for s in segs {
            if let Some(c) = parse_cue_item(s) {
                cues.push(c);
            }
        }
    } else if let Some(words) = root.get("words").and_then(Value::as_array) {
        let parsed: Vec<SubtitleWord> = words.iter().filter_map(parse_word_item).collect();
        for chunk in parsed.chunks(6) {
            let start = chunk.first().unwrap().start;
            let end = chunk.last().unwrap().end;
            let text = chunk
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            cues.push(SubtitleCue {
                start,
                end,
                text,
                words: chunk.to_vec(),
            });
        }
    } else {
        bail!("subtitle JSON must be an array of cues/words or an object with `segments`/`words`");
    }
    cues.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(SubtitleTrack { cues })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_srt_and_karaoke_lookup() {
        let srt = "\
1
00:00:00,500 --> 00:00:02,500
Привет, <b>мир</b>!

2
00:00:03,000 --> 00:00:04,000
Second line
";
        let track = parse_srt(srt).unwrap();
        assert_eq!(track.cues.len(), 2);
        assert_eq!(track.cues[0].text, "Привет, мир!");
        assert!(track.cue_at(0.1).is_none());
        let cue = track.cue_at(1.0).unwrap();
        assert_eq!(cue.words.len(), 2);
        assert!(SubtitleTrack::active_word_index(cue, 0.7).is_some());
    }

    #[test]
    fn parses_vtt_and_skips_notes() {
        let vtt = "\
WEBVTT

NOTE comment here

00:00.000 --> 00:02.000 align:center
Hello VTT
";
        let track = parse_vtt(vtt).unwrap();
        assert_eq!(track.cues.len(), 1);
        assert_eq!(track.cues[0].text, "Hello VTT");
    }

    #[test]
    fn parses_whisper_word_json() {
        let js = r#"{
            "segments": [
                {
                    "start": 0.0,
                    "end": 1.2,
                    "text": "One two",
                    "words": [
                        {"word": "One", "start": 0.0, "end": 0.5},
                        {"word": "two", "start": 0.5, "end": 1.2}
                    ]
                }
            ]
        }"#;
        let track = parse_word_json(js).unwrap();
        assert_eq!(track.cues.len(), 1);
        let cue = track.cue_at(0.8).unwrap();
        assert_eq!(SubtitleTrack::active_word_index(cue, 0.8), Some(1));
    }
}
