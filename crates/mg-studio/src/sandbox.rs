//! Sandboxed workspace file listing and atomic read/write helpers for `mg-studio`.

use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mg_render::assets::AssetRegistry;
use mg_render::common::write_file_atomic;

use crate::session::{EditableFileEntry, MAX_EDITABLE_FILE_BYTES};

pub(crate) fn main_file_rel(scene_canon: &Path, scene_root: &Path) -> String {
    scene_canon
        .strip_prefix(scene_root)
        .unwrap_or(scene_canon)
        .to_string_lossy()
        .replace('\\', "/")
}

pub(crate) fn resolve_editable_path(
    registry: &AssetRegistry,
    scene_root: &Path,
    req_path: &str,
) -> Result<(PathBuf, String)> {
    let trimmed = req_path.trim();
    if trimmed.is_empty() {
        bail!("empty file path");
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("path must be relative and stay inside the scene sandbox");
    }
    let ext = rel
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "luau" | "wgsl" | "json" | "srt" | "vtt") {
        bail!("unsupported editable extension '.{ext}'");
    }
    for root in registry.allowed_roots() {
        let candidate = root.join(rel);
        if candidate.exists() {
            let canon = std::fs::canonicalize(&candidate)?;
            let canon_root = std::fs::canonicalize(root)?;
            if canon.starts_with(&canon_root) && canon.is_file() {
                let display = canon
                    .strip_prefix(scene_root)
                    .unwrap_or(&canon)
                    .to_string_lossy()
                    .replace('\\', "/");
                return Ok((canon, display));
            }
        }
    }
    bail!("file not found in scene sandbox: {trimmed}");
}

pub(crate) fn list_editable_files(
    registry: &AssetRegistry,
    scene_canon: &Path,
    scene_root: &Path,
) -> Vec<EditableFileEntry> {
    let mut seen = BTreeSet::new();
    let main_rel = main_file_rel(scene_canon, scene_root);
    let mut out = vec![EditableFileEntry {
        path: main_rel.clone(),
        is_main: true,
        kind: "luau".to_string(),
    }];
    seen.insert(scene_canon.to_path_buf());

    let mut push_if_editable = |p: &Path| {
        let Ok(canon) = std::fs::canonicalize(p) else {
            return;
        };
        if !canon.is_file() || !seen.insert(canon.clone()) {
            return;
        }
        if !canon.starts_with(scene_root) {
            return;
        }
        let ext = canon
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if matches!(ext.as_str(), "luau" | "wgsl" | "json" | "srt" | "vtt")
            && let Ok(rel) = canon.strip_prefix(scene_root)
        {
            out.push(EditableFileEntry {
                path: rel.to_string_lossy().replace('\\', "/"),
                is_main: false,
                kind: ext,
            });
        }
    };

    for dep in registry.dependency_paths() {
        push_if_editable(&dep);
    }
    if let Ok(entries) = std::fs::read_dir(scene_root) {
        for e in entries.flatten() {
            push_if_editable(&e.path());
        }
    }
    let shaders_dir = scene_root.join("shaders");
    if let Ok(entries) = std::fs::read_dir(shaders_dir) {
        for e in entries.flatten() {
            push_if_editable(&e.path());
        }
    }
    out
}

pub(crate) fn read_sandboxed_file(
    registry: &AssetRegistry,
    scene_root: &Path,
    req_path: &str,
) -> Result<(String, String)> {
    let (canon, display) = resolve_editable_path(registry, scene_root, req_path)?;
    let meta = std::fs::metadata(&canon)?;
    if meta.len() as usize > MAX_EDITABLE_FILE_BYTES {
        bail!("file exceeds {MAX_EDITABLE_FILE_BYTES} bytes limit");
    }
    let content = std::fs::read_to_string(&canon)?;
    Ok((display, content))
}

pub(crate) fn write_sandboxed_file(
    registry: &AssetRegistry,
    scene_root: &Path,
    req_path: &str,
    content: &str,
) -> Result<String> {
    if content.len() > MAX_EDITABLE_FILE_BYTES {
        bail!("content exceeds {MAX_EDITABLE_FILE_BYTES} bytes limit");
    }
    let (canon, display) = resolve_editable_path(registry, scene_root, req_path)?;
    write_file_atomic(&canon, |tmp| {
        std::fs::write(tmp, content.as_bytes()).context("write temp file")?;
        Ok(())
    })?;
    Ok(display)
}
