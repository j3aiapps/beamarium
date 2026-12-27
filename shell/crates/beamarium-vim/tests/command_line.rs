mod harness;

use beamarium_vim::{Effect, Ex, Mode};
use harness::{ed, run};

fn ex(cmd: &str) -> Vec<Effect> {
    let mut e = ed("|a\nb");
    e.keys(cmd);
    e.log
}

#[test]
fn ex_commands() {
    assert_eq!(ex(":w<CR>"), vec![Effect::Ex(Ex::Write)]);
    assert_eq!(ex(":q<CR>"), vec![Effect::Ex(Ex::Quit)]);
    assert_eq!(ex(":q!<CR>"), vec![Effect::Ex(Ex::ForceQuit)]);
    assert_eq!(ex(":wq<CR>"), vec![Effect::Ex(Ex::WriteQuit)]);
    assert_eq!(ex(":x<CR>"), vec![Effect::Ex(Ex::WriteQuit)]);
    assert_eq!(ex(":noh<CR>"), vec![Effect::Ex(Ex::NoHighlight)]);
    assert_eq!(
        ex(":frob<CR>"),
        vec![Effect::Ex(Ex::Unknown("frob".into()))]
    );
    assert_eq!(ex(": w <CR>"), vec![Effect::Ex(Ex::Write)]);
}

#[test]
fn colon_number_goes_to_that_line() {
    assert_eq!(run("|a\n  b\nc", ":2<CR>"), "a\n  |b\nc");
    assert_eq!(run("|a\nb", ":99<CR>"), "a\n|b");
    assert_eq!(run("a\n|b", ":0<CR>"), "|a\nb");
}

#[test]
fn the_command_line_shows_in_the_status() {
    let mut e = ed("|a");
    e.keys(":wq");
    assert_eq!(e.vim.status(), ":wq");
    e.keys("<BS>");
    assert_eq!(e.vim.status(), ":w");
    e.keys("/");
    assert_eq!(e.vim.status(), ":w/");
}

#[test]
fn esc_and_backspace_on_empty_cancel() {
    let mut e = ed("|a");
    e.keys(":w<Esc>");
    assert_eq!(e.vim.status(), "");
    assert!(e.log.is_empty());
    e.keys(":w<BS><BS>");
    assert_eq!(e.vim.status(), "");
    e.keys("x");
    assert_eq!(e.show(), "|");
}

#[test]
fn search_forward_and_backward_with_wraparound() {
    let text = "|foo bar\nbaz bar\nbar";
    assert_eq!(run(text, "/bar<CR>"), "foo |bar\nbaz bar\nbar");
    assert_eq!(run(text, "/bar<CR>n"), "foo bar\nbaz |bar\nbar");
    assert_eq!(run(text, "/bar<CR>nnn"), "foo |bar\nbaz bar\nbar");
    assert_eq!(run(text, "/bar<CR>N"), "foo bar\nbaz bar\n|bar");
    assert_eq!(run(text, "?bar<CR>"), "foo bar\nbaz bar\n|bar");
    assert_eq!(run(text, "?bar<CR>n"), "foo bar\nbaz |bar\nbar");
    assert_eq!(run(text, "?bar<CR>N"), "foo |bar\nbaz bar\nbar");
    assert_eq!(run(text, "2/bar<CR>"), "foo |bar\nbaz bar\nbar");
    assert_eq!(run(text, "/bar<CR>2n"), "foo bar\nbaz bar\n|bar");
}

#[test]
fn search_is_literal() {
    assert_eq!(run("|a.c abc a.c", "/a.c<CR>"), "a.c abc |a.c");
}

#[test]
fn smartcase() {
    assert_eq!(run("|x Foo foo", "/foo<CR>"), "x |Foo foo");
    assert_eq!(run("|x foo Foo", "/Foo<CR>"), "x foo |Foo");
}

#[test]
fn empty_search_reuses_the_last_pattern() {
    assert_eq!(run("|a x a x", "/x<CR>/<CR>"), "a x a |x");
    assert_eq!(run("|a x a x", "/x<CR>?<CR>"), "a x a |x");
}

#[test]
fn a_missing_match_rings() {
    let mut e = ed("|abc");
    e.keys("/zz<CR>");
    assert_eq!(e.show(), "|abc");
    assert_eq!(e.bells(), 1);
}

#[test]
fn n_with_an_operator() {
    assert_eq!(run("|a x b x", "/x<CR>0dn"), "|x b x");
}

#[test]
fn search_extends_a_visual_selection() {
    let mut e = ed("|ab cd ef");
    e.keys("v/e<CR>");
    assert_eq!(e.mode(), Mode::Visual);
    assert_eq!(e.selected(), "ab cd e");
}

#[test]
fn highlights_cover_matches_in_the_visible_rows_until_noh() {
    let mut e = ed("|ab\nxab\nab\nab");
    e.rows = 1..3;
    e.keys("/ab<CR>");
    let view = beamarium_vim::View {
        buffer: beamarium_vim::Buf::default(),
        text: &e.text,
        cursor: e.cursor,
        selection: e.selection.clone(),
        visible_rows: e.rows.clone(),
    };
    assert_eq!(e.vim.search_highlights(&view), vec![4..6, 7..9]);
    e.keys(":noh<CR>");
    let view = beamarium_vim::View {
        buffer: beamarium_vim::Buf::default(),
        text: &e.text,
        cursor: 0,
        selection: 0..0,
        visible_rows: 1..3,
    };
    assert!(e.vim.search_highlights(&view).is_empty());
    e.keys("n");
    let view = beamarium_vim::View {
        buffer: beamarium_vim::Buf::default(),
        text: &e.text,
        cursor: 0,
        selection: 0..0,
        visible_rows: 1..3,
    };
    assert_eq!(e.vim.search_highlights(&view).len(), 2);
}

#[test]
fn multibyte_search() {
    assert_eq!(run("|aé日 b日", "/日<CR>"), "aé|日 b日");
    assert_eq!(run("|x ÉTÉ été", "/été<CR>n"), "x ÉTÉ |été");
}
