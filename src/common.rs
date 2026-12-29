//! Shared low-level contract types and atomic I/O helpers with no upward crate dependencies.

use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// JSON schema version emitted by CLI commands and structured validation reports.
pub const SCHEMA_VERSION: u32 = 1;

/// Serializable description of a GPU adapter (or CPU fallback sentinel).
#[derive(Clone, Debug, Serialize)]
pub struct AdapterReport {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
    pub is_fallback: bool,
}

/// Output pixel format shared between render/postprod GPU readback and the video writer.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum VideoPixelFormat {
    #[default]
    Rgba,
    Nv12,
}

impl VideoPixelFormat {
    pub fn frame_bytes(self, width: u32, height: u32) -> usize {
        let px = (width as usize) * (height as usize);
        match self {
            Self::Rgba => px * 4,
            Self::Nv12 => px + px / 2,
        }
    }
}

#[inline]
pub(crate) fn round3_f32(v: f32) -> f32 {
    (v * 1000.0).round() / 1000.0
}

#[inline]
pub(crate) fn round3_f64(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TmpCleanup<'a>(&'a Path, bool);

impl Drop for TmpCleanup<'_> {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_file(self.0);
        }
    }
}

/// Write a file atomically via a temp sibling in the same directory and `rename`,
/// removing the temporary file automatically if `write_fn` fails.
pub fn write_file_atomic<F>(path: &Path, write_fn: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{stem}.tmp-{}-{seq}{ext}", std::process::id());
    let tmp_path = path.with_file_name(tmp_name);
    let mut guard = TmpCleanup(&tmp_path, false);

    write_fn(&tmp_path)?;
    std::fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "failed to move atomic temp file {} to {}",
            tmp_path.display(),
            path.display()
        )
    })?;
    guard.1 = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::bail;

    #[test]
    fn write_file_atomic_replaces_and_cleans_up_on_error() {
        let dir = std::env::temp_dir().join(format!("mg-render-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.json");

        write_file_atomic(&target, |tmp| {
            std::fs::write(tmp, b"{\"ok\":true}")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"ok\":true}");

        let err = write_file_atomic(&target, |tmp| {
            std::fs::write(tmp, b"partial")?;
            bail!("boom");
        });
        assert!(err.is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"ok\":true}");
        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(entries.len(), 1, "temp file must be cleaned up on error");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
