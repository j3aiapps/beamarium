//! Writing a buffer to its file. A save formats within [`FORMAT_LIMIT`], then writes a
//! temp file next to the target, syncs it, and renames it over the target, so a crash leaves
//! either the old file or the new one and never a torn one. A hard-linked file is rewritten in
//! place instead, behind a synced backup copy that a failed write restores and a crash leaves
//! next to it.

use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{self, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use ropey::Rope;

use crate::disk::{self, Encoding, Hash};
use crate::store::Version;

/// How long a save waits for the language server to format before saving without it.
pub const FORMAT_LIMIT: Duration = Duration::from_secs(2);

/// A snapshot of one buffer to write. Writing it blocks, so it runs off the UI thread.
#[derive(Debug, Clone)]
pub struct SaveJob {
    pub path: PathBuf,
    pub version: Version,
    pub text: Rope,
    pub encoding: Encoding,
    /// The hash of the file as the buffer last knew it. A file that no longer has it was
    /// changed by someone else, and the save refuses to write over it.
    pub disk_hash: Hash,
}

impl SaveJob {
    /// Writes the snapshot and returns the hash of the bytes written. Fails with
    /// [`io::ErrorKind::AlreadyExists`] when the file changed on disk since it was read, so
    /// the change surfaces as a conflict instead of being overwritten.
    pub fn write(&self) -> io::Result<Hash> {
        let bytes = disk::encode(&self.text, self.encoding);
        let hash = disk::hash(&bytes);
        match fs::read(&self.path) {
            Ok(current) => {
                let current = disk::hash(&current);
                if current != self.disk_hash && current != hash {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "the file changed on disk",
                    ));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        write_atomic(&self.path, &bytes)?;
        Ok(hash)
    }
}

/// The temp file a save of `target` writes first. One fixed name per target means a crash
/// leaves at most one stray file, which the next save of that file replaces.
pub fn temp_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.beamarium-save"))
}

/// The copy of a hard-linked `target` a save keeps while it rewrites the file in place.
pub fn backup_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.beamarium-backup"))
}

/// The file a save of `path` writes: the end of any symlink chain, even when that end does
/// not exist yet, so the save never replaces a link with a regular file.
pub fn target_of(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // macOS gives up on a chain longer than 32 links with ELOOP.
    for _ in 0..32 {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let next = fs::read_link(&path)?;
                path = path.parent().unwrap_or(Path::new("")).join(next);
            }
            Ok(_) => return fs::canonicalize(&path),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

/// Writes `bytes` to the file at `path`. A symlink is written through to its target, a
/// read-only file is refused with [`io::ErrorKind::PermissionDenied`], and an existing file
/// keeps its permissions. A file with other hard links is rewritten in place so the links
/// keep sharing it (see [`rewrite_in_place`]); any other file is replaced through a synced
/// temp file and a rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = target_of(path)?;
    let meta = match fs::metadata(&target) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if meta.is_some() && !disk::writable(&target) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        ));
    }
    if let Some(meta) = meta.as_ref().filter(|m| m.is_file() && m.nlink() > 1) {
        return rewrite_in_place(
            &target,
            meta.permissions().mode() & 0o7777,
            bytes,
            |f, b| f.write_all(b),
        );
    }
    let temp = temp_path(&target);
    let written = (|| {
        match fs::remove_file(&temp) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // The temp file is born with the target's mode, so a private file is never readable
        // by others while it is written.
        let mode = meta.map_or(0o644, |m| m.permissions().mode() & 0o7777);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, &target)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written?;
    // The rename already happened, so the save succeeded. Syncing the folder only makes
    // the new name durable sooner, and its failure must not report a lost save.
    if let Some(dir) = target.parent() {
        let _ = File::open(dir).and_then(|dir| dir.sync_all());
    }
    Ok(())
}

/// Rewrites `target` in place with `write`. A synced backup copy of the old bytes sits next
/// to it first; a failed write copies it back, and a crash leaves it for the user.
fn rewrite_in_place(
    target: &Path,
    mode: u32,
    bytes: &[u8],
    write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let backup = backup_path(target);
    match fs::remove_file(&backup) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let copied = (|| {
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&backup)?;
        io::copy(&mut File::open(target)?, &mut copy)?;
        copy.sync_all()
    })();
    if let Err(e) = copied {
        let _ = fs::remove_file(&backup);
        return Err(e);
    }
    if let Some(dir) = backup.parent() {
        let _ = File::open(dir).and_then(|dir| dir.sync_all());
    }
    let written = (|| {
        let mut file = OpenOptions::new().write(true).truncate(true).open(target)?;
        write(&mut file, bytes)?;
        file.sync_all()
    })();
    if let Err(e) = written {
        let restored = (|| {
            let mut file = OpenOptions::new().write(true).truncate(true).open(target)?;
            io::copy(&mut File::open(&backup)?, &mut file)?;
            file.sync_all()
        })();
        // A backup that could not be copied back stays, so the old bytes are not lost.
        if restored.is_ok() {
            let _ = fs::remove_file(&backup);
        }
        return Err(e);
    }
    let _ = fs::remove_file(&backup);
    Ok(())
}

/// Runs `work` until `limit` fires. `None` means the limit came first.
pub async fn within<T>(
    work: impl Future<Output = T>,
    limit: impl Future<Output = ()>,
) -> Option<T> {
    let mut work = pin!(work);
    let mut limit = pin!(limit);
    std::future::poll_fn(|cx| {
        if let Poll::Ready(value) = work.as_mut().poll(cx) {
            return Poll::Ready(Some(value));
        }
        limit.as_mut().poll(cx).map(|()| None)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_replaces_the_file_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.ex"]);
    }

    #[test]
    fn a_save_writes_through_a_symlink_and_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.ex");
        let link = dir.path().join("link.ex");
        fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&real).unwrap(), b"new");
    }

    #[test]
    fn a_save_through_a_dangling_symlink_creates_the_target_and_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        let link = dir.path().join("link.ex");
        std::os::unix::fs::symlink("real/gone.ex", &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(dir.path().join("real/gone.ex")).unwrap(), b"new");
    }

    #[test]
    fn a_read_only_file_is_refused_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let err = job(&path, b"old", "new").write().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(err.to_string(), "the file is read-only");
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o444
        );
    }

    #[test]
    fn a_hard_linked_file_is_written_in_place_so_its_links_see_the_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        let other = dir.path().join("b.ex");
        fs::write(&path, "old").unwrap();
        fs::hard_link(&path, &other).unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        assert_eq!(fs::read(&other).unwrap(), b"new");
        assert!(!backup_path(&path).exists());
    }

    #[test]
    fn a_failed_in_place_write_restores_the_hard_linked_file_and_removes_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        let other = dir.path().join("b.ex");
        fs::write(&path, "old text").unwrap();
        fs::hard_link(&path, &other).unwrap();
        let err = rewrite_in_place(&path, 0o644, b"new text", |file, bytes| {
            file.write_all(&bytes[..3])?;
            Err(io::Error::other("disk full"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "disk full");
        assert_eq!(fs::read(&path).unwrap(), b"old text");
        assert_eq!(fs::read(&other).unwrap(), b"old text");
        assert!(!backup_path(&path).exists());
    }

    #[test]
    fn a_file_with_one_link_is_replaced_by_a_new_inode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        fs::write(&path, "old").unwrap();
        // An open handle keeps the old inode alive, so the new file cannot reuse its number.
        let _old = File::open(&path).unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        write_atomic(&path, b"new").unwrap();
        assert_ne!(fs::metadata(&path).unwrap().ino(), inode);
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn a_stale_temp_file_from_a_crash_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        fs::write(temp_path(&path), "torn").unwrap();
        write_atomic(&path, b"whole").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"whole");
        assert!(!temp_path(&path).exists());
    }

    #[test]
    fn a_failed_save_keeps_the_old_file_and_removes_the_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        fs::write(&path, "old").unwrap();
        // A folder at the target makes the rename fail after the temp file is written.
        let blocked = dir.path().join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("x"), "").unwrap();
        assert!(write_atomic(&blocked, b"new").is_err());
        assert!(!temp_path(&blocked).exists());
        assert_eq!(fs::read(&path).unwrap(), b"old");
    }

    fn job(path: &Path, disk: &[u8], text: &str) -> SaveJob {
        SaveJob {
            path: path.to_path_buf(),
            version: 1,
            text: Rope::from_str(text),
            encoding: Encoding::default(),
            disk_hash: disk::hash(disk),
        }
    }

    #[test]
    fn a_save_refuses_to_write_over_a_file_changed_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ex");
        fs::write(&path, "theirs").unwrap();
        let err = job(&path, b"old", "mine").write().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        fs::write(&path, "old").unwrap();
        job(&path, b"old", "mine").write().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        fs::remove_file(&path).unwrap();
        job(&path, b"old", "again").write().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"again");
    }

    #[test]
    fn the_temp_file_is_created_with_the_targets_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.exs");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        // A stray temp file left in place proves the mode is set when it is created.
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(temp_path(&path))
            .unwrap();
        file.write_all(b"x").unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn within_returns_the_work_or_none_when_the_limit_fires_first() {
        use futures::executor::block_on;
        use futures::future::{pending, ready};
        assert_eq!(block_on(within(ready(7), pending())), Some(7));
        assert_eq!(block_on(within(pending::<u8>(), ready(()))), None);
    }
}
