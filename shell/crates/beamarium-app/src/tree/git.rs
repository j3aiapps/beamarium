//! What git says about the folder's files, for the tree's colors and marks. It runs the `git`
//! program, so it reads any repository git itself can read.

use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitState {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

impl GitState {
    pub fn letter(self) -> &'static str {
        match self {
            GitState::Modified => "M",
            GitState::Added => "A",
            GitState::Deleted => "D",
            GitState::Renamed => "R",
            GitState::Untracked => "U",
            GitState::Conflicted => "!",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            GitState::Modified => "Changed since the last commit",
            GitState::Added => "Added to the next commit",
            GitState::Deleted => "Deleted",
            GitState::Renamed => "Renamed",
            GitState::Untracked => "Not in git yet",
            GitState::Conflicted => "Has merge conflicts",
        }
    }
}

/// Changed and untracked files by path.
#[derive(Debug, Default, PartialEq)]
pub struct Status(BTreeMap<PathBuf, GitState>);

impl Status {
    /// A file's own state; a folder is `Modified` when anything under it has a state.
    pub fn of(&self, path: &Path, folder: bool) -> Option<GitState> {
        if !folder {
            return self.0.get(path).copied();
        }
        let after = (Bound::Excluded(path), Bound::Unbounded);
        let (next, _) = self.0.range::<Path, _>(after).next()?;
        next.starts_with(path).then_some(GitState::Modified)
    }
}

fn git(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// The states of the files under `dir`. Empty outside a repository or without git.
pub fn status(dir: &Path) -> Status {
    let listed = git(
        dir,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ],
    );
    // Paths come relative to the repository's top; the prefix is `dir` from there.
    let prefix = git(dir, &["rev-parse", "--show-prefix"]);
    let (Some(listed), Some(prefix)) = (listed, prefix) else {
        return Status::default();
    };
    let prefix = String::from_utf8_lossy(&prefix).trim_end().to_owned();
    let mut files = BTreeMap::new();
    let mut entries = listed.split(|b| *b == 0).filter(|e| e.len() > 3);
    while let Some(entry) = entries.next() {
        let state = match (entry[0], entry[1]) {
            (b'?', b'?') => GitState::Untracked,
            (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => GitState::Conflicted,
            (b'R', _) => {
                // A rename names its old path in the next entry.
                entries.next();
                GitState::Renamed
            }
            (b'A', _) => GitState::Added,
            (b'D', _) | (_, b'D') => GitState::Deleted,
            _ => GitState::Modified,
        };
        let path = String::from_utf8_lossy(&entry[3..]);
        if let Some(inside) = path.strip_prefix(&prefix) {
            files.insert(dir.join(inside), state);
        }
    }
    Status(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output();
        assert!(out.unwrap().status.success(), "{args:?}");
    }

    #[test]
    fn files_and_folders_report_their_state() {
        let keep = tempfile::tempdir().unwrap();
        let top = keep.path();
        std::fs::create_dir_all(top.join("app/lib")).unwrap();
        std::fs::create_dir_all(top.join("app/lib-extra")).unwrap();
        run(top, &["init", "-q"]);
        std::fs::write(top.join("app/lib/a.ex"), "a\n").unwrap();
        std::fs::write(top.join("app/lib-extra/same.ex"), "s\n").unwrap();
        std::fs::write(top.join("app/gone.ex"), "g\n").unwrap();
        std::fs::write(top.join("outside.ex"), "o\n").unwrap();
        run(top, &["add", "."]);
        let me = ["-c", "user.name=t", "-c", "user.email=t@t"];
        run(top, &[&me[..], &["commit", "-qm", "first"]].concat());
        std::fs::write(top.join("app/lib/a.ex"), "a b\n").unwrap();
        std::fs::write(top.join("app/lib/new.ex"), "n\n").unwrap();
        std::fs::remove_file(top.join("app/gone.ex")).unwrap();
        std::fs::write(top.join("outside.ex"), "changed\n").unwrap();

        // The tree's folder is below the repository's top.
        let dir = top.join("app");
        let status = status(&dir);
        assert_eq!(
            status.of(&dir.join("lib/a.ex"), false),
            Some(GitState::Modified)
        );
        assert_eq!(
            status.of(&dir.join("lib/new.ex"), false),
            Some(GitState::Untracked)
        );
        assert_eq!(
            status.of(&dir.join("gone.ex"), false),
            Some(GitState::Deleted)
        );
        assert_eq!(status.of(&dir.join("lib-extra/same.ex"), false), None);
        assert_eq!(status.of(&dir.join("lib"), true), Some(GitState::Modified));
        assert_eq!(status.of(&dir.join("lib-extra"), true), None);
        assert_eq!(status.0.len(), 3, "nothing from outside the folder");
    }

    #[test]
    fn outside_a_repository_there_is_nothing() {
        let keep = tempfile::tempdir().unwrap();
        std::fs::write(keep.path().join("x.ex"), "x").unwrap();
        // A parent of the temp folder could be a repository; then the file is untracked.
        let status = status(keep.path());
        assert!(matches!(
            status.of(&keep.path().join("x.ex"), false),
            None | Some(GitState::Untracked)
        ));
    }
}
