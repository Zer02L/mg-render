//! Polling filesystem watcher for `.luau` scenes and transitive dependencies.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

pub struct FileWatcher {
    root: PathBuf,
    scene: PathBuf,
    extra_deps: Vec<PathBuf>,
    mtimes: HashMap<PathBuf, SystemTime>,
    last_poll: Instant,
}

impl FileWatcher {
    pub fn new(scene: PathBuf, extra_deps: Vec<PathBuf>) -> Self {
        let root = scene
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut w = Self {
            root,
            scene,
            extra_deps,
            mtimes: HashMap::new(),
            last_poll: Instant::now(),
        };
        let _ = w.snapshot();
        w
    }

    pub fn set_extra_deps(&mut self, deps: Vec<PathBuf>) {
        self.extra_deps = deps;
        let _ = self.snapshot();
    }

    fn walk_dir(dir: &Path, depth: usize, map: &mut HashMap<PathBuf, SystemTime>) {
        if depth > 8 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name();
            let name_s = name.to_string_lossy();
            if p.is_dir() {
                if matches!(
                    name_s.as_ref(),
                    ".git" | "target" | "renders" | "node_modules" | "dist"
                ) {
                    continue;
                }
                Self::walk_dir(&p, depth + 1, map);
                continue;
            }
            let ext = p
                .extension()
                .and_then(|x| x.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if matches!(
                ext.as_str(),
                "luau" | "wgsl" | "glb" | "srt" | "vtt" | "json" | "svg" | "png" | "wav" | "mp3"
            ) && let Ok(m) = e.metadata().and_then(|m| m.modified())
            {
                map.insert(p, m);
            }
        }
    }

    fn snapshot(&mut self) -> HashMap<PathBuf, SystemTime> {
        let mut map = HashMap::new();
        if let Ok(m) = std::fs::metadata(&self.scene).and_then(|m| m.modified()) {
            map.insert(self.scene.clone(), m);
        }
        Self::walk_dir(&self.root, 0, &mut map);
        for dep in &self.extra_deps {
            if let Ok(m) = std::fs::metadata(dep).and_then(|m| m.modified()) {
                map.insert(dep.clone(), m);
            }
        }
        self.mtimes = map.clone();
        map
    }

    pub fn poll_changed(&mut self) -> bool {
        if self.last_poll.elapsed() < Duration::from_millis(150) {
            return false;
        }
        self.last_poll = Instant::now();
        let prev = self.mtimes.clone();
        let next = self.snapshot();
        prev != next
    }
}
