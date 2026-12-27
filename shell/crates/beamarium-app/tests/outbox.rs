use std::path::Path;

use beamarium_app::outbox::{Outbox, Reported};
use beamarium_buffers::{BufferStore, Change, Edit, Origin, Rope, disk};
use beamarium_lsp::TextChange;

const PATH: &str = "/w/lib/a.ex";

fn open(text: &str) -> BufferStore {
    let mut store = BufferStore::new();
    store.open(Path::new(PATH), disk::decode(text.as_bytes()).unwrap());
    store
}

/// What the editor does: applies `range -> text` to its own rope and reports it.
fn editor_edit(
    store: &mut BufferStore,
    outbox: &mut Outbox,
    editor: &mut Rope,
    range: std::ops::Range<usize>,
    text: &str,
) {
    editor.remove(range.clone());
    editor.insert(range.start, text);
    let change = Change {
        start: range.start,
        old_end: range.end,
        new_end: range.start + text.len(),
    };
    let observed = store.observe(Path::new(PATH), change, editor);
    let reported = Reported {
        start: change.start,
        old_end: change.old_end,
        new_end: change.new_end,
    };
    outbox.queue(Path::new(PATH), observed, reported, editor);
}

/// The server's view: `text` with `changes` applied in order.
fn apply(text: &str, changes: &[TextChange]) -> String {
    let mut rope = Rope::from_str(text);
    for change in changes {
        match &change.range {
            Some(range) => {
                rope.remove(range.clone());
                rope.insert(range.start, &change.text);
            }
            None => rope = Rope::from_str(&change.text),
        }
    }
    rope.to_string()
}

#[test]
fn each_typed_edit_is_one_change_at_the_new_version() {
    let mut store = open("ab");
    let mut outbox = Outbox::default();
    let mut editor = Rope::from_str("ab");
    editor_edit(&mut store, &mut outbox, &mut editor, 1..1, "😀");
    let ready = outbox
        .take(Path::new(PATH), store.get(Path::new(PATH)))
        .unwrap();
    assert_eq!(ready.version, 1);
    assert_eq!(
        ready.changes,
        [TextChange {
            range: Some(1..1),
            text: "😀".into()
        }]
    );
    assert_eq!(ready.text.to_string(), "a😀b");
    assert!(
        outbox
            .take(Path::new(PATH), store.get(Path::new(PATH)))
            .is_none(),
        "nothing is sent twice"
    );
}

#[test]
fn a_format_waits_for_all_its_echoes_and_goes_as_one_change() {
    let path = Path::new(PATH);
    let mut store = open("a  b  c");
    let mut outbox = Outbox::default();
    let mut editor = Rope::from_str("a  b  c");
    let applied = store
        .edit(
            path,
            0,
            vec![
                Edit {
                    range: 1..3,
                    text: " ".into(),
                },
                Edit {
                    range: 4..6,
                    text: " ".into(),
                },
            ],
            Origin::Format,
        )
        .unwrap();
    let mut edits = applied.edits.iter();
    let first = edits.next().unwrap();
    editor_edit(
        &mut store,
        &mut outbox,
        &mut editor,
        first.range.clone(),
        &first.text,
    );
    assert!(
        outbox.take(path, store.get(path)).is_none(),
        "the editor still trails the store"
    );
    let second = edits.next().unwrap();
    editor_edit(
        &mut store,
        &mut outbox,
        &mut editor,
        second.range.clone(),
        &second.text,
    );
    let ready = outbox.take(path, store.get(path)).unwrap();
    assert_eq!(ready.version, 1);
    assert_eq!(ready.changes.len(), 2);
    assert_eq!(apply("a  b  c", &ready.changes), "a b c");
    assert_eq!(ready.text.to_string(), "a b c");
}

#[test]
fn a_closed_file_drops_what_was_queued() {
    let path = Path::new(PATH);
    let mut store = open("ab");
    let mut outbox = Outbox::default();
    let mut editor = Rope::from_str("ab");
    editor_edit(&mut store, &mut outbox, &mut editor, 0..0, "x");
    store.close(path);
    assert!(outbox.take(path, store.get(path)).is_none());
    let store = open("ab");
    assert!(outbox.take(path, store.get(path)).is_none());
}
