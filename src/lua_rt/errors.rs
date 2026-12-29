//! Structured Luau scene errors with line/shot/frame metadata and actionable hints.

use anyhow::Error;
use std::fmt;

/// Structured error returned by Luau scene compilation, frame evaluation, and overlay execution.
///
/// Consumers such as `mg-studio` can inspect `line`, `shot`, and `frame` directly via
/// `err.downcast_ref::<SceneError>()` without reparsing formatted error text.
#[derive(Clone, Debug)]
pub struct SceneError {
    pub scene: String,
    pub message: String,
    pub line: Option<usize>,
    pub shot: Option<usize>,
    pub frame: Option<usize>,
    pub hint: Option<String>,
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.scene, self.message)?;
        if let Some(ref hint) = self.hint {
            write!(f, "{hint}")?;
        }
        Ok(())
    }
}

impl std::error::Error for SceneError {}

/// Extract a 1-based line number from a Luau error string (e.g. `scene.luau:42: ...` or `line 42`).
pub fn extract_luau_line(err: &str) -> Option<usize> {
    for line in err.lines() {
        let bytes = line.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if b == b':' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                let mut end = i + 1;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if (end == bytes.len() || matches!(bytes[end], b':' | b' ' | b')' | b','))
                    && let Ok(n) = line[i + 1..end].parse::<usize>()
                    && n > 0
                {
                    return Some(n);
                }
            }
        }
        if let Some(pos) = line.to_ascii_lowercase().find("line ") {
            let rest = &line[pos + 5..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<usize>()
                && n > 0
            {
                return Some(n);
            }
        }
    }
    None
}

pub(super) fn format_luau_error(name: &str, source: &str, err: mlua::Error) -> Error {
    format_luau_error_at(name, source, err, None, None)
}

pub(super) fn format_luau_error_at(
    name: &str,
    source: &str,
    err: mlua::Error,
    shot: Option<usize>,
    frame: Option<usize>,
) -> Error {
    let raw = err.to_string();
    let mut hint = String::new();
    if raw.contains("Expected") && source.contains("!=") {
        hint.push_str("\nhint: Luau uses `~=` instead of `!=` for inequality.");
    }
    if raw.contains("Expected") && source.contains("//") {
        hint.push_str("\nhint: Luau uses `--` for line comments (not `//`).");
    }
    if raw.contains("attempt to modify a readonly table") {
        hint.push_str(
            "\nhint: Globals are read-only in the Luau sandbox; declare variables with `local`.",
        );
    }
    if raw.contains("bad argument `self`")
        || raw.contains("expected userdata of type 'LuaScene'")
        || raw.contains("expected vector")
        || raw.contains("invalid argument")
        || raw.contains("nil")
    {
        let uses_dot_call = [
            "scene.box(",
            "scene.ball(",
            "scene.sky(",
            "scene.ground(",
            "scene.camera(",
            "scene.group(",
            "scene.model(",
            "scene.cylinder(",
            "scene.cone(",
            "scene.capsule(",
            "scene.mannequin(",
            "scene.tri(",
            "scene.quad(",
            "scene.tube(",
            "scene.arrow(",
        ]
        .iter()
        .any(|pat| source.contains(pat));
        if uses_dot_call {
            hint.push_str(
                "\nhint: Call scene methods with a colon (`scene:box(...)`, `scene:camera(...)`), not a dot.",
            );
        }
    }
    let line = extract_luau_line(&raw);
    let scene_label = match (frame, shot) {
        (Some(f), Some(s)) => format!("{name} (frame {f}, shot {s})"),
        (Some(f), None) => format!("{name} (frame {f})"),
        _ => name.to_string(),
    };
    Error::new(SceneError {
        scene: scene_label,
        message: raw,
        line,
        shot,
        frame,
        hint: (!hint.is_empty()).then_some(hint),
    })
}
