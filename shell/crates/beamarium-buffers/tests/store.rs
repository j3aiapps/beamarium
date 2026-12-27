use std::path::Path;

use beamarium_buffers::disk::{self, DiskRead, Encoding};
use beamarium_buffers::{
    Applied, BufferStore, Change, DELTA_LIMIT, DiskOutcome, Edit, EditError, Observed, Origin, Rope,
};
use proptest::prelude::*;

const PATH: &str = "/w/lib/a.ex";

fn path() -> &'static Path {
    Path::new(PATH)
}

fn loaded(text: &str) -> disk::Loaded {
    disk::decode(text.as_bytes()).unwrap()
}

/// gpui-component's editor, reduced to what the store sees: it applies an edit to its own
/// rope and reports the change with the text after it.
struct Editor {
    text: Rope,
}

impl Editor {
    fn replace(
        &mut self,
        store: &mut BufferStore,
        range: std::ops::Range<usize>,
        text: &str,
    ) -> Observed {
        self.text.remove(range.clone());
        self.text.insert(range.start, text);
        let change = Change {
            start: range.start,
            old_end: range.end,
            new_end: range.start + text.len(),
        };
        store.observe(path(), change, &self.text).unwrap()
    }

    /// What `lsp_edits::apply` does: each accepted edit in order, each one reported back.
    fn apply(&mut self, store: &mut BufferStore, applied: &Applied) {
        for edit in &applied.edits {
            assert_eq!(
                self.replace(store, edit.range.clone(), &edit.text),
                Observed::Echo
            );
        }
    }
}

fn open(text: &str) -> (BufferStore, Editor) {
    let mut store = BufferStore::new();
    store.open(path(), loaded(text));
    (
        store,
        Editor {
            text: Rope::from_str(text),
        },
    )
}

fn read(store: &BufferStore, disk_text: &str) -> DiskRead {
    let buffer = store.get(path()).unwrap();
    disk::DiskRead {
        base_version: buffer.version(),
        generation: buffer.generation(),
        loaded: loaded(disk_text),
        edit: disk::minimal_edit(buffer.text(), disk_text),
    }
}

fn text(store: &BufferStore) -> String {
    store.get(path()).unwrap().text().to_string()
}

#[test]
fn one_file_has_one_buffer() {
    let (mut store, mut editor) = open("abc");
    editor.replace(&mut store, 3..3, "d");
    store.open(path(), loaded("something else"));
    assert_eq!(text(&store), "abcd");
    assert_eq!(store.paths().count(), 1);
}

#[test]
fn a_symlink_and_the_file_it_points_at_share_one_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("lib/a.ex");
    let link = dir.path().join("a_link.ex");
    std::fs::create_dir(dir.path().join("lib")).unwrap();
    std::fs::write(&real, "a").unwrap();
    std::os::unix::fs::symlink("lib/a.ex", &link).unwrap();
    let mut store = BufferStore::new();
    for asked in [&real, &link] {
        let key = disk::key(asked).unwrap();
        store.open(&key, disk::read(&key).unwrap());
    }
    assert_eq!(store.paths().count(), 1);
    assert_eq!(disk::key(&link).unwrap(), disk::key(&real).unwrap());
}

#[test]
fn typing_counts_versions_and_dirties_the_buffer() {
    let (mut store, mut editor) = open("abc");
    assert!(!store.get(path()).unwrap().is_dirty());
    assert_eq!(editor.replace(&mut store, 1..2, "XY"), Observed::Typed(1));
    assert_eq!(editor.replace(&mut store, 0..0, "é"), Observed::Typed(2));
    assert_eq!(text(&store), "éaXYc");
    assert!(store.get(path()).unwrap().is_dirty());
}

#[test]
fn a_format_at_an_old_version_is_stale_and_changes_nothing() {
    let (mut store, mut editor) = open("defmodule A do end");
    editor.replace(&mut store, 0..0, "#");
    let err = store
        .edit(
            path(),
            0,
            vec![Edit {
                range: 0..3,
                text: "x".into(),
            }],
            Origin::Format,
        )
        .unwrap_err();
    assert_eq!(err, EditError::Stale { current: 1 });
    assert_eq!(text(&store), "#defmodule A do end");
}

#[test]
fn accepted_edits_come_back_from_the_editor_as_echoes_not_typing() {
    let (mut store, mut editor) = open("0123456789");
    let applied = store
        .edit(
            path(),
            0,
            vec![
                Edit {
                    range: 1..2,
                    text: "a".into(),
                },
                Edit {
                    range: 8..9,
                    text: "bbb".into(),
                },
            ],
            Origin::CodeAction,
        )
        .unwrap();
    assert_eq!(applied.version, 1);
    assert_eq!(applied.edits[0].range, 8..9, "last to first");
    editor.apply(&mut store, &applied);
    assert_eq!(store.get(path()).unwrap().version(), 1);
    assert_eq!(editor.replace(&mut store, 0..0, "z"), Observed::Typed(2));
    assert_eq!(text(&store), "z0a234567bbb9");
}

#[test]
fn overlapping_or_split_edits_are_refused() {
    let (mut store, _) = open("héllo");
    let overlap = vec![
        Edit {
            range: 0..3,
            text: "x".into(),
        },
        Edit {
            range: 2..4,
            text: "y".into(),
        },
    ];
    assert_eq!(
        store.edit(path(), 0, overlap, Origin::Format),
        Err(EditError::Invalid)
    );
    let split = vec![Edit {
        range: 2..2,
        text: "x".into(),
    }];
    assert_eq!(
        store.edit(path(), 0, split, Origin::Format),
        Err(EditError::Invalid)
    );
    assert_eq!(text(&store), "héllo");
}

#[test]
fn an_editor_that_drifted_is_taken_as_the_truth() {
    let (mut store, mut editor) = open("abc");
    editor.text = Rope::from_str("totally different");
    let change = Change {
        start: 0,
        old_end: 0,
        new_end: 1,
    };
    assert!(matches!(
        store.observe(path(), change, &editor.text),
        Some(Observed::Resynced(_))
    ));
    assert_eq!(text(&store), "totally different");
}

#[test]
fn a_clean_buffer_reloads_and_a_repeated_event_for_the_same_bytes_is_ignored() {
    let (mut store, mut editor) = open("one\ntwo\n");
    let outcome = store.disk_changed(path(), read(&store, "one\n2\n"));
    let DiskOutcome::Reloaded(applied) = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(
        applied.edits,
        [Edit {
            range: 4..7,
            text: "2".into()
        }]
    );
    editor.apply(&mut store, &applied);
    assert!(!store.get(path()).unwrap().is_dirty());
    assert_eq!(
        store.disk_changed(path(), read(&store, "one\n2\n")),
        DiskOutcome::Unchanged
    );
}

#[test]
fn a_dirty_buffer_raises_a_conflict_and_keep_mine_keeps_the_text_dirty() {
    let (mut store, mut editor) = open("a\n");
    editor.replace(&mut store, 0..0, "mine ");
    assert_eq!(
        store.disk_changed(path(), read(&store, "theirs\n")),
        DiskOutcome::Conflict
    );
    assert_eq!(text(&store), "mine a\n");
    store.keep_mine(path());
    let buffer = store.get(path()).unwrap();
    assert!(buffer.conflict().is_none() && buffer.is_dirty());
    assert_eq!(
        store.disk_changed(path(), read(&store, "theirs\n")),
        DiskOutcome::Unchanged,
        "the kept disk text raises no second banner"
    );
}

#[test]
fn take_disk_replaces_the_text_and_cleans_the_buffer() {
    let (mut store, mut editor) = open("a\r\n");
    editor.replace(&mut store, 0..0, "mine ");
    store.disk_changed(path(), read(&store, "theirs\n"));
    let applied = store.take_disk(path()).unwrap();
    editor.apply(&mut store, &applied);
    let buffer = store.get(path()).unwrap();
    assert_eq!(buffer.text().to_string(), "theirs\n");
    assert!(!buffer.is_dirty() && buffer.conflict().is_none());
    assert_eq!(
        buffer.encoding(),
        Encoding::default(),
        "takes the disk's line breaks too"
    );
}

#[test]
fn a_dirty_buffer_whose_text_reaches_disk_some_other_way_becomes_clean() {
    let (mut store, mut editor) = open("a");
    editor.replace(&mut store, 1..1, "b");
    assert_eq!(
        store.disk_changed(path(), read(&store, "ab")),
        DiskOutcome::Unchanged
    );
    assert!(!store.get(path()).unwrap().is_dirty());
}

#[test]
fn a_disk_read_during_or_across_a_save_is_never_applied() {
    let (mut store, mut editor) = open("old");
    let before = read(&store, "old");
    editor.replace(&mut store, 3..3, "!");
    let job = store.begin_save(path()).unwrap();
    assert_eq!(
        store.disk_changed(path(), read(&store, "elsewhere")),
        DiskOutcome::Deferred
    );
    let during = read(&store, "old");
    let hash = disk::hash(&disk::encode(&job.text, job.encoding));
    assert!(!store.finish_save(path(), Ok(hash)));
    assert_eq!(store.disk_changed(path(), before), DiskOutcome::Stale);
    assert_eq!(
        store.disk_changed(path(), during),
        DiskOutcome::Stale,
        "read before the rename"
    );
    assert_eq!(
        store.disk_changed(path(), read(&store, "old!")),
        DiskOutcome::Unchanged
    );
    assert_eq!(text(&store), "old!");
    assert!(!store.get(path()).unwrap().is_dirty());
}

#[test]
fn a_save_asked_for_during_a_save_runs_once_more_and_typing_meanwhile_stays_dirty() {
    let (mut store, mut editor) = open("a");
    editor.replace(&mut store, 1..1, "b");
    let job = store.begin_save(path()).unwrap();
    editor.replace(&mut store, 2..2, "c");
    assert!(store.begin_save(path()).is_none());
    assert!(store.finish_save(path(), Ok(disk::hash(b"ab"))));
    assert!(store.get(path()).unwrap().is_dirty());
    assert_eq!(job.version, 1);
    let again = store.begin_save(path()).unwrap();
    assert_eq!(again.text.to_string(), "abc");
    assert!(!store.finish_save(path(), Ok(disk::hash(b"abc"))));
    assert!(!store.get(path()).unwrap().is_dirty());
}

#[test]
fn undoing_back_to_the_saved_text_clears_the_dirty_mark() {
    let (mut store, mut editor) = open("a");
    editor.replace(&mut store, 1..1, "b");
    assert!(store.get(path()).unwrap().is_dirty());
    editor.replace(&mut store, 1..2, "");
    assert!(!store.get(path()).unwrap().is_dirty());
    editor.replace(&mut store, 0..1, "c");
    store.begin_save(path()).unwrap();
    store.finish_save(path(), Ok(disk::hash(b"c")));
    editor.replace(&mut store, 0..1, "a");
    assert!(store.get(path()).unwrap().is_dirty());
    editor.replace(&mut store, 0..1, "c");
    assert!(!store.get(path()).unwrap().is_dirty());
}

#[test]
fn a_save_error_belongs_to_its_buffer_and_clears_when_the_conflict_or_a_save_settles_it() {
    let other = Path::new("/w/lib/b.ex");
    let (mut store, mut editor) = open("a");
    store.open(other, loaded("b"));
    editor.replace(&mut store, 1..1, "!");
    store.begin_save(path()).unwrap();
    store.finish_save(
        path(),
        Err("Cannot save a.ex: the file changed on disk".into()),
    );
    assert_eq!(
        store.get(path()).unwrap().error(),
        Some("Cannot save a.ex: the file changed on disk")
    );
    assert_eq!(store.get(other).unwrap().error(), None);

    assert_eq!(
        store.disk_changed(path(), read(&store, "theirs")),
        DiskOutcome::Conflict
    );
    store.keep_mine(path());
    assert_eq!(store.get(path()).unwrap().error(), None);

    store.begin_save(path()).unwrap();
    store.finish_save(path(), Err("Cannot save a.ex: disk full".into()));
    assert_eq!(
        store.disk_changed(path(), read(&store, "again")),
        DiskOutcome::Conflict
    );
    store.take_disk(path()).unwrap();
    assert_eq!(store.get(path()).unwrap().error(), None);

    store.reload_failed(path(), "Cannot reload a.ex: not UTF-8 text".into());
    store.begin_save(path()).unwrap();
    store.finish_save(path(), Ok(disk::hash(b"again")));
    assert_eq!(store.get(path()).unwrap().error(), None);
}

#[test]
fn a_good_read_clears_a_reload_error_and_a_writable_file_clears_a_read_only_save_error() {
    let (mut store, mut editor) = open("a");
    store.reload_failed(path(), "Cannot reload a.ex: not UTF-8 text".into());
    let reloaded = store.disk_changed(path(), read(&store, "b"));
    assert!(matches!(reloaded, DiskOutcome::Reloaded(_)));
    assert_eq!(store.get(path()).unwrap().error(), None);

    let mut locked = read(&store, "b");
    locked.loaded.read_only = true;
    store.disk_changed(path(), locked);
    editor.text = Rope::from_str("b");
    editor.replace(&mut store, 1..1, "!");
    store.begin_save(path()).unwrap();
    store.finish_save(
        path(),
        Err("Cannot save a.ex: the file is read-only".into()),
    );
    let mut still_locked = read(&store, "b");
    still_locked.loaded.read_only = true;
    store.disk_changed(path(), still_locked);
    assert!(store.get(path()).unwrap().error().is_some());
    assert_eq!(
        store.disk_changed(path(), read(&store, "b")),
        DiskOutcome::Unchanged
    );
    assert_eq!(store.get(path()).unwrap().error(), None);

    store.begin_save(path()).unwrap();
    store.finish_save(path(), Err("Cannot save a.ex: disk full".into()));
    store.disk_changed(path(), read(&store, "b"));
    assert_eq!(
        store.get(path()).unwrap().error(),
        Some("Cannot save a.ex: disk full")
    );
}

#[test]
fn a_disk_read_carries_whether_the_file_is_read_only() {
    let (mut store, _) = open("a");
    assert!(!store.get(path()).unwrap().is_read_only());
    let mut same = read(&store, "a");
    same.loaded.read_only = true;
    assert_eq!(store.disk_changed(path(), same), DiskOutcome::Unchanged);
    assert!(store.get(path()).unwrap().is_read_only());
}

#[test]
fn a_failed_save_leaves_the_buffer_dirty() {
    let (mut store, mut editor) = open("a");
    editor.replace(&mut store, 1..1, "b");
    store.begin_save(path()).unwrap();
    store.finish_save(path(), Err("disk full".into()));
    assert!(store.get(path()).unwrap().is_dirty());
}

#[test]
fn inserts_at_one_offset_land_in_the_order_given_and_before_a_replace_there() {
    let (mut store, mut editor) = open("0123456789");
    let edits = vec![
        Edit {
            range: 5..5,
            text: "x".into(),
        },
        Edit {
            range: 5..7,
            text: "R".into(),
        },
        Edit {
            range: 5..5,
            text: "y".into(),
        },
    ];
    let applied = store.edit(path(), 0, edits, Origin::Format).unwrap();
    editor.apply(&mut store, &applied);
    assert_eq!(text(&store), "01234xyR789");
    assert_eq!(editor.text.to_string(), "01234xyR789");
}

#[test]
fn a_disk_read_from_before_an_edit_is_stale_and_never_marks_dirty_text_clean() {
    let (mut store, mut editor) = open("a");
    let old = read(&store, "a!");
    editor.replace(&mut store, 1..1, "b");
    assert_eq!(store.disk_changed(path(), old), DiskOutcome::Conflict);
    assert!(store.get(path()).unwrap().is_dirty());

    let (mut store, mut editor) = open("a");
    let old = read(&store, "a!");
    editor.replace(&mut store, 1..1, "b");
    store.begin_save(path()).unwrap();
    store.finish_save(path(), Ok(disk::hash(b"ab")));
    assert_eq!(store.disk_changed(path(), old), DiskOutcome::Stale);
    assert_eq!(text(&store), "ab");
}

#[test]
fn deltas_are_kept_for_the_last_500_versions() {
    let (mut store, mut editor) = open("");
    for i in 0..DELTA_LIMIT + 20 {
        editor.replace(&mut store, i..i, "x");
    }
    let buffer = store.get(path()).unwrap();
    let version = buffer.version();
    assert!(buffer.deltas_since(version - DELTA_LIMIT as u64).is_some());
    assert!(
        buffer
            .deltas_since(version - DELTA_LIMIT as u64 - 1)
            .is_none()
    );
    let since: Vec<_> = buffer
        .deltas_since(version - 2)
        .unwrap()
        .map(|d| d.version)
        .collect();
    assert_eq!(since, [version - 1, version]);
}

#[derive(Debug, Clone)]
enum Op {
    Type {
        at: usize,
        delete: usize,
        text: &'static str,
    },
    /// A format or code action computed `lag` versions ago.
    Remote {
        origin: Origin,
        lag: u64,
        at: usize,
        delete: usize,
        text: &'static str,
    },
    DiskWrite(&'static str),
    Resolve {
        take: bool,
    },
    SaveStart,
    SaveFinish {
        ok: bool,
    },
}

const PIECES: &[&str] = &["a", "é", "😀", "中", "\n", "do\n  :ok\nend", ""];
const FILES: &[&str] = &["", "x\n", "defmodule A do\nend\n", "中文😀\n", "a\nb\nc\n"];

fn op() -> impl Strategy<Value = Op> {
    let piece = prop::sample::select(PIECES);
    prop_oneof![
        4 => (any::<usize>(), 0..4usize, piece.clone())
            .prop_map(|(at, delete, text)| Op::Type { at, delete, text }),
        2 => (prop::sample::select(&[Origin::Format, Origin::CodeAction][..]), 0..3u64,
              any::<usize>(), 0..6usize, piece)
            .prop_map(|(origin, lag, at, delete, text)| Op::Remote { origin, lag, at, delete, text }),
        1 => prop::sample::select(FILES).prop_map(Op::DiskWrite),
        1 => any::<bool>().prop_map(|take| Op::Resolve { take }),
        1 => Just(Op::SaveStart),
        1 => any::<bool>().prop_map(|ok| Op::SaveFinish { ok }),
    ]
}

/// The rules of design.md's origin table, written as plainly as possible.
#[derive(Debug, Default)]
struct Model {
    text: String,
    version: u64,
    disk: String,
    known_disk: String,
    conflict: Option<String>,
    writing: Option<(u64, String)>,
}

fn boundary(text: &str, at: usize) -> usize {
    let mut at = at % (text.len() + 1);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn span(text: &str, at: usize, delete: usize) -> std::ops::Range<usize> {
    let start = boundary(text, at);
    let end = text[start..]
        .char_indices()
        .nth(delete)
        .map_or(text.len(), |(i, _)| start + i);
    start..end
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn every_edit_follows_the_origin_table(
        initial in prop::sample::select(FILES),
        ops in prop::collection::vec(op(), 1..60),
    ) {
        let (mut store, mut editor) = open(initial);
        let mut model = Model {
            text: initial.into(),
            disk: initial.into(),
            known_disk: initial.into(),
            ..Model::default()
        };
        let mut versions = vec![Rope::from_str(initial)];

        for op in ops {
            match op {
                Op::Type { at, delete, text } => {
                    let range = span(&model.text, at, delete);
                    if range.is_empty() && text.is_empty() {
                        continue;
                    }
                    let observed = editor.replace(&mut store, range.clone(), text);
                    model.text.replace_range(range, text);
                    model.version += 1;
                    prop_assert_eq!(observed, Observed::Typed(model.version), "typing is never stale");
                    versions.push(editor.text.clone());
                }
                Op::Remote { origin, lag, at, delete, text } => {
                    let Some(base) = model.version.checked_sub(lag) else { continue };
                    let old = versions[base as usize].to_string();
                    let range = span(&old, at, delete);
                    let edit = Edit { range: range.clone(), text: text.into() };
                    let result = store.edit(path(), base, vec![edit], origin);
                    if lag > 0 {
                        prop_assert_eq!(result, Err(EditError::Stale { current: model.version }));
                    } else if range.is_empty() && text.is_empty() {
                        prop_assert_eq!(result.unwrap().edits, vec![]);
                    } else {
                        let applied = result.unwrap();
                        editor.apply(&mut store, &applied);
                        model.text.replace_range(range, text);
                        model.version += 1;
                        prop_assert_eq!(applied.version, model.version);
                        versions.push(editor.text.clone());
                    }
                }
                Op::DiskWrite(contents) => {
                    model.disk = contents.into();
                    let outcome = store.disk_changed(path(), read(&store, contents));
                    let dirty = model.text != model.known_disk;
                    if model.writing.is_some() {
                        prop_assert_eq!(outcome, DiskOutcome::Deferred);
                    } else if contents == model.known_disk {
                        prop_assert_eq!(outcome, DiskOutcome::Unchanged);
                        model.conflict = None;
                    } else if dirty && contents == model.text {
                        prop_assert_eq!(outcome, DiskOutcome::Unchanged);
                        model.known_disk = contents.into();
                        model.conflict = None;
                    } else if dirty {
                        prop_assert_eq!(outcome, DiskOutcome::Conflict);
                        model.conflict = Some(contents.into());
                    } else {
                        if contents != model.text {
                            let DiskOutcome::Reloaded(applied) = outcome else {
                                return Err(TestCaseError::fail(format!("{outcome:?}")));
                            };
                            editor.apply(&mut store, &applied);
                            model.version += 1;
                            versions.push(editor.text.clone());
                        } else {
                            prop_assert_eq!(outcome, DiskOutcome::Unchanged);
                        }
                        model.text = contents.into();
                        model.known_disk = contents.into();
                    }
                }
                Op::Resolve { take } => {
                    let Some(theirs) = model.conflict.take() else {
                        prop_assert!(store.take_disk(path()).is_none());
                        continue;
                    };
                    if take {
                        let applied = store.take_disk(path()).unwrap();
                        editor.apply(&mut store, &applied);
                        if theirs != model.text {
                            model.version += 1;
                            versions.push(editor.text.clone());
                        }
                        model.text = theirs.clone();
                    } else {
                        store.keep_mine(path());
                    }
                    model.known_disk = theirs;
                }
                Op::SaveStart => {
                    let job = store.begin_save(path());
                    prop_assert_eq!(job.is_some(), model.writing.is_none());
                    if let Some(job) = job {
                        prop_assert_eq!(job.version, model.version);
                        prop_assert_eq!(job.text.to_string(), model.text.clone());
                        model.writing = Some((job.version, model.text.clone()));
                    }
                }
                Op::SaveFinish { ok } => {
                    let Some((_, written)) = model.writing.take() else { continue };
                    let bytes = disk::encode(&Rope::from_str(&written), store.get(path()).unwrap().encoding());
                    let result = if ok { Ok(disk::hash(&bytes)) } else { Err("failed".into()) };
                    store.finish_save(path(), result);
                    if ok {
                        model.disk = written.clone();
                        model.known_disk = written;
                        model.conflict = None;
                    }
                }
            }

            let buffer = store.get(path()).unwrap();
            prop_assert_eq!(buffer.text().to_string(), model.text.clone());
            prop_assert_eq!(editor.text.to_string(), model.text.clone());
            prop_assert_eq!(buffer.version(), model.version);
            prop_assert_eq!(buffer.is_dirty(), model.text != model.known_disk);
            prop_assert_eq!(buffer.conflict().map(|c| c.disk.text.clone()), model.conflict.clone());
        }
    }
}
