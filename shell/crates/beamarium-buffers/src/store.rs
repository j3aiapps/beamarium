use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};

use ropey::Rope;

use crate::disk::{DiskRead, Encoding, Hash, Loaded};
use crate::save::SaveJob;

/// Counts every change to one buffer. The editor has no version of its own.
pub type Version = u64;

/// How many deltas each buffer keeps for mapping positions from older versions.
pub const DELTA_LIMIT: usize = 500;

/// Who asked for an edit, which decides what happens when it is stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Keystrokes apply on the UI thread at the current version, so they are never stale.
    Typing,
    /// On `Stale` the save goes ahead without formatting.
    Format,
    /// On `Stale` the action is asked for again at the new version.
    CodeAction,
    /// On `Stale` the conflict goes back to the agent, which proposes again.
    Agent,
    /// A clean buffer takes the disk text. A dirty one raises Keep mine or Take disk.
    Disk,
}

/// Replace the bytes in `range` of the text at the edit's base version with `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    Stale {
        current: Version,
    },
    NotOpen,
    /// The edits overlap, run past the end, or split a character.
    Invalid,
}

/// One replaced range, in the text as it was just before this change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub start: usize,
    pub old_end: usize,
    pub new_end: usize,
}

/// One version step and the changes it made, in the order they applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delta {
    pub version: Version,
    pub origin: Origin,
    pub changes: Vec<Change>,
}

/// An accepted edit. `edits` are sorted last to first, the order the editor must apply them
/// in so each range still means what it meant at the base version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub version: Version,
    pub edits: Vec<Edit>,
}

/// The file changed on disk while the buffer had unsaved edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub disk: Loaded,
}

/// What an edit event from the editor turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observed {
    /// The editor applying an edit the store already accepted.
    Echo,
    Typed(Version),
    /// The editor's text no longer matched the store's, so the store took the editor's.
    Resynced(Version),
}

/// What a disk read means for the buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskOutcome {
    /// The file holds what the store last wrote or loaded, or no text changed.
    Unchanged,
    /// A clean buffer took the disk text. The editor must apply these edits.
    Reloaded(Applied),
    /// A dirty buffer now shows Keep mine or Take disk.
    Conflict,
    /// The read is from before a newer edit or save. Read the file again.
    Stale,
    /// A save is writing the file. Read it again once the save finishes.
    Deferred,
    NotOpen,
}

/// Why the last save or reload of a file failed. Each kind clears on its own evidence.
#[derive(Debug, Clone)]
enum Failure {
    /// Clears on the next disk read the store takes.
    Reload(String),
    /// Clears on a successful save, or on a disk read that finds a read-only file writable.
    Save(String),
}

#[derive(Debug, Clone)]
pub struct Buffer {
    text: Rope,
    version: Version,
    /// The text the file holds as far as the buffer knows. The buffer is dirty when its text
    /// differs, so undoing back to it clears the dirty mark.
    saved_text: Rope,
    /// Whether `text` differed from `saved_text` at a version, so renders skip the compare.
    /// Cleared whenever `saved_text` changes.
    dirty: Cell<Option<(Version, bool)>>,
    encoding: Encoding,
    read_only: bool,
    /// Why the last save or reload of this file failed. A successful save and a settled
    /// conflict clear either kind.
    error: Option<Failure>,
    /// The bytes the store last loaded, wrote, or was told to keep, by hash.
    disk_hash: Hash,
    conflict: Option<Conflict>,
    deltas: VecDeque<Delta>,
    /// Changes the store accepted and the editor has yet to report back, in order.
    echo: VecDeque<Change>,
    /// The text a save is writing, and whether another save was asked for meanwhile.
    writing: Option<(Rope, bool)>,
    /// Bumped when a save starts and when it ends.
    generation: u64,
}

impl Buffer {
    fn new(loaded: Loaded) -> Buffer {
        let text = Rope::from_str(&loaded.text);
        Buffer {
            saved_text: text.clone(),
            dirty: Cell::new(None),
            text,
            version: 0,
            encoding: loaded.encoding,
            read_only: loaded.read_only,
            error: None,
            disk_hash: loaded.hash,
            conflict: None,
            deltas: VecDeque::new(),
            echo: VecDeque::new(),
            writing: None,
            generation: 0,
        }
    }

    pub fn text(&self) -> &Rope {
        &self.text
    }

    pub fn version(&self) -> Version {
        self.version
    }

    pub fn is_dirty(&self) -> bool {
        if let Some((version, dirty)) = self.dirty.get()
            && version == self.version
        {
            return dirty;
        }
        #[cfg(test)]
        COMPARES.set(COMPARES.get() + 1);
        let dirty = self.text.len() != self.saved_text.len() || self.text != self.saved_text;
        self.dirty.set(Some((self.version, dirty)));
        dirty
    }

    fn set_saved(&mut self, text: Rope) {
        self.saved_text = text;
        self.dirty.set(None);
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn error(&self) -> Option<&str> {
        match &self.error {
            Some(Failure::Reload(e) | Failure::Save(e)) => Some(e),
            None => None,
        }
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    pub fn conflict(&self) -> Option<&Conflict> {
        self.conflict.as_ref()
    }

    /// Whether the editor has yet to report edits the store accepted, so its text still
    /// trails the store's.
    pub fn awaiting_echo(&self) -> bool {
        !self.echo.is_empty()
    }

    pub fn is_saving(&self) -> bool {
        self.writing.is_some()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The deltas after `version`, oldest first. `None` when `version` is older than the
    /// deltas kept, or newer than the buffer.
    pub fn deltas_since(&self, version: Version) -> Option<impl Iterator<Item = &Delta>> {
        let oldest_base = self.deltas.front().map_or(self.version, |d| d.version - 1);
        (oldest_base..=self.version)
            .contains(&version)
            .then(|| self.deltas.iter().filter(move |d| d.version > version))
    }

    fn record(&mut self, origin: Origin, changes: Vec<Change>) -> Version {
        self.version += 1;
        if self.deltas.len() == DELTA_LIMIT {
            self.deltas.pop_front();
        }
        self.deltas.push_back(Delta {
            version: self.version,
            origin,
            changes,
        });
        self.version
    }
}

/// Every open buffer, keyed by its file's path. One file has one buffer.
#[derive(Debug, Default)]
pub struct BufferStore {
    buffers: BTreeMap<PathBuf, Buffer>,
}

impl BufferStore {
    pub fn new() -> BufferStore {
        BufferStore::default()
    }

    /// Opens a buffer for `path` unless one is open, and returns its version.
    pub fn open(&mut self, path: &Path, loaded: Loaded) -> Version {
        self.buffers
            .entry(path.to_path_buf())
            .or_insert_with(|| Buffer::new(loaded))
            .version
    }

    pub fn close(&mut self, path: &Path) {
        self.buffers.remove(path);
    }

    pub fn get(&self, path: &Path) -> Option<&Buffer> {
        self.buffers.get(path)
    }

    pub fn is_open(&self, path: &Path) -> bool {
        self.buffers.contains_key(path)
    }

    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.buffers.keys()
    }

    /// The one way to change buffer text. `edits` are byte ranges in the text at
    /// `base_version` and must not overlap. Edits that are not typing reach the editor
    /// through [`crate::lsp_edits::apply`], and the store expects the editor to report them
    /// back through [`BufferStore::observe`].
    pub fn edit(
        &mut self,
        path: &Path,
        base_version: Version,
        edits: Vec<Edit>,
        origin: Origin,
    ) -> Result<Applied, EditError> {
        let buffer = self.buffers.get_mut(path).ok_or(EditError::NotOpen)?;
        if base_version != buffer.version {
            return Err(EditError::Stale {
                current: buffer.version,
            });
        }
        let edits: Vec<Edit> = edits
            .into_iter()
            .filter(|e| !(e.range.is_empty() && e.text.is_empty()))
            .collect();
        if edits.is_empty() {
            return Ok(Applied {
                version: buffer.version,
                edits,
            });
        }
        // Applied last to first. At one offset a replace goes first, then inserts in reverse
        // input order, so inserts at one position land in the order they were given (as LSP
        // requires) and come before the replaced text.
        let edits: Vec<Edit> = {
            let mut indexed: Vec<(usize, Edit)> = edits.into_iter().enumerate().collect();
            indexed.sort_by_key(|(i, e)| std::cmp::Reverse((e.range.start, e.range.end, *i)));
            indexed.into_iter().map(|(_, e)| e).collect()
        };
        let len = buffer.text.len();
        let valid = edits.windows(2).all(|w| w[1].range.end <= w[0].range.start)
            && edits.iter().all(|e| {
                e.range.start <= e.range.end
                    && e.range.end <= len
                    && buffer.text.is_char_boundary(e.range.start)
                    && buffer.text.is_char_boundary(e.range.end)
            });
        if !valid {
            return Err(EditError::Invalid);
        }
        let changes: Vec<Change> = edits
            .iter()
            .map(|e| Change {
                start: e.range.start,
                old_end: e.range.end,
                new_end: e.range.start + e.text.len(),
            })
            .collect();
        for edit in &edits {
            buffer.text.remove(edit.range.clone());
            buffer.text.insert(edit.range.start, &edit.text);
        }
        if origin != Origin::Typing {
            buffer.echo.extend(changes.iter().copied());
        }
        let version = buffer.record(origin, changes);
        Ok(Applied { version, edits })
    }

    /// Takes one edit the editor reports, with the editor's text after it. An edit the
    /// store sent is matched off as its echo. Anything else is typing. The store then holds
    /// the editor's own rope, so the two share memory and cannot drift apart.
    pub fn observe(&mut self, path: &Path, change: Change, after: &Rope) -> Option<Observed> {
        let buffer = self.buffers.get_mut(path)?;
        let observed = if buffer.echo.front() == Some(&change) {
            buffer.echo.pop_front();
            Observed::Echo
        } else if change.start == change.old_end && change.start == change.new_end {
            return Some(Observed::Echo);
        } else {
            let text = after
                .try_slice(change.start..change.new_end)
                .ok()
                .map(|s| s.to_string());
            let typed = match (buffer.echo.is_empty(), text) {
                (true, Some(text)) => self.edit(
                    path,
                    self.buffers[path].version,
                    vec![Edit {
                        range: change.start..change.old_end,
                        text,
                    }],
                    Origin::Typing,
                ),
                _ => Err(EditError::Invalid),
            };
            let buffer = self.buffers.get_mut(path)?;
            match typed {
                Ok(applied) if buffer.text.len() == after.len() => Observed::Typed(applied.version),
                _ => {
                    let old_end = buffer.text.len();
                    buffer.echo.clear();
                    Observed::Resynced(buffer.record(
                        Origin::Typing,
                        vec![Change {
                            start: 0,
                            old_end,
                            new_end: after.len(),
                        }],
                    ))
                }
            }
        };
        let buffer = self.buffers.get_mut(path)?;
        buffer.text = after.clone();
        Some(observed)
    }

    /// Decides what a disk read means. See [`DiskOutcome`].
    pub fn disk_changed(&mut self, path: &Path, read: DiskRead) -> DiskOutcome {
        let Some(buffer) = self.buffers.get_mut(path) else {
            return DiskOutcome::NotOpen;
        };
        if buffer.writing.is_some() {
            return DiskOutcome::Deferred;
        }
        if read.generation != buffer.generation {
            return DiskOutcome::Stale;
        }
        let became_writable = buffer.read_only && !read.loaded.read_only;
        buffer.read_only = read.loaded.read_only;
        if matches!(buffer.error, Some(Failure::Reload(_)))
            || (became_writable && matches!(buffer.error, Some(Failure::Save(_))))
        {
            buffer.error = None;
        }
        if read.loaded.hash == buffer.disk_hash {
            buffer.conflict = None;
            return DiskOutcome::Unchanged;
        }
        if buffer.is_dirty() {
            if read.base_version == buffer.version && read.edit.is_none() {
                // The file now holds exactly the buffer's text.
                buffer.set_saved(buffer.text.clone());
                buffer.disk_hash = read.loaded.hash;
                buffer.encoding = read.loaded.encoding;
                buffer.conflict = None;
                return DiskOutcome::Unchanged;
            }
            buffer.conflict = Some(Conflict { disk: read.loaded });
            return DiskOutcome::Conflict;
        }
        if read.base_version != buffer.version {
            return DiskOutcome::Stale;
        }
        let edits = read.edit.into_iter().collect();
        let applied = match self.edit(path, read.base_version, edits, Origin::Disk) {
            Ok(applied) => applied,
            Err(_) => return DiskOutcome::Stale,
        };
        let buffer = self.buffers.get_mut(path).expect("edit found it");
        buffer.set_saved(buffer.text.clone());
        buffer.disk_hash = read.loaded.hash;
        buffer.encoding = read.loaded.encoding;
        if applied.edits.is_empty() {
            DiskOutcome::Unchanged
        } else {
            DiskOutcome::Reloaded(applied)
        }
    }

    /// Keeps the buffer's text over the conflicting disk text. The buffer stays dirty, and
    /// the next save writes over the file.
    pub fn keep_mine(&mut self, path: &Path) {
        if let Some(buffer) = self.buffers.get_mut(path)
            && let Some(conflict) = buffer.conflict.take()
        {
            buffer.disk_hash = conflict.disk.hash;
            buffer.set_saved(Rope::from_str(&conflict.disk.text));
            buffer.error = None;
        }
    }

    /// Replaces the buffer's text with the conflicting disk text. The buffer is clean after.
    pub fn take_disk(&mut self, path: &Path) -> Option<Applied> {
        let buffer = self.buffers.get_mut(path)?;
        let Conflict { disk } = buffer.conflict.take()?;
        // Equal text bumps no version. Anything else is one whole replacement: diffing here
        // would scan a large file on the UI thread.
        let edits = if buffer.text == disk.text.as_str() {
            vec![]
        } else {
            vec![Edit {
                range: 0..buffer.text.len(),
                text: disk.text,
            }]
        };
        let applied = self
            .edit(path, self.buffers[path].version, edits, Origin::Disk)
            .ok()?;
        let buffer = self.buffers.get_mut(path)?;
        buffer.set_saved(buffer.text.clone());
        buffer.disk_hash = disk.hash;
        buffer.encoding = disk.encoding;
        buffer.error = None;
        Some(applied)
    }

    /// Records why reading the file failed. It shows until a read succeeds, a save
    /// succeeds, or the user settles a conflict.
    pub fn reload_failed(&mut self, path: &Path, error: String) {
        if let Some(buffer) = self.buffers.get_mut(path) {
            buffer.error = Some(Failure::Reload(error));
        }
    }

    /// Starts a save of the current text. `None` when no buffer is open, or when a save is
    /// already writing; that save starts another once it finishes.
    pub fn begin_save(&mut self, path: &Path) -> Option<SaveJob> {
        let buffer = self.buffers.get_mut(path)?;
        if let Some((_, again)) = &mut buffer.writing {
            *again = true;
            return None;
        }
        buffer.writing = Some((buffer.text.clone(), false));
        buffer.generation += 1;
        Some(SaveJob {
            path: path.to_path_buf(),
            version: buffer.version,
            text: buffer.text.clone(),
            encoding: buffer.encoding,
            disk_hash: buffer.disk_hash,
        })
    }

    /// Records how a save ended. Returns whether another save was asked for while this one
    /// wrote. A successful save also settles any conflict, since the user chose their text.
    pub fn finish_save(&mut self, path: &Path, result: Result<Hash, String>) -> bool {
        let Some(buffer) = self.buffers.get_mut(path) else {
            return false;
        };
        let Some((written, again)) = buffer.writing.take() else {
            return false;
        };
        buffer.generation += 1;
        match result {
            Ok(hash) => {
                buffer.set_saved(written);
                buffer.disk_hash = hash;
                buffer.conflict = None;
                buffer.error = None;
            }
            Err(e) => buffer.error = Some(Failure::Save(e)),
        }
        again
    }
}

#[cfg(test)]
thread_local! {
    static COMPARES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dirty_mark_is_compared_once_per_version_and_saved_text() {
        let path = Path::new("/w/a.ex");
        let mut store = BufferStore::new();
        store.open(path, crate::disk::decode(b"a").unwrap());
        let edit = |store: &mut BufferStore, text: &str| {
            let version = store.get(path).unwrap().version();
            store
                .edit(
                    path,
                    version,
                    vec![Edit {
                        range: 0..0,
                        text: text.into(),
                    }],
                    Origin::Typing,
                )
                .unwrap();
        };
        let compares = |store: &BufferStore| {
            let before = COMPARES.get();
            for _ in 0..3 {
                store.get(path).unwrap().is_dirty();
            }
            COMPARES.get() - before
        };
        assert_eq!(compares(&store), 1);
        edit(&mut store, "b");
        assert_eq!(compares(&store), 1);
        assert!(store.get(path).unwrap().is_dirty());
        store.begin_save(path).unwrap();
        store.finish_save(path, Ok(crate::disk::hash(b"ba")));
        assert_eq!(compares(&store), 1);
        assert!(!store.get(path).unwrap().is_dirty());
    }
}
