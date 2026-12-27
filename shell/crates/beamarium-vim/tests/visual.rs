mod harness;

use beamarium_vim::{Effect, Mode};
use harness::{ed, run};

#[test]
fn v_selects_inclusively_and_motions_extend() {
    let mut e = ed("a|bcd ef");
    e.keys("v");
    assert_eq!(e.mode(), Mode::Visual);
    assert_eq!(e.vim.status(), "-- VISUAL --");
    assert_eq!(e.selected(), "b");
    e.keys("l");
    assert_eq!(e.selected(), "bc");
    e.keys("e");
    assert_eq!(e.selected(), "bcd");
    e.keys("o");
    assert_eq!(e.selected(), "bcd");
    e.keys("h");
    assert_eq!(e.selected(), "abcd");
}

#[test]
fn selection_backwards_keeps_the_anchor_char() {
    let mut e = ed("abc|d");
    e.keys("vhh");
    assert_eq!(e.selected(), "bcd");
}

#[test]
fn visual_operators() {
    assert_eq!(run("a|bcd", "vld"), "a|d");
    assert_eq!(run("a|bcd", "vlx"), "a|d");
    assert_eq!(run("a|bcd", "vlcX<Esc>"), "a|Xd");
    assert_eq!(run("a|bcd", "vlyP"), "ab|cbcd");
    assert_eq!(run("a|bcd", "vl~"), "a|BCd");
    assert_eq!(run("A|BCD", "vlu"), "A|bcD");
    assert_eq!(run("a|bcd", "vlU"), "a|BCd");
    assert_eq!(run("|ab\ncd", "vj>"), "  |ab\n  cd");
    assert_eq!(run("    |ab\n    cd", "vj<lt>"), "  |ab\n  cd");
    assert_eq!(run("|a\nb\nc", "vjJ"), "a| b\nc");
}

#[test]
fn visual_yank_moves_the_cursor_to_the_start() {
    let mut e = ed("ab|cd");
    e.keys("vhy");
    assert_eq!(e.show(), "a|bcd");
    assert_eq!(e.mode(), Mode::Normal);
}

#[test]
fn esc_and_v_leave_visual_mode() {
    let mut e = ed("a|bc");
    e.keys("vl<Esc>");
    assert_eq!(e.mode(), Mode::Normal);
    assert_eq!(e.show(), "ab|c");
    assert!(e.selection.is_empty());
    e.keys("vv");
    assert_eq!(e.mode(), Mode::Normal);
}

#[test]
fn visual_line_mode() {
    let mut e = ed("a\nb|c\nd");
    e.keys("V");
    assert_eq!(e.mode(), Mode::VisualLine);
    assert_eq!(e.vim.status(), "-- VISUAL LINE --");
    assert_eq!(e.selected(), "bc");
    e.keys("j");
    assert_eq!(e.selected(), "bc\nd");
    e.keys("d");
    assert_eq!(e.show(), "|a");
    assert_eq!(run("|a\nb\nc", "Vjy"), "|a\nb\nc");
    assert_eq!(run("|a\nb\nc", "VjyGp"), "a\nb\nc\n|a\nb");
    assert_eq!(run("a\n  |b\nc", "VcX<Esc>"), "a\n  |X\nc");
    assert_eq!(run("|a\nb", "Vj>"), "  |a\n  b");
    assert_eq!(run("|a\nb", "V2>"), "    |a\nb");
}

#[test]
fn switching_between_v_and_capital_v() {
    let mut e = ed("a|b\ncd");
    e.keys("vjV");
    assert_eq!(e.mode(), Mode::VisualLine);
    assert_eq!(e.selected(), "ab\ncd");
    e.keys("v");
    assert_eq!(e.mode(), Mode::Visual);
    assert_eq!(e.selected(), "b\ncd");
}

#[test]
fn uppercase_visual_operators_act_on_whole_lines() {
    assert_eq!(run("a\nb|c\nd", "vD"), "a\n|d");
    assert_eq!(run("a\nb|c\nd", "vX"), "a\n|d");
}

#[test]
fn text_objects_set_the_selection() {
    let mut e = ed("foo b|ar baz");
    e.keys("viw");
    assert_eq!(e.selected(), "bar");
    let mut e = ed("f(a, |b)");
    e.keys("va(");
    assert_eq!(e.selected(), "(a, b)");
    let mut e = ed("a\n|b\n\nc");
    e.keys("vip");
    assert_eq!(e.mode(), Mode::VisualLine);
    assert_eq!(e.selected(), "a\nb");
}

#[test]
fn visual_put_replaces_the_selection() {
    let mut e = ed("|foo bar");
    e.keys("yiwwviwp");
    assert_eq!(e.show(), "foo fo|o");
    e.keys("0viwp");
    assert_eq!(e.text.to_string(), "bar foo");
    assert_eq!(run("|x\nabc def", "yyjfcvlp"), "x\nab\n|x\ndef");
}

#[test]
fn dot_repeats_a_visual_change_on_the_same_amount_of_text() {
    assert_eq!(run("|abcdef", "vld."), "|ef");
    assert_eq!(run("|a\nb\nc\nd\ne", "Vjd."), "|e");
    assert_eq!(run("|abcdef", "vlcX<Esc>l."), "X|Xef");
}

#[test]
fn gv_reselects_the_last_selection() {
    let mut e = ed("a|bcd");
    e.keys("vl<Esc>0gv");
    assert_eq!(e.mode(), Mode::Visual);
    assert_eq!(e.selected(), "bc");
}

#[test]
fn a_mouse_selection_change_leaves_visual_mode() {
    let mut e = ed("a|bcd");
    e.keys("vl");
    e.click(3);
    assert_eq!(e.mode(), Mode::Normal);
    assert_eq!(e.show(), "abc|d");
}

#[test]
fn our_own_selection_is_not_mistaken_for_a_mouse_move() {
    let mut e = ed("a|bcd");
    e.keys("vl");
    let view = beamarium_vim::View {
        buffer: beamarium_vim::Buf::default(),
        text: &e.text,
        cursor: e.cursor,
        selection: e.selection.clone(),
        visible_rows: 0..0,
    };
    assert_eq!(e.vim.cursor_moved(&view), None);
    assert_eq!(e.vim.mode(), Mode::Visual);
}

#[test]
fn visual_line_selection_is_shown_as_whole_lines() {
    let mut e = ed("ab\nc|d\nef");
    let out = e.key(beamarium_vim::Key::Char('V'));
    assert_eq!(out.effects, vec![Effect::Select { anchor: 3, head: 5 }]);
}
