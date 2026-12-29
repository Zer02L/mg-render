//! Token ledger (`mg-render ledger`) for MCP JSONL session logs (`--log`).
//!
//! Accounts estimated session token spend across five canonical buckets:
//! 1. `skill_docs` — MCP `tools/list` schema, `inspect(topic=...)` docs, `--skill-file` reads
//! 2. `script_source` — scene/shader bytes evaluated
//! 3. `retries_after_errors` — failed tool calls and immediate follow-up repair calls
//! 4. `diagnostics_renders` — text diagnostics and inline PNG preview vision tokens
//! 5. `exports` — calls writing `--out` files and their receipts

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

use crate::cli::{LedgerArgs, SCHEMA_VERSION};

pub const DEFAULT_SCHEMA_TOKENS: usize = 700;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TokenBuckets {
    pub skill_docs: usize,
    pub script_source: usize,
    pub retries_after_errors: usize,
    pub diagnostics_renders: usize,
    pub exports: usize,
}

impl TokenBuckets {
    pub fn total(&self) -> usize {
        self.skill_docs
            + self.script_source
            + self.retries_after_errors
            + self.diagnostics_renders
            + self.exports
    }

    pub fn largest(&self) -> (&'static str, usize) {
        [
            ("skill_docs", self.skill_docs),
            ("script_source", self.script_source),
            ("retries_after_errors", self.retries_after_errors),
            ("diagnostics_renders", self.diagnostics_renders),
            ("exports", self.exports),
        ]
        .into_iter()
        .max_by_key(|(_, n)| *n)
        .filter(|(_, n)| *n > 0)
        .unwrap_or(("none", 0))
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SkillFileEntry {
    pub path: String,
    pub bytes: usize,
    pub tokens: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct LedgerReport {
    pub schema_version: u32,
    pub ok: bool,
    pub log_path: String,
    pub records: usize,
    pub errors: usize,
    pub retries: usize,
    pub inline_images: usize,
    pub vision_tokens_per_image: usize,
    pub buckets: TokenBuckets,
    pub total_direct_tokens: usize,
    pub largest_bucket: String,
    pub largest_bucket_tokens: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_files: Vec<SkillFileEntry>,
}

#[inline]
fn bytes_to_tokens(bytes: usize) -> usize {
    bytes.div_ceil(4)
}

pub fn analyze_ledger(
    log_path: &Path,
    skill_files: &[std::path::PathBuf],
    vision_tokens_per_image: usize,
) -> Result<LedgerReport> {
    let raw = std::fs::read_to_string(log_path)
        .with_context(|| format!("failed to read ledger log {}", log_path.display()))?;

    let mut buckets = TokenBuckets::default();
    let mut records = 0usize;
    let mut errors = 0usize;
    let mut retries = 0usize;
    let mut inline_images = 0usize;
    let mut seen_schema = false;
    let mut last_failed_tool: Option<String> = None;

    for (line_idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(trimmed).with_context(|| {
            format!(
                "{}:{}: invalid JSONL record",
                log_path.display(),
                line_idx + 1
            )
        })?;
        records += 1;

        let kind = v.get("kind").and_then(Value::as_str).unwrap_or("tool_call");
        if kind == "session_start" {
            let st = v
                .get("schema_tokens")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(DEFAULT_SCHEMA_TOKENS);
            buckets.skill_docs += st;
            seen_schema = true;
            continue;
        }

        let tool = v.get("tool").and_then(Value::as_str).unwrap_or("");
        let is_error = v.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        let script_bytes = v.get("script_bytes").and_then(Value::as_u64).unwrap_or(0) as usize;
        let args_bytes = v.get("args_bytes").and_then(Value::as_u64).unwrap_or(0) as usize;
        let resp_bytes = v.get("response_bytes").and_then(Value::as_u64).unwrap_or(0) as usize;
        let imgs = v.get("inline_images").and_then(Value::as_u64).unwrap_or(0) as usize;
        let has_out = v.get("has_out").and_then(Value::as_bool).unwrap_or(false);
        let is_topic = v.get("topic").is_some_and(|t| !t.is_null());

        inline_images += imgs;
        let arg_toks = bytes_to_tokens(args_bytes);
        let resp_toks = bytes_to_tokens(resp_bytes);
        let script_toks = bytes_to_tokens(script_bytes);

        if is_error {
            errors += 1;
            buckets.retries_after_errors += arg_toks + resp_toks + script_toks;
            last_failed_tool = Some(tool.to_string());
            continue;
        }

        let is_retry = last_failed_tool.as_deref() == Some(tool) && !tool.is_empty();
        let charge_args = if is_retry {
            retries += 1;
            buckets.retries_after_errors += arg_toks + script_toks;
            last_failed_tool = None;
            0
        } else {
            last_failed_tool = None;
            buckets.script_source += script_toks;
            arg_toks
        };

        if is_topic {
            buckets.skill_docs += charge_args + resp_toks;
        } else if has_out {
            buckets.exports += charge_args + resp_toks;
            if imgs > 0 {
                buckets.diagnostics_renders += imgs * vision_tokens_per_image;
            }
        } else {
            buckets.diagnostics_renders += charge_args + resp_toks + imgs * vision_tokens_per_image;
        }
    }

    if !seen_schema {
        buckets.skill_docs += DEFAULT_SCHEMA_TOKENS;
    }

    let mut skill_entries = Vec::with_capacity(skill_files.len());
    for sf in skill_files {
        let bytes = std::fs::metadata(sf)
            .with_context(|| format!("failed to stat skill file {}", sf.display()))?
            .len() as usize;
        let tokens = bytes_to_tokens(bytes);
        buckets.skill_docs += tokens;
        skill_entries.push(SkillFileEntry {
            path: sf.display().to_string(),
            bytes,
            tokens,
        });
    }

    let total_direct_tokens = buckets.total();
    let (largest_name, largest_bucket_tokens) = buckets.largest();

    Ok(LedgerReport {
        schema_version: SCHEMA_VERSION,
        ok: true,
        log_path: log_path.display().to_string(),
        records,
        errors,
        retries,
        inline_images,
        vision_tokens_per_image,
        buckets,
        total_direct_tokens,
        largest_bucket: largest_name.to_string(),
        largest_bucket_tokens,
        skill_files: skill_entries,
    })
}

pub(crate) fn cmd_ledger(args: LedgerArgs) -> Result<()> {
    let rep = analyze_ledger(&args.log, &args.skill_file, args.vision_tokens)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
    } else {
        println!(
            "ledger: {} ({} records, {} errors, {} retries, {} inline images)",
            rep.log_path, rep.records, rep.errors, rep.retries, rep.inline_images
        );
        println!("  skill_docs:           {:>6} tok", rep.buckets.skill_docs);
        println!(
            "  script_source:        {:>6} tok",
            rep.buckets.script_source
        );
        println!(
            "  retries_after_errors: {:>6} tok",
            rep.buckets.retries_after_errors
        );
        println!(
            "  diagnostics_renders:  {:>6} tok",
            rep.buckets.diagnostics_renders
        );
        println!("  exports:              {:>6} tok", rep.buckets.exports);
        println!(
            "  TOTAL:                {:>6} tok (largest: {})",
            rep.total_direct_tokens, rep.largest_bucket
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_mcp_jsonl_into_five_canonical_buckets() {
        let dir =
            std::env::temp_dir().join(format!("mg_render_ledger_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let log = dir.join("session.jsonl");
        let jsonl = [
            r#"{"kind":"session_start","schema_tokens":650}"#,
            r#"{"kind":"tool_call","tool":"inspect","is_error":false,"topic":"luau-api","script_bytes":0,"args_bytes":40,"response_bytes":400,"inline_images":0,"has_out":false}"#,
            r#"{"kind":"tool_call","tool":"validate","is_error":true,"topic":null,"script_bytes":200,"args_bytes":40,"response_bytes":120,"inline_images":0,"has_out":false}"#,
            r#"{"kind":"tool_call","tool":"validate","is_error":false,"topic":null,"script_bytes":200,"args_bytes":40,"response_bytes":80,"inline_images":0,"has_out":false}"#,
            r#"{"kind":"tool_call","tool":"render","is_error":false,"topic":null,"script_bytes":200,"args_bytes":60,"response_bytes":100,"inline_images":1,"has_out":true}"#,
        ]
        .join("\n");
        std::fs::write(&log, jsonl).expect("write log");

        let rep = analyze_ledger(&log, &[], 350).expect("analyze");
        assert_eq!(rep.errors, 1);
        assert_eq!(rep.retries, 1);
        assert_eq!(rep.inline_images, 1);
        assert_eq!(rep.buckets.skill_docs, 650 + 10 + 100);
        assert_eq!(rep.buckets.script_source, 50); // final render; retry script went to retries
        assert_eq!(rep.buckets.retries_after_errors, (10 + 30 + 50) + (10 + 50));
        assert_eq!(rep.buckets.diagnostics_renders, 20 + 350);
        assert_eq!(rep.buckets.exports, 15 + 25);
        assert_eq!(rep.total_direct_tokens, rep.buckets.total());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
