//! Lightweight scene revision history (`mg-render history` / `mg-render catch-up`)
//! storing up to 20 snapshots per scene under `.mg-history/` so human edits in `mg-studio`
//! and AI-agent edits never silently overwrite each other.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cli::{CatchUpArgs, HistoryArgs, SCHEMA_VERSION};
use crate::common::write_file_atomic;
use crate::sha256::sha256_bytes;

const HISTORY_DIR: &str = ".mg-history";
const MAX_HISTORY_ENTRIES: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub seq: usize,
    pub timestamp_unix: u64,
    pub author: String,
    pub sha256: String,
    pub bytes: usize,
    pub summary: String,
    #[serde(default)]
    pub snapshot_file: String,
}

#[derive(Clone, Debug, Serialize)]
struct HistoryReport {
    schema_version: u32,
    ok: bool,
    scene: String,
    history_dir: String,
    entries: Vec<HistoryEntry>,
}

#[derive(Clone, Debug, Serialize)]
struct CatchUpReport {
    schema_version: u32,
    ok: bool,
    scene: String,
    changed_since_agent: bool,
    human_edits: Vec<HistoryEntry>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    diff_lines: Vec<String>,
}

fn scene_bucket_dir(scene_path: &Path) -> PathBuf {
    let parent = scene_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = scene_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("scene");
    let tag = sha256_bytes(scene_path.display().to_string().as_bytes());
    parent
        .join(HISTORY_DIR)
        .join(format!("{stem}-{}", &tag[..8]))
}

fn load_index(dir: &Path) -> Vec<HistoryEntry> {
    let idx = dir.join("index.json");
    let Ok(raw) = std::fs::read_to_string(idx) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_index(dir: &Path, entries: &[HistoryEntry]) -> Result<()> {
    let json = serde_json::to_string_pretty(entries)?;
    write_file_atomic(&dir.join("index.json"), |tmp| {
        std::fs::write(tmp, json.as_bytes())
            .with_context(|| format!("failed to write history index {}", tmp.display()))
    })
}

/// Record a snapshot for `scene_path` if its content SHA-256 differs from the latest entry.
/// Safe to call from both `mg-render` CLI/MCP (`author = "agent"`) and `mg-studio` (`author = "human"`).
pub fn record_scene_revision(
    scene_path: &Path,
    author: &str,
    summary: Option<&str>,
) -> Result<Option<HistoryEntry>> {
    let bytes = std::fs::read(scene_path)
        .with_context(|| format!("failed to read scene {}", scene_path.display()))?;
    let sha = sha256_bytes(&bytes);
    let dir = scene_bucket_dir(scene_path);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("failed to create history dir {}", dir.display()))?;

    let mut entries = load_index(&dir);
    if entries.last().is_some_and(|e| e.sha256 == sha) {
        return Ok(None);
    }
    let seq = entries.last().map_or(1, |e| e.seq + 1);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let snap_name = format!("rev-{seq:04}.luau");
    let snap_path = dir.join(&snap_name);
    write_file_atomic(&snap_path, |tmp| {
        std::fs::write(tmp, &bytes).with_context(|| format!("failed to write {}", tmp.display()))
    })?;

    let entry = HistoryEntry {
        seq,
        timestamp_unix: ts,
        author: author.trim().to_ascii_lowercase(),
        sha256: sha,
        bytes: bytes.len(),
        summary: summary
            .unwrap_or(if author == "human" {
                "studio save"
            } else {
                "cli/mcp snapshot"
            })
            .to_string(),
        snapshot_file: snap_name,
    };
    entries.push(entry.clone());
    while entries.len() > MAX_HISTORY_ENTRIES {
        let old = entries.remove(0);
        if !old.snapshot_file.is_empty() {
            let _ = std::fs::remove_file(dir.join(old.snapshot_file));
        }
    }
    save_index(&dir, &entries)?;
    Ok(Some(entry))
}

fn compact_line_diff(old_txt: &str, new_txt: &str, max_lines: usize) -> Vec<String> {
    let old_lines: Vec<&str> = old_txt.lines().collect();
    let new_lines: Vec<&str> = new_txt.lines().collect();
    let mut out = Vec::new();
    let common = old_lines.len().max(new_lines.len());
    for i in 0..common {
        match (old_lines.get(i), new_lines.get(i)) {
            (Some(a), Some(b)) if a == b => continue,
            (Some(a), Some(b)) => {
                out.push(format!("L{}: -{a}", i + 1));
                out.push(format!("L{}: +{b}", i + 1));
            }
            (Some(a), None) => out.push(format!("L{}: -{a}", i + 1)),
            (None, Some(b)) => out.push(format!("L{}: +{b}", i + 1)),
            (None, None) => break,
        }
        if out.len() >= max_lines {
            out.truncate(max_lines);
            out.push("... (diff truncated)".to_string());
            break;
        }
    }
    out
}

pub(crate) fn cmd_history(args: HistoryArgs) -> Result<()> {
    if !args.scene.is_file() {
        bail!("scene file not found: {}", args.scene.display());
    }
    if args.record {
        let _ = record_scene_revision(&args.scene, &args.author, args.note.as_deref())?;
    }
    let dir = scene_bucket_dir(&args.scene);
    let mut entries = load_index(&dir);
    if args.since_mine
        && let Some(pos) = entries.iter().rposition(|e| e.author == args.author)
    {
        entries = entries[(pos + 1)..].to_vec();
    }
    let rep = HistoryReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        scene: args.scene.display().to_string(),
        history_dir: dir.display().to_string(),
        entries,
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else if rep.entries.is_empty() {
        println!("no history revisions recorded for {}", rep.scene);
    } else {
        for e in &rep.entries {
            println!(
                "#{:04}  [{}]  {} B  {}  {}",
                e.seq,
                e.author,
                e.bytes,
                &e.sha256[..12.min(e.sha256.len())],
                e.summary
            );
        }
    }
    Ok(())
}

pub(crate) fn cmd_catch_up(args: CatchUpArgs) -> Result<()> {
    if !args.scene.is_file() {
        bail!("scene file not found: {}", args.scene.display());
    }
    let dir = scene_bucket_dir(&args.scene);
    let entries = load_index(&dir);
    let last_agent_pos = entries.iter().rposition(|e| e.author == "agent");
    let human_edits: Vec<HistoryEntry> = match last_agent_pos {
        Some(pos) => entries[(pos + 1)..]
            .iter()
            .filter(|e| e.author != "agent")
            .cloned()
            .collect(),
        None => entries
            .iter()
            .filter(|e| e.author != "agent")
            .cloned()
            .collect(),
    };

    let current_txt = std::fs::read_to_string(&args.scene).unwrap_or_default();
    let cur_sha = sha256_bytes(current_txt.as_bytes());
    let base_entry = last_agent_pos.and_then(|p| entries.get(p));
    let changed_since_agent = match base_entry {
        Some(b) => b.sha256 != cur_sha,
        None => !human_edits.is_empty(),
    };
    let diff_lines = if changed_since_agent {
        let base_txt = base_entry
            .and_then(|b| std::fs::read_to_string(dir.join(&b.snapshot_file)).ok())
            .unwrap_or_default();
        compact_line_diff(&base_txt, &current_txt, 60)
    } else {
        Vec::new()
    };

    let rep = CatchUpReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        scene: args.scene.display().to_string(),
        changed_since_agent,
        human_edits,
        diff_lines,
    };
    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else if !rep.changed_since_agent && rep.human_edits.is_empty() {
        println!("up to date — no human edits since last agent revision");
    } else {
        println!(
            "changed_since_agent={} ({} human edit(s))",
            rep.changed_since_agent,
            rep.human_edits.len()
        );
        for d in &rep.diff_lines {
            println!("  {d}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_revisions_and_diffs_human_edits_since_agent() {
        let dir = std::env::temp_dir().join(format!("mg-history-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let scene = dir.join("film.luau");

        std::fs::write(&scene, "return { fps = 24, shots = {} }\n").unwrap();
        let r1 = record_scene_revision(&scene, "agent", Some("initial")).unwrap();
        assert!(r1.is_some());
        // Duplicate content is deduplicated.
        assert!(
            record_scene_revision(&scene, "agent", Some("dup"))
                .unwrap()
                .is_none()
        );

        std::fs::write(&scene, "return { fps = 30, shots = {} }\n").unwrap();
        let r2 = record_scene_revision(&scene, "human", Some("changed fps")).unwrap();
        assert!(r2.is_some());

        let idx = load_index(&scene_bucket_dir(&scene));
        assert_eq!(idx.len(), 2);
        let diff = compact_line_diff(
            "return { fps = 24, shots = {} }\n",
            "return { fps = 30, shots = {} }\n",
            20,
        );
        assert!(diff.iter().any(|l| l.contains("fps = 30")));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
