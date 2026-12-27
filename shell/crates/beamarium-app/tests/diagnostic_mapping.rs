use std::path::Path;

use beamarium_app::diagnostics::{DiagnosticStore, Item};
use beamarium_buffers::disk;
use beamarium_buffers::{BufferStore, Edit, Origin};
use beamarium_lsp::lsp_types::{Diagnostic, Position, Range};

const PATH: &str = "/w/lib/counter.ex";

fn store(text: &str) -> BufferStore {
    let mut store = BufferStore::new();
    store.open(Path::new(PATH), disk::decode(text.as_bytes()).unwrap());
    store
}

fn insert(store: &mut BufferStore, at: usize, text: &str) {
    let path = Path::new(PATH);
    let version = store.get(path).unwrap().version();
    store
        .edit(
            path,
            version,
            vec![Edit {
                range: at..at,
                text: text.into(),
            }],
            Origin::Typing,
        )
        .unwrap();
}

fn item(range: std::ops::Range<usize>, line: u32) -> Item {
    Item {
        range: Some(range),
        diagnostic: Diagnostic {
            range: Range::new(Position::new(line, 0), Position::new(line, 1)),
            message: "broken".into(),
            ..Default::default()
        },
    }
}

/// Each diagnostic's byte range at the buffer's version, as (start, end).
fn ranges(diagnostics: &mut DiagnosticStore, store: &BufferStore) -> Vec<(usize, usize)> {
    let path = Path::new(PATH);
    diagnostics
        .current(path, store.get(path))
        .into_iter()
        .map(|i| {
            let range = i.range.clone().unwrap();
            (range.start, range.end)
        })
        .collect()
}

#[test]
fn a_diagnostic_at_version_3_lands_on_its_text_at_version_6_after_inserts_above_it() {
    let mut buffers = store("defmodule A do\nend\n");
    let path = Path::new(PATH);
    for text in [
        "  def ok, do: 1\n",
        "  def bad(, do: 1\n",
        "  def z, do: 1\n",
    ] {
        let at = "defmodule A do\n".len();
        insert(&mut buffers, at, text);
    }
    assert_eq!(buffers.get(path).unwrap().version(), 3);
    let text = buffers.get(path).unwrap().text().to_string();
    let broken = text.find("bad(").unwrap();
    let mut diagnostics = DiagnosticStore::default();
    diagnostics.publish(path, "expert", Some(3), vec![item(broken..broken + 4, 2)]);
    for _ in 0..3 {
        insert(&mut buffers, 0, "# note\n");
    }
    assert_eq!(buffers.get(path).unwrap().version(), 6);
    let now = buffers.get(path).unwrap().text().to_string();
    let mapped = ranges(&mut diagnostics, &buffers);
    assert_eq!(mapped.len(), 1);
    assert_eq!(&now[mapped[0].0..mapped[0].1], "bad(");
    assert_eq!(mapped[0].0, broken + 3 * "# note\n".len());
}

#[test]
fn typing_inside_a_line_moves_only_what_follows() {
    let mut buffers = store("abc def ghi");
    let path = Path::new(PATH);
    let mut diagnostics = DiagnosticStore::default();
    diagnostics.publish(path, "expert", Some(0), vec![item(4..7, 0)]);
    insert(&mut buffers, 4, "xx");
    insert(&mut buffers, 9, "yy");
    insert(&mut buffers, 11, "!");
    assert_eq!(
        buffers.get(path).unwrap().text().to_string(),
        "abc xxdefyy! ghi"
    );
    assert_eq!(ranges(&mut diagnostics, &buffers), [(6, 9)]);
}

#[test]
fn deleting_the_diagnosed_text_drops_the_diagnostic() {
    let mut buffers = store("abc def ghi");
    let path = Path::new(PATH);
    let mut diagnostics = DiagnosticStore::default();
    diagnostics.publish(path, "expert", Some(0), vec![item(4..7, 0), item(8..11, 0)]);
    buffers
        .edit(
            path,
            0,
            vec![Edit {
                range: 3..7,
                text: String::new(),
            }],
            Origin::Typing,
        )
        .unwrap();
    assert_eq!(ranges(&mut diagnostics, &buffers), [(4, 7)]);
}

#[test]
fn a_set_older_than_the_kept_deltas_waits_for_a_new_publish() {
    let mut buffers = store("x");
    let path = Path::new(PATH);
    let mut diagnostics = DiagnosticStore::default();
    diagnostics.publish(path, "expert", Some(0), vec![item(0..1, 0)]);
    for _ in 0..=beamarium_buffers::DELTA_LIMIT {
        insert(&mut buffers, 0, " ");
    }
    assert!(ranges(&mut diagnostics, &buffers).is_empty());
    assert_eq!(diagnostics.paths().count(), 0);
}

#[test]
fn a_file_published_while_closed_reads_the_servers_utf16_columns_when_opened() {
    let mut diagnostics = DiagnosticStore::default();
    let path = Path::new(PATH);
    let mut closed = item(0..0, 1);
    closed.range = None;
    closed.diagnostic.range = Range::new(Position::new(1, 3), Position::new(1, 4));
    diagnostics.publish(path, "expert", None, vec![closed]);
    assert_eq!(diagnostics.current(path, None)[0].range, None);
    let buffers = store("x\na😀b\n");
    let start = "x\na😀".len();
    assert_eq!(ranges(&mut diagnostics, &buffers), [(start, start + 1)]);
}

#[test]
fn sources_keep_their_own_sets_and_an_empty_publish_clears_one() {
    let buffers = store("abc def");
    let path = Path::new(PATH);
    let mut diagnostics = DiagnosticStore::default();
    diagnostics.publish(path, "expert", Some(0), vec![item(0..3, 0)]);
    diagnostics.publish(path, "build", Some(0), vec![item(4..7, 0)]);
    assert_eq!(ranges(&mut diagnostics, &buffers).len(), 2);
    diagnostics.publish(path, "expert", Some(0), vec![]);
    assert_eq!(ranges(&mut diagnostics, &buffers), [(4, 7)]);
}

#[test]
fn a_completion_typed_past_before_the_next_answer_replaces_the_whole_word() {
    let text = "x = Enum.m\n";
    let mut buffers = store(text);
    let path = Path::new(PATH);
    let word = text.rfind('m').unwrap()..text.find('\n').unwrap();
    let mut anchor = beamarium_app::diagnostics::Anchor {
        path: path.into(),
        version: 0,
        labels: vec!["map".into()],
        ranges: vec![vec![word.clone()]],
    };
    insert(&mut buffers, word.end, "a");
    let buffer = buffers.get(path).unwrap();
    assert!(anchor.follow(buffer));
    let range = anchor.ranges[0][0].clone();
    let mut after = buffer.text().to_string();
    after.replace_range(range, "map");
    assert_eq!(
        after, "x = Enum.map\n",
        "Enter replaces `ma`, not the `m` the server saw"
    );
}

#[test]
fn a_completion_whose_word_was_replaced_cannot_follow() {
    let mut buffers = store("Enum.m\n");
    let path = Path::new(PATH);
    let mut anchor = beamarium_app::diagnostics::Anchor {
        path: path.into(),
        version: 0,
        labels: vec!["map".into()],
        ranges: vec![vec![5..6]],
    };
    buffers
        .edit(
            path,
            0,
            vec![Edit {
                range: 0..7,
                text: "other\n".into(),
            }],
            Origin::Disk,
        )
        .unwrap();
    assert!(!anchor.follow(buffers.get(path).unwrap()));
}
