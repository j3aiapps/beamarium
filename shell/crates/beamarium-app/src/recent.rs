//! The projects opened lately, newest first, kept in `recent.json` in the data folder.

use std::path::{Path, PathBuf};

/// The most projects the list keeps.
const KEPT: usize = 8;

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("recent.json")
}

/// The list as saved. A missing or damaged file is an empty list.
pub fn load(data_dir: &Path) -> Vec<PathBuf> {
    std::fs::read(file(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save(data_dir: &Path, list: &[PathBuf]) {
    let Ok(bytes) = serde_json::to_vec_pretty(list) else {
        return;
    };
    let tmp = data_dir.join("recent.json.tmp");
    if std::fs::create_dir_all(data_dir).is_ok() && std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(tmp, file(data_dir));
    }
}

/// `list` with `folder` at its head, once, and cut to the size kept.
pub fn with(mut list: Vec<PathBuf>, folder: &Path) -> Vec<PathBuf> {
    list.retain(|other| other != folder);
    list.insert(0, folder.to_path_buf());
    list.truncate(KEPT);
    list
}

/// Notes that `folder` was opened.
pub fn opened(data_dir: &Path, folder: &Path) {
    save(data_dir, &with(load(data_dir), folder));
}

/// Takes `folder` off the list, as when it is gone from the disk.
pub fn forget(data_dir: &Path, folder: &Path) {
    let mut list = load(data_dir);
    list.retain(|other| other != folder);
    save(data_dir, &list);
}

/// A path for showing, with the home folder as `~`.
pub fn shown(path: &Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if path.starts_with(&home) => {
            format!("~/{}", path.strip_prefix(&home).unwrap_or(path).display())
        }
        _ => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_project_is_first_and_listed_once() {
        let mut list = Vec::new();
        for name in ["a", "b", "a", "c"] {
            list = with(list, Path::new(name));
        }
        assert_eq!(list, [Path::new("c"), Path::new("a"), Path::new("b")]);
        for n in 0..20 {
            list = with(list, Path::new(&format!("p{n}")));
        }
        assert_eq!(list.len(), KEPT);
        assert_eq!(list[0], Path::new("p19"));
    }

    #[test]
    fn the_list_survives_a_save_and_forgets_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).is_empty());
        opened(dir.path(), Path::new("/work/one"));
        opened(dir.path(), Path::new("/work/two"));
        assert_eq!(
            load(dir.path()),
            [Path::new("/work/two"), Path::new("/work/one")]
        );
        forget(dir.path(), Path::new("/work/two"));
        assert_eq!(load(dir.path()), [Path::new("/work/one")]);
        std::fs::write(file(dir.path()), "not json").unwrap();
        assert!(load(dir.path()).is_empty());
    }
}
