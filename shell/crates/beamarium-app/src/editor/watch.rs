//! Watches the workspace folder and wakes the UI with the paths that changed.
//!
//! A burst of events, a branch checkout say, collapses into one set of paths and one wake,
//! so the UI thread never queues an event per file.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use notify::{RecursiveMode, Watcher as _};

/// Folders whose churn is build output or tooling state, never a file the user edits.
pub const IGNORED_DIRS: &[&str] = &[
    ".git",
    "_build",
    "deps",
    "node_modules",
    ".elixir_ls",
    ".expert",
    ".beamarium",
];

pub fn ignored(root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components().any(|c| match c {
        Component::Normal(name) => IGNORED_DIRS.iter().any(|d| name == *d),
        _ => false,
    }) || path
        .file_name()
        .is_some_and(|n| n.to_string_lossy().ends_with(".beamarium-save"))
}

/// Stops watching when dropped.
pub struct Watch {
    root: PathBuf,
    watcher: Mutex<notify::RecommendedWatcher>,
    /// Folders outside `root` watched because an open file lives in them.
    outside: Mutex<BTreeSet<PathBuf>>,
    pending: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl Watch {
    /// Calls `wake` from the watcher's thread when the first path of a new batch arrives.
    pub fn start(root: &Path, wake: impl Fn() + Send + 'static) -> notify::Result<Watch> {
        let pending = Arc::new(Mutex::new(BTreeSet::new()));
        let batch = pending.clone();
        let root_for_events = root.to_path_buf();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                let mut batch = batch.lock().unwrap_or_else(|e| e.into_inner());
                let was_empty = batch.is_empty();
                batch.extend(
                    event
                        .paths
                        .into_iter()
                        .filter(|p| !ignored(&root_for_events, p)),
                );
                if was_empty && !batch.is_empty() {
                    drop(batch);
                    wake();
                }
            })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(Watch {
            root: root.to_path_buf(),
            watcher: Mutex::new(watcher),
            outside: Mutex::default(),
            pending,
        })
    }

    /// Makes sure changes to `file` arrive. A symlink in the folder can open a file that
    /// lives elsewhere, and FSEvents reports changes under the file's real path, so the
    /// folder holding it is watched too.
    pub fn cover(&self, file: &Path) {
        let Some(dir) = file.parent().filter(|_| !file.starts_with(&self.root)) else {
            return;
        };
        let mut outside = self.outside.lock().unwrap_or_else(|e| e.into_inner());
        if outside.contains(dir) {
            return;
        }
        let mut watcher = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        match watcher.watch(dir, RecursiveMode::NonRecursive) {
            Ok(()) => {
                outside.insert(dir.to_path_buf());
            }
            Err(e) => eprintln!("beamarium: cannot watch {}: {e}", dir.display()),
        }
    }

    pub fn take(&self) -> BTreeSet<PathBuf> {
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_output_and_save_temp_files_are_ignored() {
        let root = Path::new("/w");
        assert!(ignored(root, Path::new("/w/_build/dev/lib/a.beam")));
        assert!(ignored(root, Path::new("/w/apps/a/deps/x/mix.exs")));
        assert!(ignored(root, Path::new("/w/lib/.a.ex.beamarium-save")));
        assert!(!ignored(root, Path::new("/w/lib/a.ex")));
        assert!(!ignored(
            Path::new("/w/deps"),
            Path::new("/w/deps/lib/a.ex")
        ));
    }

    #[test]
    fn a_covered_file_outside_the_folder_reports_its_changes() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (root, elsewhere) = (base.join("root"), base.join("elsewhere"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let file = elsewhere.join("a.ex");
        std::fs::write(&file, "old").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let watch = Watch::start(&root, move || {
            let _ = tx.send(());
        })
        .unwrap();
        watch.cover(&file);
        watch.cover(&root.join("inside.ex"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            // FSEvents may start after the first write, so keep writing until one arrives.
            std::fs::write(&file, "new").unwrap();
            let _ = rx.recv_timeout(std::time::Duration::from_millis(300));
            if watch.take().contains(&file) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no event for {}",
                file.display()
            );
        }
    }
}
