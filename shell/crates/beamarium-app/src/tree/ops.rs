//! What the file tree does to the disk: make a file or a folder, rename one, move one to
//! the Trash. Each returns a message fit to show under the tree when it cannot.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewKind {
    File,
    Folder,
}

/// A typed name as a relative path. `a/b.ex` is allowed and makes the folders on the way;
/// anything that would leave the folder it is typed in is not.
fn relative(name: &str) -> Result<&Path, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Type a name.".into());
    }
    let path = Path::new(name);
    let inside = path.components().all(|c| matches!(c, Component::Normal(_)));
    if !inside {
        return Err(format!("{name} is not a name inside this folder."));
    }
    Ok(path)
}

/// Makes a new empty file or a folder named `name` in `dir`. Never replaces what exists.
pub fn create(dir: &Path, name: &str, kind: NewKind) -> Result<PathBuf, String> {
    let path = dir.join(relative(name)?);
    if path.symlink_metadata().is_ok() {
        return Err(format!("{} already exists.", name.trim()));
    }
    let failed = |e: std::io::Error| format!("Could not make {}: {e}", name.trim());
    match kind {
        NewKind::Folder => std::fs::create_dir_all(&path).map_err(failed)?,
        NewKind::File => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(failed)?;
            }
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(failed)?;
        }
    }
    Ok(path)
}

/// Renames `path` to `name` in the same folder. Never replaces what exists, but a change of
/// letter case alone goes through on a file system that ignores case.
pub fn rename(path: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    let single = relative(name)?.components().count() == 1;
    let Some(dir) = path.parent().filter(|_| single) else {
        return Err(format!("{name} is not a name inside this folder."));
    };
    let target = dir.join(name);
    if target == path {
        return Ok(target);
    }
    let same_file = match (std::fs::canonicalize(&target), std::fs::canonicalize(path)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if target.symlink_metadata().is_ok() && !same_file {
        return Err(format!("{name} already exists."));
    }
    std::fs::rename(path, &target).map_err(|e| format!("Could not rename to {name}: {e}"))?;
    Ok(target)
}

/// Moves `path` to the Trash, where Finder's Put Back restores it.
#[cfg(target_os = "macos")]
pub fn trash(path: &Path) -> Result<(), String> {
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use std::os::unix::ffi::OsStrExt as _;

    let bytes = path.as_os_str().as_bytes();
    // SAFETY: plain Foundation calls with valid arguments. `fileURLWithFileSystemRepresentation`
    // copies the NUL-terminated path, and every object used here is autoreleased or borrowed.
    let moved = unsafe {
        let c_path = std::ffi::CString::new(bytes).map_err(|e| e.to_string())?;
        let url: *mut AnyObject = msg_send![
            class!(NSURL),
            fileURLWithFileSystemRepresentation: c_path.as_ptr(),
            isDirectory: Bool::new(path.is_dir()),
            relativeToURL: std::ptr::null::<AnyObject>(),
        ];
        let manager: *mut AnyObject = msg_send![class!(NSFileManager), defaultManager];
        let moved: Bool = msg_send![
            manager,
            trashItemAtURL: url,
            resultingItemURL: std::ptr::null_mut::<*mut AnyObject>(),
            error: std::ptr::null_mut::<*mut AnyObject>(),
        ];
        moved.as_bool()
    };
    if moved {
        Ok(())
    } else {
        Err(format!(
            "Could not move {} to the Trash.",
            path.file_name().unwrap_or_default().to_string_lossy()
        ))
    }
}

#[cfg(not(target_os = "macos"))]
pub fn trash(path: &Path) -> Result<(), String> {
    Err(format!("No Trash to move {} to.", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        (dir, root)
    }

    #[test]
    fn a_new_file_is_empty_and_makes_the_folders_on_its_way() {
        let (_keep, root) = root();
        let made = create(&root, " lib/deep/a.ex ", NewKind::File).unwrap();
        assert_eq!(made, root.join("lib/deep/a.ex"));
        assert_eq!(std::fs::read_to_string(&made).unwrap(), "");
        let folder = create(&root, "test/support", NewKind::Folder).unwrap();
        assert!(folder.is_dir());
    }

    #[test]
    fn a_new_file_never_replaces_one_that_exists() {
        let (_keep, root) = root();
        std::fs::write(root.join("a.ex"), "kept").unwrap();
        let error = create(&root, "a.ex", NewKind::File).unwrap_err();
        assert_eq!(error, "a.ex already exists.");
        assert_eq!(std::fs::read_to_string(root.join("a.ex")).unwrap(), "kept");
    }

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        let (_keep, root) = root();
        for name in ["", "  ", "../x.ex", "/tmp/x.ex", "a/../../x.ex", "."] {
            assert!(create(&root, name, NewKind::File).is_err(), "{name:?}");
        }
        std::fs::write(root.join("a.ex"), "").unwrap();
        for name in ["", "b/c.ex", "../b.ex"] {
            assert!(rename(&root.join("a.ex"), name).is_err(), "{name:?}");
        }
        assert!(root.join("a.ex").exists());
    }

    #[test]
    fn a_rename_moves_the_file_and_never_replaces_another() {
        let (_keep, root) = root();
        std::fs::write(root.join("a.ex"), "a").unwrap();
        std::fs::write(root.join("b.ex"), "b").unwrap();
        let error = rename(&root.join("a.ex"), "b.ex").unwrap_err();
        assert_eq!(error, "b.ex already exists.");
        assert_eq!(std::fs::read_to_string(root.join("b.ex")).unwrap(), "b");
        let moved = rename(&root.join("a.ex"), "c.ex").unwrap();
        assert_eq!(moved, root.join("c.ex"));
        assert!(!root.join("a.ex").exists());
        assert_eq!(std::fs::read_to_string(moved).unwrap(), "a");
    }

    #[test]
    fn a_rename_can_change_only_the_letter_case() {
        let (_keep, root) = root();
        std::fs::write(root.join("readme.md"), "r").unwrap();
        let moved = rename(&root.join("readme.md"), "README.md").unwrap();
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["README.md"]);
        assert_eq!(std::fs::read_to_string(moved).unwrap(), "r");
    }
}
