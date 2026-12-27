//! The shell's diagnostics, from every source, for every file.
//!
//! A source publishes a file's diagnostics with the buffer version they describe. The editor
//! clears its diagnostics on every keystroke, so after each edit the store maps every set
//! forward through the deltas [`BufferStore`](beamarium_buffers::BufferStore) recorded and the
//! pane pushes them back. A file that is not open keeps the server's line and column.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use beamarium_buffers::{Buffer, BufferStore, Change, Delta, Version};
use beamarium_lsp::lsp_types::{self, Diagnostic};
use beamarium_lsp::position;
use gpui_component::input::RopeExt as _;

/// One diagnostic. `range` is in bytes of the buffer at its set's version, and `None` until
/// the file is open.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub range: Option<Range<usize>>,
    pub diagnostic: Diagnostic,
}

#[derive(Debug, Clone, Default)]
struct Set {
    version: Option<Version>,
    items: Vec<Item>,
}

/// One row of the Problems tab.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub path: PathBuf,
    /// Where it starts, in the server's line and column.
    pub at: lsp_types::Position,
    /// The line and character column, from 1, as shown.
    pub line: usize,
    pub column: usize,
    pub severity: Option<lsp_types::DiagnosticSeverity>,
    pub message: String,
}

/// What the Problems rows were built from: the store's revision and each file's buffer
/// version.
type Built = (u64, Vec<Option<Version>>);

#[derive(Debug, Default)]
pub struct DiagnosticStore {
    /// Each file's sets, by source.
    files: BTreeMap<PathBuf, BTreeMap<String, Set>>,
    /// Bumped by every publish.
    revision: u64,
    problems: Option<(Built, Vec<Problem>)>,
}

impl DiagnosticStore {
    /// Replaces what `source` reported for `path`. An empty list clears it.
    pub fn publish(
        &mut self,
        path: &Path,
        source: &str,
        version: Option<Version>,
        items: Vec<Item>,
    ) {
        self.revision += 1;
        if items.is_empty() {
            if let Some(sets) = self.files.get_mut(path) {
                sets.remove(source);
                if sets.is_empty() {
                    self.files.remove(path);
                }
            }
            return;
        }
        let set = Set { version, items };
        self.files
            .entry(path.to_path_buf())
            .or_default()
            .insert(source.to_string(), set);
    }

    /// Moves every set of `path` to the buffer's current version, and returns its items. A
    /// set from a version the buffer no longer has deltas for is dropped until its source
    /// publishes again. Without a buffer, the items are returned as published.
    pub fn current(&mut self, path: &Path, buffer: Option<&Buffer>) -> Vec<&Item> {
        let Some(sets) = self.files.get_mut(path) else {
            return vec![];
        };
        if let Some(buffer) = buffer {
            sets.retain(|_, set| rebase(set, buffer));
            if sets.is_empty() {
                self.files.remove(path);
            }
        }
        self.files
            .get(path)
            .into_iter()
            .flat_map(|sets| sets.values())
            .flat_map(|set| &set.items)
            .collect()
    }

    /// Every file with diagnostics.
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.files.keys()
    }

    /// Every diagnostic, by file and line. Rebuilt only after a publish or an edit to a file
    /// with diagnostics, so a render that changed neither costs nothing.
    pub fn problems(&mut self, buffers: &BufferStore) -> &[Problem] {
        let built: Built = (
            self.revision,
            self.files
                .keys()
                .map(|p| buffers.get(p).map(Buffer::version))
                .collect(),
        );
        if self.problems.as_ref().is_none_or(|(b, _)| *b != built) {
            let rows = self.build_problems(buffers);
            // Rebasing can drop sets, which changes the paths; key on what is left.
            let built = (
                self.revision,
                self.files
                    .keys()
                    .map(|p| buffers.get(p).map(Buffer::version))
                    .collect(),
            );
            self.problems = Some((built, rows));
        }
        &self.problems.as_ref().expect("built above").1
    }

    fn build_problems(&mut self, buffers: &BufferStore) -> Vec<Problem> {
        #[cfg(test)]
        BUILDS.set(BUILDS.get() + 1);
        let paths: Vec<PathBuf> = self.files.keys().cloned().collect();
        let mut problems = Vec::new();
        for path in paths {
            let buffer = buffers.get(&path);
            for item in self.current(&path, buffer) {
                let d = &item.diagnostic;
                let (at, line, column) = match (&item.range, buffer) {
                    (Some(range), Some(buffer)) => {
                        let shown = buffer.text().offset_to_position(range.start);
                        (
                            position::to_lsp(buffer.text(), range.start),
                            shown.line as usize + 1,
                            shown.character as usize + 1,
                        )
                    }
                    _ => (
                        d.range.start,
                        d.range.start.line as usize + 1,
                        d.range.start.character as usize + 1,
                    ),
                };
                problems.push(Problem {
                    path: path.clone(),
                    at,
                    line,
                    column,
                    severity: d.severity,
                    message: d.message.clone(),
                });
            }
        }
        problems.sort_by(|a, b| (&a.path, a.line, a.column).cmp(&(&b.path, b.line, b.column)));
        problems
    }
}

/// Where a completion menu's items replace text: for each item, its byte ranges in the
/// buffer at `version`. Typing on while the menu waits for a newer answer moves them along,
/// so Enter replaces the word as typed, not as it was when the server was asked.
#[derive(Debug, Clone, PartialEq)]
pub struct Anchor {
    pub path: PathBuf,
    pub version: Version,
    pub labels: Vec<String>,
    pub ranges: Vec<Vec<Range<usize>>>,
}

impl Anchor {
    /// Moves the ranges to the buffer's version. False when they cannot follow, and the
    /// items no longer say what they would replace.
    pub fn follow(&mut self, buffer: &Buffer) -> bool {
        if self.version == buffer.version() {
            return true;
        }
        let Some(deltas) = buffer.deltas_since(self.version) else {
            return false;
        };
        let deltas: Vec<&Delta> = deltas.collect();
        for ranges in &mut self.ranges {
            for range in ranges.iter_mut() {
                match map_word(range.clone(), deltas.iter().copied()) {
                    Some(mapped) => *range = mapped,
                    None => return false,
                }
            }
        }
        self.version = buffer.version();
        true
    }
}

#[cfg(test)]
thread_local! {
    static BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Maps `set` to the buffer's version. False when it cannot be.
fn rebase(set: &mut Set, buffer: &Buffer) -> bool {
    let now = buffer.version();
    let Some(version) = set.version else {
        // Published while the file was closed: read the server's positions against the text
        // the file was opened with.
        for item in &mut set.items {
            let range = &item.diagnostic.range;
            item.range = Some(
                position::from_lsp(buffer.text(), range.start)
                    ..position::from_lsp(buffer.text(), range.end),
            );
        }
        set.version = Some(now);
        return true;
    };
    if version == now {
        return true;
    }
    let Some(deltas) = buffer.deltas_since(version) else {
        return false;
    };
    let deltas: Vec<&Delta> = deltas.collect();
    set.items.retain_mut(|item| {
        let Some(range) = item.range.clone() else {
            return false;
        };
        item.range = map_range(range, deltas.iter().copied());
        item.range.is_some()
    });
    set.version = Some(now);
    true
}

/// Where `range` lands after `deltas`, applied in order. A range inside a replaced span is
/// gone, since the text it described is. One that straddles an edge shrinks to what is left.
pub fn map_range<'a>(
    range: Range<usize>,
    deltas: impl IntoIterator<Item = &'a Delta>,
) -> Option<Range<usize>> {
    map_with(range, deltas, false)
}

/// Like [`map_range`], but text typed right at the end of `range` joins it, as typing does
/// to the word a completion replaces.
pub fn map_word<'a>(
    range: Range<usize>,
    deltas: impl IntoIterator<Item = &'a Delta>,
) -> Option<Range<usize>> {
    map_with(range, deltas, true)
}

fn map_with<'a>(
    range: Range<usize>,
    deltas: impl IntoIterator<Item = &'a Delta>,
    grows: bool,
) -> Option<Range<usize>> {
    let mut range = range;
    for delta in deltas {
        for change in &delta.changes {
            range = if grows && change.start == range.end && change.old_end == change.start {
                range.start..change.new_end
            } else {
                map_one(range, change)?
            };
        }
    }
    Some(range)
}

fn map_one(range: Range<usize>, change: &Change) -> Option<Range<usize>> {
    let replaced = change.start..change.old_end;
    if !replaced.is_empty() && replaced.start <= range.start && range.end <= replaced.end {
        return None;
    }
    let shift = |offset: usize| offset + change.new_end - change.old_end;
    // Text typed right at the start pushes the range along; text typed right at its end
    // stays outside it.
    let start = if range.start < change.start {
        range.start
    } else if range.start >= change.old_end {
        shift(range.start)
    } else {
        change.new_end
    };
    let end = if range.end <= change.start {
        range.end
    } else if range.end >= change.old_end {
        shift(range.end)
    } else {
        change.start
    };
    Some(start..end.max(start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamarium_buffers::{Edit, Origin, disk};
    use beamarium_lsp::lsp_types::{Position, Range as LspRange};

    #[test]
    fn problems_are_rebuilt_only_after_a_publish_or_an_edit() {
        let path = Path::new("/w/a.ex");
        let mut buffers = BufferStore::new();
        buffers.open(path, disk::decode(b"one\ntwo\n").unwrap());
        let mut store = DiagnosticStore::default();
        let diagnostic = Diagnostic {
            range: LspRange::new(Position::new(1, 0), Position::new(1, 3)),
            message: "bad".into(),
            ..Default::default()
        };
        store.publish(
            path,
            "expert",
            Some(0),
            vec![Item {
                range: Some(4..7),
                diagnostic,
            }],
        );
        let builds = |store: &mut DiagnosticStore, buffers: &BufferStore| {
            let before = BUILDS.get();
            let rows: Vec<usize> = store.problems(buffers).iter().map(|p| p.line).collect();
            (BUILDS.get() - before, rows)
        };
        assert_eq!(builds(&mut store, &buffers), (1, vec![2]));
        assert_eq!(
            builds(&mut store, &buffers),
            (0, vec![2]),
            "nothing changed"
        );
        buffers
            .edit(
                path,
                0,
                vec![Edit {
                    range: 0..0,
                    text: "zero\n".into(),
                }],
                Origin::Typing,
            )
            .unwrap();
        assert_eq!(
            builds(&mut store, &buffers),
            (1, vec![3]),
            "an edit moves the row"
        );
        assert_eq!(builds(&mut store, &buffers), (0, vec![3]));
        store.publish(path, "expert", Some(1), vec![]);
        assert_eq!(
            builds(&mut store, &buffers),
            (1, vec![]),
            "a publish clears it"
        );
    }
}
