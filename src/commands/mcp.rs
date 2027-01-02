//! Compact stdio JSON-RPC 2.0 MCP server (`mg-render mcp`).
//!
//! Exposes 4 focused tools (~900 o200k tokens) with progressive doc disclosure,
//! delta-first validation output, inline PNG previews, symlink-safe `--root` guards,
//! and optional JSONL session logging for `mg-render ledger`.

use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcCommand, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::cli::McpArgs;
use crate::fs_roots::{ROOT_ENV, check_inside_roots, parse_roots_from};
use crate::gpu::{validate_builtin_wgsl, validate_postprod_shader};
use crate::lua_rt::{SceneRuntime, ValidateConfig, ValidationReport, parse_scene_vars};
use crate::postprod::{all_presets, find_preset, search_presets, validate_params_file};

use super::skills::{SKILL_TOPICS, lookup_skill_doc};

const PROTOCOL_VERSION: &str = "2024-11-05";

#[derive(Clone, Debug)]
struct ValidationSnapshot {
    total_frames: usize,
    fps: u32,
    shots: Vec<(usize, String, usize, usize, usize)>,
    warnings: Vec<String>,
    lint_keys: Vec<String>,
    suggested_depth: Option<[f32; 2]>,
}

impl ValidationSnapshot {
    fn from_report(r: &ValidationReport) -> Self {
        Self {
            total_frames: r.total_frames,
            fps: r.fps,
            shots: r
                .shots
                .iter()
                .map(|s| {
                    (
                        s.shot,
                        s.name.clone(),
                        s.frames,
                        s.first_triangles,
                        s.last_triangles,
                    )
                })
                .collect(),
            warnings: r.warnings.clone(),
            lint_keys: r
                .geometry_lint
                .iter()
                .map(|g| format!("{}|shot{:02}|{}", g.code, g.shot, g.message))
                .collect(),
            suggested_depth: r.suggested_depth_range,
        }
    }
}

struct McpState {
    roots: Vec<PathBuf>,
    log_path: Option<PathBuf>,
    last_validations: HashMap<String, ValidationSnapshot>,
}

impl McpState {
    fn check_path(&self, raw: &str, what: &str) -> Result<PathBuf, String> {
        check_inside_roots(&self.roots, Path::new(raw), what)
    }

    fn append_log(&self, entry: &Value) {
        let Some(ref path) = self.log_path else {
            return;
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{entry}");
        }
    }
}

struct ToolResult {
    is_error: bool,
    text: String,
    inline_png: Option<Vec<u8>>,
    topic: Option<String>,
    script_bytes: usize,
    has_out: bool,
}

impl ToolResult {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            is_error: false,
            text: text.into(),
            inline_png: None,
            topic: None,
            script_bytes: 0,
            has_out: false,
        }
    }

    fn err(text: impl Into<String>) -> Self {
        Self {
            is_error: true,
            text: text.into(),
            inline_png: None,
            topic: None,
            script_bytes: 0,
            has_out: false,
        }
    }
}

fn tools_schema() -> Value {
    json!({
        "tools": [
            {
                "name": "validate",
                "description": "Validate a .luau scene (returns delta vs prior call unless full=true), WGSL shader, or params.json without GPU/ffmpeg.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scene": { "type": "string" },
                        "shader": { "type": "string" },
                        "params": { "type": "string" },
                        "assets_dir": { "type": "string" },
                        "all_frames": { "type": "boolean" },
                        "full": { "type": "boolean" },
                        "set": { "type": "array", "items": { "type": "string" } }
                    }
                }
            },
            {
                "name": "inspect",
                "description": "Read-only info: pass topic (overview|luau-api|workflow|geometry-safety|camera-continuity|lookdev-postprod|scene-qa|list) for docs on demand, scene for shot frames, or preset/find_preset.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "topic": { "type": "string" },
                        "scene": { "type": "string" },
                        "find_preset": { "type": "string" },
                        "preset": { "type": "string" },
                        "set": { "type": "array", "items": { "type": "string" } }
                    }
                }
            },
            {
                "name": "render",
                "description": "Render a .luau scene to PNG preview (returned inline if inline=true or out omitted) and/or MP4 out path in one turn.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "scene": { "type": "string" },
                        "out": { "type": "string" },
                        "still": { "type": "integer", "minimum": 0 },
                        "quad_view": { "type": "boolean" },
                        "contact_sheet": { "type": "boolean" },
                        "draft": { "type": "boolean" },
                        "pass": { "type": "string" },
                        "passes": { "type": "string" },
                        "shot": { "type": "integer", "minimum": 1 },
                        "start": { "type": "integer", "minimum": 0 },
                        "frames": { "type": "integer", "minimum": 1 },
                        "shadows": { "type": "string", "enum": ["planar", "map", "off"] },
                        "pathtrace": { "type": "boolean" },
                        "spp": { "type": "integer", "minimum": 1 },
                        "cpu_raster": { "type": "boolean" },
                        "force": { "type": "boolean" },
                        "inline": { "type": "boolean" },
                        "set": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["scene"]
                }
            },
            {
                "name": "postprod",
                "description": "Apply a built-in preset or custom WGSL shader over PNG/MP4 input, optionally returning an inline PNG preview.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "input": { "type": "string" },
                        "out": { "type": "string" },
                        "preset": { "type": "string" },
                        "shader": { "type": "string" },
                        "params": { "type": "string" },
                        "still": { "type": "integer", "minimum": 0 },
                        "draft": { "type": "boolean" },
                        "force": { "type": "boolean" },
                        "inline": { "type": "boolean" }
                    },
                    "required": ["input"]
                }
            }
        ]
    })
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn string_vec(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn format_validation_full(r: &ValidationReport) -> String {
    let mut s = format!(
        "OK {} ({}x{} @ {}fps, {}f, {:.2}s, {:.1}ms)",
        r.scene, r.width, r.height, r.fps, r.total_frames, r.duration_seconds, r.elapsed_ms
    );
    if let Some([n, f]) = r.suggested_depth_range {
        s.push_str(&format!("\ndepth_range={n:.1},{f:.1}"));
    }
    for sh in &r.shots {
        s.push_str(&format!(
            "\n  shot {:02} {} {}f tris={}..{} lens={:.0}..{:.0}mm",
            sh.shot,
            sh.name,
            sh.frames,
            sh.first_triangles,
            sh.last_triangles,
            sh.first_lens_mm,
            sh.last_lens_mm
        ));
    }
    for w in &r.warnings {
        s.push_str(&format!("\n  warn: {w}"));
    }
    for c in &r.compat_issues {
        s.push_str(&format!(
            "\n  compat[{}|{}] {} | fix: {}",
            c.severity, c.code, c.message, c.fix
        ));
    }
    for g in &r.geometry_lint {
        let fix = g.fix.map(|f| format!(" | fix: {f}")).unwrap_or_default();
        s.push_str(&format!(
            "\n  lint[{}|{}] shot {:02} F{:04}: {}{fix}",
            g.severity, g.code, g.shot, g.frame, g.message
        ));
    }
    #[cfg(feature = "overlay-2d")]
    for q in &r.overlay_qa {
        let fix = q
            .fix
            .as_deref()
            .map(|f| format!(" | fix: {f}"))
            .unwrap_or_default();
        s.push_str(&format!(
            "\n  overlay[{}|{}] shot {:02} F{:04}: {}{fix}",
            q.severity, q.code, q.shot, q.frame, q.message
        ));
    }
    if !r.vars_schema.is_empty() {
        let keys: Vec<String> = r
            .vars_schema
            .iter()
            .map(|(k, v)| format!("{k}:{}", v.kind))
            .collect();
        s.push_str(&format!("\n  vars_schema: {}", keys.join(", ")));
    }
    s
}

fn format_validation_delta(
    prev: &ValidationSnapshot,
    cur: &ValidationSnapshot,
    r: &ValidationReport,
) -> String {
    let mut lines = Vec::new();
    if prev.fps != cur.fps || prev.total_frames != cur.total_frames {
        lines.push(format!(
            "timing: {}f@{}fps -> {}f@{}fps",
            prev.total_frames, prev.fps, cur.total_frames, cur.fps
        ));
    }
    if prev.suggested_depth != cur.suggested_depth {
        lines.push(format!(
            "depth_range: {:?} -> {:?}",
            prev.suggested_depth, cur.suggested_depth
        ));
    }
    if prev.shots != cur.shots {
        let mut shot_diffs = Vec::new();
        for sh in &cur.shots {
            let found = prev.shots.iter().find(|p| p.0 == sh.0);
            if found != Some(sh) {
                shot_diffs.push(format!(
                    "shot {:02} {} {}f tris={}..{}",
                    sh.0, sh.1, sh.2, sh.3, sh.4
                ));
            }
        }
        if prev.shots.len() != cur.shots.len() {
            lines.push(format!(
                "shots: {} -> {}",
                prev.shots.len(),
                cur.shots.len()
            ));
        }
        for d in shot_diffs {
            lines.push(format!("  changed: {d}"));
        }
    }
    let added_w: Vec<&String> = cur
        .warnings
        .iter()
        .filter(|w| !prev.warnings.contains(w))
        .collect();
    let fixed_w: Vec<&String> = prev
        .warnings
        .iter()
        .filter(|w| !cur.warnings.contains(w))
        .collect();
    for w in fixed_w {
        lines.push(format!("  -warn: {w}"));
    }
    for w in added_w {
        lines.push(format!("  +warn: {w}"));
    }
    let added_l: Vec<&String> = cur
        .lint_keys
        .iter()
        .filter(|k| !prev.lint_keys.contains(k))
        .collect();
    let fixed_l: Vec<&String> = prev
        .lint_keys
        .iter()
        .filter(|k| !cur.lint_keys.contains(k))
        .collect();
    for l in fixed_l {
        lines.push(format!("  -lint: {l}"));
    }
    for l in added_l {
        lines.push(format!("  +lint: {l}"));
    }
    if lines.is_empty() {
        format!(
            "OK {} (unchanged: {}f@{}fps, {} shots, {} warn, {} lint, {:.1}ms)",
            r.scene,
            r.total_frames,
            r.fps,
            r.shots.len(),
            r.warnings.len(),
            r.geometry_lint.len(),
            r.elapsed_ms
        )
    } else {
        format!(
            "OK {} (delta vs prev, {:.1}ms)\n{}",
            r.scene,
            r.elapsed_ms,
            lines.join("\n")
        )
    }
}

fn call_validate(state: &mut McpState, args: &Value) -> ToolResult {
    let scene = args.get("scene").and_then(Value::as_str);
    let shader = args.get("shader").and_then(Value::as_str);
    let params = args.get("params").and_then(Value::as_str);
    let assets_dir = args.get("assets_dir").and_then(Value::as_str);
    let all_frames = args
        .get("all_frames")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let full = args.get("full").and_then(Value::as_bool).unwrap_or(false);
    let raw_vars = string_vec(args, "set");

    if scene.is_none() && shader.is_none() && params.is_none() {
        return ToolResult::err("provide at least one of: scene, shader, params");
    }

    let start = Instant::now();
    let mut parts = Vec::new();
    let mut script_bytes = 0usize;

    if let Some(sh) = shader {
        let p = match state.check_path(sh, "shader") {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e),
        };
        script_bytes += std::fs::metadata(&p).map(|m| m.len() as usize).unwrap_or(0);
        match validate_postprod_shader(&p) {
            Ok(rep) => parts.push(format!(
                "OK shader {} (entry={}, uniform={}B, bindings={}, gbuf={}, prev_tex={})",
                rep.shader,
                rep.entry_point,
                rep.uniform_bytes,
                rep.bindings_checked,
                rep.uses_gbuffer,
                rep.uses_prev_tex
            )),
            Err(e) => return ToolResult::err(format!("{e:#}")),
        }
    }

    if let Some(pr) = params {
        let p = match state.check_path(pr, "params") {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e),
        };
        match validate_params_file(&p) {
            Ok(rep) => parts.push(format!(
                "OK params {} (slots={}, keyframes={})",
                rep.params, rep.slots_configured, rep.total_keyframes
            )),
            Err(e) => return ToolResult::err(format!("{e:#}")),
        }
    }

    if let Some(sc) = scene {
        let p = match state.check_path(sc, "scene") {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e),
        };
        let ad = match assets_dir {
            Some(a) => match state.check_path(a, "assets_dir") {
                Ok(ap) => Some(ap),
                Err(e) => return ToolResult::err(e),
            },
            None => None,
        };
        script_bytes += std::fs::metadata(&p).map(|m| m.len() as usize).unwrap_or(0);
        if let Err(e) = validate_builtin_wgsl() {
            return ToolResult::err(format!("{e:#}"));
        }
        let vars = match parse_scene_vars(&raw_vars) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(format!("{e:#}")),
        };
        let mut rt = match SceneRuntime::load_file_with_assets_and_vars(&p, ad.as_deref(), &vars) {
            Ok(rt) => rt,
            Err(e) => return ToolResult::err(format!("{e:#}")),
        };
        let rep = match rt.validate(ValidateConfig {
            wgsl_ok: true,
            all_frames,
            width: None,
            height: None,
            jobs: None,
            elapsed_start: start,
        }) {
            Ok(r) => r,
            Err(e) => return ToolResult::err(format!("{e:#}")),
        };
        let key = p.display().to_string();
        let snap = ValidationSnapshot::from_report(&rep);
        let msg = match (full, state.last_validations.get(&key)) {
            (false, Some(prev)) => format_validation_delta(prev, &snap, &rep),
            _ => format_validation_full(&rep),
        };
        state.last_validations.insert(key, snap);
        parts.push(msg);
    }

    let mut res = ToolResult::ok(parts.join("\n"));
    res.script_bytes = script_bytes;
    res
}

fn call_inspect(state: &McpState, args: &Value) -> ToolResult {
    if let Some(topic) = args.get("topic").and_then(Value::as_str) {
        if topic == "list" {
            return ToolResult::ok(format!("topics: {}", SKILL_TOPICS.join(", ")));
        }
        return match lookup_skill_doc(topic) {
            Some(doc) => {
                let mut res = ToolResult::ok(doc);
                res.topic = Some(topic.to_string());
                res
            }
            None => ToolResult::err(format!(
                "unknown topic {topic:?}; available: {}",
                SKILL_TOPICS.join(", ")
            )),
        };
    }

    if let Some(sc) = args.get("scene").and_then(Value::as_str) {
        let p = match state.check_path(sc, "scene") {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e),
        };
        let vars = match parse_scene_vars(&string_vec(args, "set")) {
            Ok(v) => v,
            Err(e) => return ToolResult::err(format!("{e:#}")),
        };
        let rt = match SceneRuntime::load_file_with_assets_and_vars(&p, None, &vars) {
            Ok(rt) => rt,
            Err(e) => return ToolResult::err(format!("{e:#}")),
        };
        let mut s = format!(
            "{} ({} fps, {} frames, {:.2}s)",
            p.display(),
            rt.info.fps,
            rt.info.total_frames,
            rt.info.duration_seconds
        );
        if let Some(bg) = rt.info.beat_grid {
            s.push_str(&format!(
                "\n  beat_grid: {} bpm, {}/bar",
                bg.bpm, bg.beats_per_bar
            ));
        }
        if !rt.info.vars_schema.is_empty() {
            let vs: Vec<String> = rt
                .info
                .vars_schema
                .iter()
                .map(|(k, v)| format!("{k}:{}", v.kind))
                .collect();
            s.push_str(&format!("\n  vars_schema: {}", vs.join(", ")));
        }
        #[cfg(feature = "overlay-2d")]
        if rt.has_overlay() {
            s.push_str("\n  overlay: true");
        }
        for sh in &rt.info.shots {
            let beat = rt
                .info
                .beat_grid
                .map(|bg| format!(" beat={:.2}", bg.beat_at_frame(sh.first, rt.info.fps)))
                .unwrap_or_default();
            s.push_str(&format!(
                "\n  shot {:02} {:<16} F{:04}..F{:04} ({}f, {:.2}s+{:.2}s{beat})",
                sh.shot,
                sh.name,
                sh.first,
                sh.end_exclusive - 1,
                sh.frames,
                sh.start_seconds,
                sh.duration_seconds
            ));
        }
        #[cfg(feature = "audio-mix")]
        for a in &rt.audio_clips {
            s.push_str(&format!(
                "\n  audio @ {:.2}s {:+.1}dB {}",
                a.at_sec, a.gain_db, a.src
            ));
        }
        return ToolResult::ok(s);
    }

    if let Some(name) = args.get("preset").and_then(Value::as_str) {
        return match find_preset(name) {
            Some(p) => ToolResult::ok(format!(
                "{} [{}]\n  signature: {}\n  optics: {}\n  risk: {}\n  check: {}",
                p.name,
                p.tags.join(","),
                p.signature,
                p.optics,
                p.risk,
                p.check
            )),
            None => ToolResult::err(format!("unknown preset {name:?}")),
        };
    }

    if let Some(q) = args.get("find_preset").and_then(Value::as_str) {
        let hits: Vec<String> = search_presets(Some(q), None, None)
            .into_iter()
            .map(|p| format!("{} — {}", p.name, p.signature))
            .collect();
        return if hits.is_empty() {
            ToolResult::ok(format!("no presets matching {q:?}"))
        } else {
            ToolResult::ok(hits.join("\n"))
        };
    }

    ToolResult::ok(format!(
        "mg-render {} | passes=guide,wire,depth,matte,clean,normal,edge | presets={} | topics={}",
        env!("CARGO_PKG_VERSION"),
        all_presets().len(),
        SKILL_TOPICS.join(",")
    ))
}

fn temp_png_path(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "mg_render_mcp_{label}_{}_{nanos}.png",
        std::process::id()
    ))
}

fn run_self_subcommand(cmd_args: &[String]) -> Result<(bool, String, String)> {
    let exe = std::env::current_exe().context("failed to resolve mg-render binary path")?;
    let out = ProcCommand::new(exe)
        .args(cmd_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .context("failed spawning mg-render subprocess")?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    Ok((out.status.success(), stdout, stderr))
}

fn call_render(state: &McpState, args: &Value) -> ToolResult {
    let Some(scene_raw) = args.get("scene").and_then(Value::as_str) else {
        return ToolResult::err("missing required field: scene");
    };
    let scene_path = match state.check_path(scene_raw, "scene") {
        Ok(p) => p,
        Err(e) => return ToolResult::err(e),
    };
    let script_bytes = std::fs::metadata(&scene_path)
        .map(|m| m.len() as usize)
        .unwrap_or(0);

    let out_raw = args.get("out").and_then(Value::as_str);
    let wants_inline = args
        .get("inline")
        .and_then(Value::as_bool)
        .unwrap_or(out_raw.is_none());
    let has_out = out_raw.is_some();

    let (target_out, is_temp) = match out_raw {
        Some(o) => match state.check_path(o, "output path") {
            Ok(p) => (p, false),
            Err(e) => return ToolResult::err(e),
        },
        None => (temp_png_path("render"), true),
    };

    let mut cmd = vec![
        "render".to_string(),
        scene_path.display().to_string(),
        "--out".to_string(),
        target_out.display().to_string(),
        "--json".to_string(),
    ];
    let is_still = if let Some(f) = args.get("still").and_then(Value::as_u64) {
        cmd.push("--still".to_string());
        cmd.push(f.to_string());
        true
    } else if out_raw.is_none() {
        cmd.push("--still".to_string());
        cmd.push("0".to_string());
        true
    } else {
        false
    };
    if args
        .get("quad_view")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        cmd.push("--quad-view".to_string());
    }
    if args
        .get("contact_sheet")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        cmd.push("--contact-sheet".to_string());
    }
    if args.get("draft").and_then(Value::as_bool).unwrap_or(false) {
        cmd.push("--draft".to_string());
    }
    if let Some(p) = args.get("pass").and_then(Value::as_str) {
        cmd.push("--pass".to_string());
        cmd.push(p.to_string());
    }
    if let Some(ps) = args.get("passes").and_then(Value::as_str) {
        cmd.push("--passes".to_string());
        cmd.push(ps.to_string());
    }
    if let Some(s) = args.get("shot").and_then(Value::as_u64) {
        cmd.push("--shot".to_string());
        cmd.push(s.to_string());
    }
    if let Some(st) = args.get("start").and_then(Value::as_u64) {
        cmd.push("--start".to_string());
        cmd.push(st.to_string());
    }
    if let Some(fr) = args.get("frames").and_then(Value::as_u64) {
        cmd.push("--frames".to_string());
        cmd.push(fr.to_string());
    }
    if let Some(sh) = args.get("shadows").and_then(Value::as_str) {
        cmd.push("--shadows".to_string());
        cmd.push(sh.to_string());
    }
    if args
        .get("pathtrace")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        cmd.push("--pathtrace".to_string());
    }
    if let Some(spp) = args.get("spp").and_then(Value::as_u64) {
        cmd.push("--spp".to_string());
        cmd.push(spp.to_string());
    }
    if args
        .get("cpu_raster")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        cmd.push("--cpu-raster".to_string());
    }
    if args
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(is_temp)
    {
        cmd.push("--force".to_string());
    }
    for kv in string_vec(args, "set") {
        cmd.push("--set".to_string());
        cmd.push(kv);
    }

    let (ok, stdout, stderr) = match run_self_subcommand(&cmd) {
        Ok(t) => t,
        Err(e) => return ToolResult::err(format!("{e:#}")),
    };
    if !ok {
        if is_temp {
            let _ = std::fs::remove_file(&target_out);
        }
        return ToolResult::err(if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        });
    }

    let inline_png = if wants_inline && is_still && target_out.exists() {
        std::fs::read(&target_out).ok()
    } else {
        None
    };
    if is_temp {
        let _ = std::fs::remove_file(&target_out);
    }

    let summary = summarize_render_json(&stdout).unwrap_or_else(|| stdout.trim().to_string());
    let mut res = ToolResult::ok(summary);
    res.inline_png = inline_png;
    res.script_bytes = script_bytes;
    res.has_out = has_out;
    res
}

fn call_postprod(state: &McpState, args: &Value) -> ToolResult {
    let Some(in_raw) = args.get("input").and_then(Value::as_str) else {
        return ToolResult::err("missing required field: input");
    };
    let in_path = match state.check_path(in_raw, "input") {
        Ok(p) => p,
        Err(e) => return ToolResult::err(e),
    };
    let out_raw = args.get("out").and_then(Value::as_str);
    let wants_inline = args
        .get("inline")
        .and_then(Value::as_bool)
        .unwrap_or(out_raw.is_none());
    let has_out = out_raw.is_some();
    let (target_out, is_temp) = match out_raw {
        Some(o) => match state.check_path(o, "output path") {
            Ok(p) => (p, false),
            Err(e) => return ToolResult::err(e),
        },
        None => (temp_png_path("postprod"), true),
    };

    let mut cmd = vec![
        "postprod".to_string(),
        in_path.display().to_string(),
        "--out".to_string(),
        target_out.display().to_string(),
        "--json".to_string(),
    ];
    if let Some(p) = args.get("preset").and_then(Value::as_str) {
        cmd.push("--preset".to_string());
        cmd.push(p.to_string());
    }
    if let Some(sh) = args.get("shader").and_then(Value::as_str) {
        let p = match state.check_path(sh, "shader") {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e),
        };
        cmd.push("--shader".to_string());
        cmd.push(p.display().to_string());
    }
    if let Some(pr) = args.get("params").and_then(Value::as_str) {
        let p = match state.check_path(pr, "params") {
            Ok(p) => p,
            Err(e) => return ToolResult::err(e),
        };
        cmd.push("--params".to_string());
        cmd.push(p.display().to_string());
    }
    if let Some(f) = args.get("still").and_then(Value::as_u64) {
        cmd.push("--still".to_string());
        cmd.push(f.to_string());
    }
    if args.get("draft").and_then(Value::as_bool).unwrap_or(false) {
        cmd.push("--draft".to_string());
    }
    if args
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(is_temp)
    {
        cmd.push("--force".to_string());
    }

    let (ok, stdout, stderr) = match run_self_subcommand(&cmd) {
        Ok(t) => t,
        Err(e) => return ToolResult::err(format!("{e:#}")),
    };
    if !ok {
        if is_temp {
            let _ = std::fs::remove_file(&target_out);
        }
        return ToolResult::err(if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        });
    }

    let is_png = target_out
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let inline_png = if wants_inline && is_png && target_out.exists() {
        std::fs::read(&target_out).ok()
    } else {
        None
    };
    if is_temp {
        let _ = std::fs::remove_file(&target_out);
    }

    let mut res = ToolResult::ok(stdout.trim());
    res.inline_png = inline_png;
    res.has_out = has_out;
    res
}

fn summarize_render_json(raw: &str) -> Option<String> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let w = v.get("width")?.as_u64()?;
    let h = v.get("height")?.as_u64()?;
    let fc = v.get("frame_count").and_then(Value::as_u64).unwrap_or(1);
    let pass = v.get("pass").and_then(Value::as_str).unwrap_or("guide");
    let elapsed = v
        .get("elapsed_seconds")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let mut s = format!("OK pass={pass} {w}x{h} frames={fc} ({elapsed:.2}s)");
    if let Some(vp) = v.get("video_path").and_then(Value::as_str) {
        s.push_str(&format!(" video={vp}"));
    }
    if let Some(sp) = v.get("still_path").and_then(Value::as_str) {
        s.push_str(&format!(" still={sp}"));
    }
    if let Some(flags) = v
        .get("audit")
        .and_then(|a| a.get("review_flags"))
        .and_then(Value::as_array)
        && !flags.is_empty()
    {
        s.push_str(&format!(" audit_flags={}", flags.len()));
    }
    Some(s)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn handle_request(state: &mut McpState, msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    // Notifications (no id) require no response.
    let id = msg.get("id").cloned()?;

    let response = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "mg-render-mcp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        }),
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": tools_schema()
        }),
        "tools/call" => {
            let params = msg.get("params").unwrap_or(&Value::Null);
            let tool = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").unwrap_or(&Value::Null);
            let args_bytes = serde_json::to_string(args).map(|s| s.len()).unwrap_or(0);
            let started = Instant::now();

            let res = match tool {
                "validate" => call_validate(state, args),
                "inspect" => call_inspect(state, args),
                "render" => call_render(state, args),
                "postprod" => call_postprod(state, args),
                other => ToolResult::err(format!("unknown tool: {other}")),
            };

            let mut content = vec![json!({ "type": "text", "text": res.text })];
            let inline_images = usize::from(res.inline_png.is_some());
            if let Some(png) = res.inline_png {
                content.push(json!({
                    "type": "image",
                    "data": base64_encode(&png),
                    "mimeType": "image/png"
                }));
            }

            state.append_log(&json!({
                "kind": "tool_call",
                "ts_ms": now_ms(),
                "tool": tool,
                "is_error": res.is_error,
                "topic": res.topic,
                "script_bytes": res.script_bytes,
                "args_bytes": args_bytes,
                "response_bytes": res.text.len(),
                "inline_images": inline_images,
                "has_out": res.has_out,
                "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0
            }));

            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "isError": res.is_error,
                    "content": content
                }
            })
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("method not found: {other}")
            }
        }),
    };
    Some(response)
}

pub(crate) fn cmd_mcp(args: McpArgs) -> Result<()> {
    let env_val = std::env::var(ROOT_ENV).ok();
    let roots = parse_roots_from(&args.root, env_val.as_deref());
    let mut state = McpState {
        roots,
        log_path: args.log,
        last_validations: HashMap::new(),
    };

    let schema_bytes = serde_json::to_string(&tools_schema())
        .map(|s| s.len())
        .unwrap_or(0);
    state.append_log(&json!({
        "kind": "session_start",
        "ts_ms": now_ms(),
        "schema_bytes": schema_bytes,
        "schema_tokens": schema_bytes.div_ceil(4)
    }));

    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.context("failed reading MCP stdin")?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                writeln!(stdout, "{err}")?;
                stdout.flush()?;
                continue;
            }
        };
        if let Some(resp) = handle_request(&mut state, &msg) {
            writeln!(stdout, "{resp}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn tools_schema_stays_compact_and_handles_progressive_topics() {
        let raw = serde_json::to_string(&tools_schema()).expect("serialize schema");
        assert!(raw.len() < 4096, "schema too large: {} bytes", raw.len());
        assert_eq!(tools_schema()["tools"].as_array().expect("arr").len(), 4);

        let mut state = McpState {
            roots: Vec::new(),
            log_path: None,
            last_validations: HashMap::new(),
        };
        let list_resp = handle_request(
            &mut state,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "inspect", "arguments": { "topic": "list" } }
            }),
        )
        .expect("response");
        let text = list_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        assert!(text.contains("geometry-safety"), "got: {text}");
    }

    #[test]
    fn validate_returns_delta_on_repeat_call_and_enforces_root() {
        let mut state = McpState {
            roots: vec![std::fs::canonicalize("examples").expect("examples dir")],
            log_path: None,
            last_validations: HashMap::new(),
        };

        let first = call_validate(&mut state, &json!({ "scene": "examples/starter.luau" }));
        assert!(!first.is_error, "{}", first.text);
        assert!(first.text.contains("shot 01"), "{}", first.text);

        let second = call_validate(&mut state, &json!({ "scene": "examples/starter.luau" }));
        assert!(!second.is_error, "{}", second.text);
        assert!(second.text.contains("unchanged"), "{}", second.text);

        let denied = call_validate(&mut state, &json!({ "scene": "/etc/passwd" }));
        assert!(denied.is_error);
        assert!(
            denied.text.contains("escapes allowed root"),
            "{}",
            denied.text
        );
    }
}
