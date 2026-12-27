mod harness;

use beamarium_vim::{Effect, Key, RevealAt};
use harness::{ed, run};

#[test]
fn hjkl_and_arrows() {
    assert_eq!(run("a|bc\ndef", "l"), "ab|c\ndef");
    assert_eq!(run("a|bc\ndef", "h"), "|abc\ndef");
    assert_eq!(run("a|bc\ndef", "j"), "abc\nd|ef");
    assert_eq!(run("abc\nd|ef", "k"), "a|bc\ndef");
    assert_eq!(run("a|bc\ndef", "<Right><Down><Left>"), "abc\nd|ef");
    assert_eq!(run("a|bcdef", "3l"), "abcd|ef");
}

#[test]
fn l_stops_on_last_char_and_h_on_first() {
    let mut e = ed("ab|c");
    e.keys("l");
    assert_eq!(e.show(), "ab|c");
    assert_eq!(e.bells(), 1);
    assert_eq!(run("|abc", "5h"), "|abc");
    assert_eq!(run("a|bc", "9l"), "ab|c");
}

#[test]
fn j_and_k_keep_the_desired_column_across_short_lines() {
    assert_eq!(run("abcd|ef\nx\nabcdef", "j"), "abcdef\n|x\nabcdef");
    assert_eq!(run("abcd|ef\nx\nabcdef", "jj"), "abcdef\nx\nabcd|ef");
    assert_eq!(run("abcd|ef\n\nabcdef", "2j"), "abcdef\n\nabcd|ef");
    assert_eq!(run("ab|c\nabcdef\nabcdef", "$jj"), "abc\nabcdef\nabcde|f");
}

#[test]
fn a_horizontal_move_resets_the_desired_column() {
    assert_eq!(run("abcd|ef\nxyz\nabcdef", "jhj"), "abcdef\nxyz\na|bcdef");
}

#[test]
fn word_motions() {
    assert_eq!(run("|foo bar baz", "w"), "foo |bar baz");
    assert_eq!(run("|foo bar baz", "2w"), "foo bar |baz");
    assert_eq!(run("|foo.bar baz", "w"), "foo|.bar baz");
    assert_eq!(run("|foo.bar baz", "W"), "foo.bar |baz");
    assert_eq!(run("foo bar |baz", "b"), "foo |bar baz");
    assert_eq!(run("foo.bar |baz", "B"), "|foo.bar baz");
    assert_eq!(run("|foo bar", "e"), "fo|o bar");
    assert_eq!(run("fo|o bar", "e"), "foo ba|r");
    assert_eq!(run("|foo.bar baz", "E"), "foo.ba|r baz");
    assert_eq!(run("foo ba|r", "ge"), "fo|o bar");
    assert_eq!(run("foo.bar ba|z", "gE"), "foo.ba|r baz");
}

#[test]
fn w_crosses_lines_and_stops_on_empty_lines() {
    assert_eq!(run("fo|o\n  bar", "w"), "foo\n  |bar");
    assert_eq!(run("fo|o\n\nbar", "w"), "foo\n|\nbar");
    assert_eq!(run("foo\n\n|bar", "b"), "foo\n|\nbar");
    assert_eq!(run("foo\n|bar", "b"), "|foo\nbar");
    assert_eq!(run("foo b|ar", "w"), "foo ba|r");
}

#[test]
fn line_positions() {
    assert_eq!(run("  foo b|ar", "0"), "|  foo bar");
    assert_eq!(run("  foo b|ar", "^"), "  |foo bar");
    assert_eq!(run("  f|oo bar", "$"), "  foo ba|r");
    assert_eq!(run("a|bc\ndef\nghi", "2$"), "abc\nde|f\nghi");
    assert_eq!(run("a|bc\n  def", "<CR>"), "abc\n  |def");
    assert_eq!(run("  abc\nd|ef", "-"), "  |abc\ndef");
}

#[test]
fn gg_and_g_with_counts() {
    let text = "one\n  two\nthree\nfo|ur";
    assert_eq!(run(text, "gg"), "|one\n  two\nthree\nfour");
    assert_eq!(run("|one\n  two\nthree", "G"), "one\n  two\n|three");
    assert_eq!(run(text, "2G"), "one\n  |two\nthree\nfour");
    assert_eq!(run("|one\n  two\nthree", "2gg"), "one\n  |two\nthree");
    assert_eq!(run("|one\ntwo", "99G"), "one\n|two");
}

#[test]
fn find_and_till_with_repeat() {
    assert_eq!(run("|a,b,c,d", "f,"), "a|,b,c,d");
    assert_eq!(run("|a,b,c,d", "2f,"), "a,b|,c,d");
    assert_eq!(run("|a,b,c,d", "f,;"), "a,b|,c,d");
    assert_eq!(run("|a,b,c,d", "f,;,"), "a|,b,c,d");
    assert_eq!(run("a,b,c,|d", "F,"), "a,b,c|,d");
    assert_eq!(run("|a,b,c,d", "t,"), "|a,b,c,d");
    assert_eq!(run("|ab,cd,e", "t,"), "a|b,cd,e");
    assert_eq!(run("|ab,cd,e", "t,;"), "ab,c|d,e");
    assert_eq!(run("ab,cd,|e", "T,"), "ab,cd,|e");
    assert_eq!(run("ab,cd,e|f", "T,"), "ab,cd,|ef");
}

#[test]
fn find_fails_with_a_bell_when_the_char_is_missing() {
    let mut e = ed("|abc");
    e.keys("fz");
    assert_eq!(e.show(), "|abc");
    assert_eq!(e.bells(), 1);
}

#[test]
fn percent_jumps_between_matching_brackets() {
    assert_eq!(run("|(a [b] {c})", "%"), "(a [b] {c}|)");
    assert_eq!(run("(a [b] {c}|)", "%"), "|(a [b] {c})");
    assert_eq!(run("x = |foo(a, (b))", "%"), "x = foo(a, (b)|)");
    assert_eq!(run("{\n  |[1]\n}", "%"), "{\n  [1|]\n}");
}

#[test]
fn paragraph_motions() {
    let text = "|a\nb\n\nc\nd\n\ne";
    assert_eq!(run(text, "}"), "a\nb\n|\nc\nd\n\ne");
    assert_eq!(run(text, "2}"), "a\nb\n\nc\nd\n|\ne");
    assert_eq!(run(text, "3}"), "a\nb\n\nc\nd\n\n|e");
    assert_eq!(run("a\nb\n\nc\n|d", "{"), "a\nb\n|\nc\nd");
    assert_eq!(run("a\nb\n\nc\n|d", "2{"), "|a\nb\n\nc\nd");
}

#[test]
fn screen_lines_use_the_visible_rows() {
    let text = "0\n1\n2\n3\n4\n5\n6\n7\n8\n|9";
    let mut e = ed(text).rows(2..7);
    e.keys("H");
    assert_eq!(e.text.line_of_cursor(e.cursor), 2);
    e.keys("L");
    assert_eq!(e.text.line_of_cursor(e.cursor), 6);
    e.keys("M");
    assert_eq!(e.text.line_of_cursor(e.cursor), 4);
    e.keys("2H");
    assert_eq!(e.text.line_of_cursor(e.cursor), 3);
}

trait LineOf {
    fn line_of_cursor(&self, c: usize) -> usize;
}

impl LineOf for ropey::Rope {
    fn line_of_cursor(&self, c: usize) -> usize {
        self.byte_to_line_idx(c, ropey::LineType::LF_CR)
    }
}

#[test]
fn half_and_full_pages_move_the_cursor_and_ask_to_scroll() {
    let text: String = (0..40).map(|i| format!("{i}\n")).collect::<String>();
    let mut e = ed(&format!("|{text}")).rows(0..10);
    e.keys("<C-d>");
    assert_eq!(e.text.line_of_cursor(e.cursor), 5);
    assert_eq!(
        e.log.last(),
        Some(&Effect::Reveal {
            row: 5,
            at: RevealAt::Top
        })
    );
    e.keys("<C-u>");
    assert_eq!(e.text.line_of_cursor(e.cursor), 0);
    e.keys("<C-f>");
    assert_eq!(e.text.line_of_cursor(e.cursor), 8);
    assert_eq!(
        e.log.last(),
        Some(&Effect::Reveal {
            row: 8,
            at: RevealAt::Top
        })
    );
    let mut e = ed(&format!("{text}|")).rows(30..40);
    e.keys("<C-b>");
    assert_eq!(e.text.line_of_cursor(e.cursor), 31);
    assert_eq!(
        e.log.last(),
        Some(&Effect::Reveal {
            row: 31,
            at: RevealAt::Bottom
        })
    );
}

#[test]
fn scroll_commands_reveal_the_cursor_row() {
    let mut e = ed("a\nb\n|c\nd");
    e.keys("zt");
    e.keys("zz");
    e.keys("zb");
    assert_eq!(
        e.log,
        vec![
            Effect::Reveal {
                row: 2,
                at: RevealAt::Top
            },
            Effect::Reveal {
                row: 2,
                at: RevealAt::Center
            },
            Effect::Reveal {
                row: 2,
                at: RevealAt::Bottom
            },
        ]
    );
}

#[test]
fn star_and_hash_search_the_word_under_the_cursor() {
    let text = "|foo bar foobar foo baz foo";
    assert_eq!(run(text, "*"), "foo bar foobar |foo baz foo");
    assert_eq!(run(text, "2*"), "foo bar foobar foo baz |foo");
    assert_eq!(run(text, "**n"), "|foo bar foobar foo baz foo");
    assert_eq!(run(text, "#"), "foo bar foobar foo baz |foo");
    assert_eq!(run(text, "*N"), "|foo bar foobar foo baz foo");
}

#[test]
fn unknown_keys_ring_and_are_swallowed() {
    let mut e = ed("|abc");
    let out = e.key(Key::Char('Q'));
    assert!(out.consumed);
    assert_eq!(out.effects, vec![Effect::Bell]);
    assert_eq!(e.show(), "|abc");
}

#[test]
fn unknown_ctrl_chords_pass_through() {
    let mut e = ed("|abc");
    let out = e.key(Key::Ctrl('s'));
    assert!(!out.consumed);
    assert!(out.effects.is_empty());
}

#[test]
fn counts_show_in_the_status_while_pending() {
    let mut e = ed("|abc def");
    e.keys("2d");
    assert_eq!(e.vim.status(), "2d");
    e.keys("<Esc>");
    assert_eq!(e.vim.status(), "");
    assert_eq!(e.show(), "|abc def");
    assert_eq!(e.bells(), 0);
}

#[test]
fn a_mouse_click_past_the_line_end_snaps_back_onto_a_char() {
    let mut e = ed("|abc\ndef");
    e.click(3);
    assert_eq!(e.show(), "ab|c\ndef");
}
