//! Opt-in symlink-safe filesystem root guard for CLI/MCP/Studio path checks.
//!
//! Resolves symlinks (including dangling links) on a target path and its existing ancestors,
//! then collapses `.` and `..` across the non-existent tail so neither existing inputs nor
//! newly-created output files can escape configured allowed roots.

use std::path::{Component, Path, PathBuf};

/// Environment variable naming allowed root directories (separated like `PATH`).
pub const ROOT_ENV: &str = "MG_RENDER_ROOT";

const MAX_SYMLINK_HOPS: usize = 40;

/// Parse allowed roots from explicit CLI flags, falling back to `MG_RENDER_ROOT`.
///
/// An empty return value means unrestricted (callers decide whether to enforce a root).
pub fn parse_roots_from(cli_roots: &[PathBuf], env_value: Option<&str>) -> Vec<PathBuf> {
    if !cli_roots.is_empty() {
        return cli_roots.iter().map(|p| canonical_or_lex(p)).collect();
    }
    match env_value {
        Some(raw) if !raw.trim().is_empty() => std::env::split_paths(raw)
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| canonical_or_lex(&p))
            .collect(),
        _ => Vec::new(),
    }
}

fn canonical_or_lex(p: &Path) -> PathBuf {
    canonical_path(p).unwrap_or_else(|_| normalize_lexically(p))
}

/// Resolve symlinks (including dangling links) on `p` and its ancestors, then collapse
/// `.` and `..` across the remaining non-existent tail.
pub fn canonical_path(p: &Path) -> Result<PathBuf, String> {
    let mut abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    for _ in 0..MAX_SYMLINK_HOPS {
        let mut cur = abs.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        let next = loop {
            if let Ok(real) = std::fs::canonicalize(cur) {
                let mut out = real;
                for part in tail.iter().rev() {
                    out.push(part);
                }
                return Ok(normalize_lexically(&out));
            }
            if let Ok(meta) = std::fs::symlink_metadata(cur)
                && meta.file_type().is_symlink()
            {
                let target = std::fs::read_link(cur)
                    .map_err(|e| format!("cannot read symlink '{}': {e}", cur.display()))?;
                let mut next = if target.is_absolute() {
                    target
                } else {
                    cur.parent().unwrap_or_else(|| Path::new("")).join(target)
                };
                for part in tail.iter().rev() {
                    next.push(part);
                }
                break normalize_lexically(&next);
            }
            match (cur.parent(), cur.components().next_back()) {
                (Some(parent), Some(Component::Normal(name))) => {
                    tail.push(name.to_os_string());
                    cur = parent;
                }
                (Some(parent), Some(Component::ParentDir)) => {
                    tail.push(std::ffi::OsString::from(".."));
                    cur = parent;
                }
                (Some(parent), Some(Component::CurDir)) => {
                    cur = parent;
                }
                _ => {
                    return Ok(normalize_lexically(&abs));
                }
            }
        };
        abs = next;
    }
    Err(format!(
        "too many symlink redirects while resolving '{}'",
        p.display()
    ))
}

/// Lexically normalize `.` and `..` without touching the filesystem.
pub fn normalize_lexically(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Prefix(pre) => out.push(pre.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(name) => out.push(name),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Check that `path` resolves inside at least one root in `roots`.
///
/// When `roots` is empty, access is unrestricted and `Ok(canonical_path(path))` is returned.
pub fn check_inside_roots(roots: &[PathBuf], path: &Path, what: &str) -> Result<PathBuf, String> {
    let resolved = canonical_path(path)?;
    if roots.is_empty() {
        return Ok(resolved);
    }
    for root in roots {
        let root_resolved = canonical_or_lex(root);
        if resolved.starts_with(&root_resolved) {
            return Ok(resolved);
        }
    }
    let list = roots
        .iter()
        .map(|r| r.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "{what} '{}' escapes allowed root(s): [{list}]",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mg_render_fs_roots_{name}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir temp");
        dir
    }

    #[test]
    fn allows_nested_nonexistent_output_and_blocks_traversal() {
        let root = temp_dir("basic");
        let roots = vec![root.clone()];

        let ok_out = root.join("renders/sub/out.mp4");
        assert!(check_inside_roots(&roots, &ok_out, "output").is_ok());

        let esc = root.join("renders/../../etc/passwd");
        assert!(check_inside_roots(&roots, &esc, "output").is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn blocks_dangling_symlink_escape() {
        let root = temp_dir("symlink_root");
        let outside = temp_dir("symlink_outside");
        let link = root.join("escape_link");
        std::os::unix::fs::symlink(outside.join("nonexistent_dir"), &link).expect("symlink");

        let roots = vec![root.clone()];
        let target = link.join("evil.png");
        let err = check_inside_roots(&roots, &target, "output").expect_err("must reject escape");
        assert!(err.contains("escapes allowed root"), "got: {err}");

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn parse_roots_falls_back_to_env() {
        let root = temp_dir("env");
        let parsed = parse_roots_from(&[], Some(root.to_str().expect("utf8")));
        assert_eq!(parsed.len(), 1);
        assert!(check_inside_roots(&parsed, &root.join("a.png"), "output").is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }
}
