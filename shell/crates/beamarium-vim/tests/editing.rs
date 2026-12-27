mod harness;

use beamarium_vim::{Effect, Key, Mode};
use harness::{ed, run};

#[test]
fn x_and_capital_x_with_counts() {
    assert_eq!(run("a|bcd", "x"), "a|cd");
    assert_eq!(run("a|bcd", "2x"), "a|d");
    assert_eq!(run("a|bcd", "9x"), "|a");
    assert_eq!(run("ab|cd", "X"), "a|cd");
    assert_eq!(run("abc|d", "2X"), "a|d");
    assert_eq!(run("ab|c", "x"), "a|b");
    assert_eq!(run("|\nb", "x"), "|\nb");
}

#[test]
fn s_and_capital_s() {
    assert_eq!(run("a|bc", "sX<Esc>"), "a|Xc");
    assert_eq!(run("a|bcd", "2sX<Esc>"), "a|Xd");
    assert_eq!(run("x\n  a|bc\ny", "SZ<Esc>"), "x\n  |Z\ny");
    assert_eq!(run("|\n", "sX<Esc>"), "|X\n");
}

#[test]
fn capital_d_c_and_y() {
    assert_eq!(run("ab|cd", "D"), "a|b");
    assert_eq!(run("ab|cd\nef\ngh", "2D"), "a|b\ngh");
    assert_eq!(run("ab|cd", "CX<Esc>"), "ab|X");
    assert_eq!(run("a|b\nc", "Yp"), "ab\n|ab\nc");
}

#[test]
fn p_and_capital_p_with_counts() {
    assert_eq!(run("|ab", "yl3p"), "aaa|ab");
    assert_eq!(run("|ab", "x3P"), "aa|ab");
    assert_eq!(run("|a\nb", "yy2p"), "a\n|a\na\nb");
    assert_eq!(run("|a\nb", "yy2P"), "|a\na\na\nb");
}

#[test]
fn put_with_an_empty_register_rings() {
    let mut e = ed("|ab");
    e.keys("p");
    assert_eq!(e.show(), "|ab");
    assert_eq!(e.bells(), 1);
}

#[test]
fn j_joins_lines() {
    assert_eq!(run("|a\n  b\nc", "J"), "a| b\nc");
    assert_eq!(run("|a\nb\nc", "3J"), "a b| c");
    assert_eq!(run("|a \nb", "J"), "a |b");
    assert_eq!(run("|a\n\nb", "J"), "|a\nb");
    assert_eq!(run("|\nb", "J"), "|b");
    assert_eq!(run("|f(a,\n  )", "J"), "f(a,|)");
    assert_eq!(run("|a\n  b", "gJ"), "a|  b");
    let mut e = ed("a\n|b");
    e.keys("J");
    assert_eq!(e.show(), "a\n|b");
    assert_eq!(e.bells(), 1);
}

#[test]
fn r_replaces_chars() {
    assert_eq!(run("a|bc", "rx"), "a|xc");
    assert_eq!(run("a|bcd", "3rx"), "axx|x");
    assert_eq!(run("a|bc", "r<CR>"), "a\n|c");
    assert_eq!(run("a|b", "r日"), "a|日");
    let mut e = ed("a|bc");
    e.keys("5rx");
    assert_eq!(e.show(), "a|bc");
    assert_eq!(e.bells(), 1);
}

#[test]
fn tilde_toggles_case_and_moves_right() {
    assert_eq!(run("|abC", "~"), "A|bC");
    assert_eq!(run("|abC", "3~"), "AB|c");
    assert_eq!(run("|abC", "9~"), "AB|c");
}

#[test]
fn insert_entry_points() {
    assert_eq!(run("a|bc", "iX<Esc>"), "a|Xbc");
    assert_eq!(run("a|bc", "aX<Esc>"), "ab|Xc");
    assert_eq!(run("  a|bc", "IX<Esc>"), "  |Xabc");
    assert_eq!(run("a|bc", "AX<Esc>"), "abc|X");
    assert_eq!(run("  a|b\nc", "oX<Esc>"), "  ab\n  |X\nc");
    assert_eq!(run("a\n  |b", "OX<Esc>"), "a\n  |X\n  b");
    assert_eq!(run("|", "aX<Esc>"), "|X");
}

#[test]
fn insert_mode_lets_typing_reach_the_editor() {
    let mut e = ed("|ab");
    e.keys("i");
    assert_eq!(e.mode(), Mode::Insert);
    assert_eq!(e.vim.status(), "-- INSERT --");
    for k in [
        Key::Char('x'),
        Key::Enter,
        Key::Backspace,
        Key::Tab,
        Key::Left,
    ] {
        assert!(!e.key(k).consumed, "{k:?}");
    }
    assert!(e.key(Key::Ctrl('[')).consumed);
    assert_eq!(e.mode(), Mode::Normal);
}

#[test]
fn esc_steps_back_but_not_past_the_line_start() {
    assert_eq!(run("ab|c", "i<Esc>"), "a|bc");
    assert_eq!(run("a\n|bc", "i<Esc>"), "a\n|bc");
    assert_eq!(run("ab|c", "a<Esc>"), "ab|c");
}

#[test]
fn counted_inserts_repeat_the_typed_text() {
    assert_eq!(run("|", "3ia<Esc>"), "aa|a");
    assert_eq!(run("|x", "2ia-<Esc>"), "a-a|-x");
    assert_eq!(run("|x", "3Ab<Esc>"), "xbb|b");
    assert_eq!(run("|x", "2oy<Esc>"), "x\ny\n|y");
    assert_eq!(run("|x", "2ia<BS>b<Esc>"), "b|bx");
}

#[test]
fn replace_mode_overwrites_and_backspace_restores() {
    let mut e = ed("a|bcd");
    e.keys("R");
    assert_eq!(e.mode(), Mode::Replace);
    assert_eq!(e.vim.status(), "-- REPLACE --");
    e.keys("XY");
    assert_eq!(e.show(), "aXY|d");
    e.keys("<BS>");
    assert_eq!(e.show(), "aX|cd");
    e.keys("<Esc>");
    assert_eq!(e.show(), "a|Xcd");
    assert_eq!(e.mode(), Mode::Normal);
    assert_eq!(run("a|b", "RXYZ<Esc>"), "aXY|Z");
    assert_eq!(run("a|b", "RXY<BS><BS><BS><Esc>"), "|ab");
    assert_eq!(run("|abcdef", "2Rxy<Esc>"), "xyx|yef");
}

#[test]
fn dot_repeats_the_last_change() {
    assert_eq!(run("|a b c d", "dw."), "|c d");
    assert_eq!(run("|a b c d e", "dw2."), "|d e");
    assert_eq!(run("|a\nb\nc\nd", "dd."), "|c\nd");
    assert_eq!(run("|abcd", "x."), "|cd");
    assert_eq!(run("|abcd", "2x."), "|");
    assert_eq!(run("|a\nb", ">>j."), "  a\n  |b");
    assert_eq!(run("|ab", "~."), "A|B");
}

#[test]
fn dot_repeats_an_insert_with_its_text() {
    assert_eq!(run("|foo bar", "cwbaz<Esc>w."), "baz ba|z");
    assert_eq!(run("|x", "ia<Esc>."), "|aax");
    assert_eq!(run("|x", "Ab<Esc>."), "xb|b");
    assert_eq!(run("|x\ny", "oz<Esc>j."), "x\nz\ny\n|z");
    assert_eq!(run("|x", "3ia<Esc>."), "aaaa|aax");
    assert_eq!(run("|x", "3ia<Esc>2."), "aaa|aax");
    assert_eq!(run("|abcd", "Rxy<Esc>l."), "xyx|y");
    assert_eq!(run("|ab", "ciwx<BS>y<Esc>."), "|y");
    assert_eq!(run("|x y", "cwa<CR>b<Esc>w."), "a\nb a\n|b");
}

#[test]
fn dot_without_a_change_rings() {
    let mut e = ed("|ab");
    e.keys("l.");
    assert_eq!(e.bells(), 1);
}

#[test]
fn an_arrow_in_insert_mode_starts_a_new_change() {
    let mut e = ed("|xy");
    e.keys("ia<Right>b<Esc>");
    assert_eq!(e.show(), "ax|by");
    e.keys("0.");
    assert_eq!(e.show(), "|baxby");
}

#[test]
fn undo_and_redo() {
    let mut e = ed("|a b c");
    e.keys("dwdw");
    assert_eq!(e.show(), "|c");
    e.keys("u");
    assert_eq!(e.text.to_string(), "b c");
    e.keys("u");
    assert_eq!(e.text.to_string(), "a b c");
    e.keys("<C-r>");
    assert_eq!(e.text.to_string(), "b c");
    e.keys("2u");
    assert_eq!(e.text.to_string(), "a b c");
    assert_eq!(e.log.iter().filter(|x| **x == Effect::Undo).count(), 4);
}

#[test]
fn multibyte_text() {
    assert_eq!(run("|été là", "w"), "été |là");
    assert_eq!(run("é|té", "x"), "é|é");
    assert_eq!(run("|日本語 abc", "e"), "日本|語 abc");
    assert_eq!(run("|日本語 abc", "dw"), "|abc");
    assert_eq!(run("日|本語\nab", "j"), "日本語\na|b");
    assert_eq!(run("a|b\n日本語", "j"), "ab\n日|本語");
    assert_eq!(run("|é", "yl3p"), "ééé|é");
    assert_eq!(run("|a日b", "f日"), "a|日b");
    assert_eq!(run("|é", "~"), "|É");
    assert_eq!(run("|ab", "i日<Esc>"), "|日ab");
}

#[test]
fn empty_buffer() {
    for k in [
        "x", "dd", "dw", "j", "k", "w", "b", "e", "$", "0", "G", "gg", "J", "~", "p", "D", "%",
    ] {
        assert_eq!(run("|", k), "|", "{k}");
    }
    assert_eq!(run("|", "ofoo<Esc>"), "\nfo|o");
    assert_eq!(run("|", "ihi<Esc>yyp"), "hi\n|hi");
}

#[test]
fn trailing_newline_and_last_line() {
    // "a\nb\n" is two lines and a final line break, so the empty line `o` opened in a
    // file without one is not a line to stay on.
    assert_eq!(run("a\n|b", "o<Esc>"), "a\n|b\n");
    assert_eq!(run("a\n|b\n", "o<Esc>"), "a\nb\n|\n");
    assert_eq!(run("a\n|b", "x"), "|a\n");
    assert_eq!(run("a\n|b\n", "x"), "a\n|\n");
    assert_eq!(run("|a\nb\n", "G"), "a\n|b\n");
    assert_eq!(run("|a\nb\n", "jj"), "a\n|b\n");
    assert_eq!(run("a\n|b\n", "dd"), "|a\n");
    assert_eq!(run("|a\nb\n", "yyjp"), "a\nb\n|a\n");
    assert_eq!(run("|a\nb\n", "Gyyp"), "a\nb\n|b\n");
    assert_eq!(run("a\n|b", "ddp"), "a\n|b");
}

#[test]
fn empty_lines() {
    assert_eq!(run("a\n|\nb", "x"), "a\n|\nb");
    assert_eq!(run("a\n|\nb", "dd"), "a\n|b");
    assert_eq!(run("a\n|\nb", "iX<Esc>"), "a\n|X\nb");
    assert_eq!(run("a\n|\nb", "aX<Esc>"), "a\n|X\nb");
    assert_eq!(run("a\n|\nb", "$"), "a\n|\nb");
    assert_eq!(run("abc\n|\nb", "k"), "|abc\n\nb");
}
