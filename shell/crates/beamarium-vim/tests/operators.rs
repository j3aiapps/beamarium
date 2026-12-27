mod harness;

use beamarium_vim::{Effect, Mode, Options};
use harness::{ed, ed_with, run};

#[test]
fn dw_is_exclusive_and_de_is_inclusive() {
    assert_eq!(run("|foo bar baz", "dw"), "|bar baz");
    assert_eq!(run("|foo bar baz", "de"), "| bar baz");
    assert_eq!(run("|foo bar baz", "d2w"), "|baz");
    assert_eq!(run("|foo bar baz", "2dw"), "|baz");
    assert_eq!(run("|a b c d e f g", "2d3w"), "|g");
}

#[test]
fn dw_on_the_last_word_of_a_line_keeps_the_line_break() {
    assert_eq!(run("foo |bar\nbaz", "dw"), "foo| \nbaz");
    assert_eq!(run("|foo\n  bar", "dw"), "|\n  bar");
    assert_eq!(run("foo |bar", "dw"), "foo| ");
}

#[test]
fn cw_changes_to_the_end_of_the_word_like_ce() {
    assert_eq!(run("|foo bar", "cwxy<Esc>"), "x|y bar");
    assert_eq!(run("|foo bar baz", "c2wx<Esc>"), "|x baz");
    assert_eq!(run("fo|o bar", "cwX<Esc>"), "fo|X bar");
}

#[test]
fn dj_and_dk_are_linewise() {
    assert_eq!(run("a\n|b\nc\nd", "dj"), "a\n|d");
    assert_eq!(run("a\nb\n|c\nd", "dk"), "a\n|d");
    assert_eq!(run("a\nb\n|c", "dj"), "a\nb\n|c");
}

#[test]
fn dd_with_counts_and_at_the_end() {
    assert_eq!(run("a\n|b\nc", "dd"), "a\n|c");
    assert_eq!(run("a\nb\n|c", "dd"), "a\n|b");
    assert_eq!(run("|a\nb\nc", "2dd"), "|c");
    assert_eq!(run("|a\nb\nc", "9dd"), "|");
    assert_eq!(run("a\n|b\n", "dd"), "|a\n");
    assert_eq!(run("a\n|  b\n  c", "dd"), "a\n  |c");
}

#[test]
fn exclusive_motion_to_column_zero_becomes_linewise() {
    assert_eq!(run("|a\nb\n\nc", "d}"), "|\nc");
    assert_eq!(run("a |b\nc\n\nd", "d}"), "a| \n\nd");
}

#[test]
fn d_dollar_d_zero_and_d_caret() {
    assert_eq!(run("foo |bar baz", "d$"), "foo| ");
    assert_eq!(run("  foo |bar", "d0"), "|bar");
    assert_eq!(run("  foo |bar", "d^"), "  |bar");
}

#[test]
fn dg_and_dgg_delete_to_the_ends() {
    assert_eq!(run("a\n|b\nc", "dG"), "|a");
    assert_eq!(run("a\n|b\nc", "dgg"), "|c");
}

#[test]
fn operators_with_find_and_till() {
    assert_eq!(run("|a,b,c", "df,"), "|b,c");
    assert_eq!(run("|a,b,c", "dt,"), "|,b,c");
    assert_eq!(run("a,b,|c", "dF,"), "a,b|c");
    assert_eq!(run("a,b,|c", "dT,"), "a,b,|c");
    assert_eq!(run("a,b,c|d", "dT,"), "a,b,|d");
    assert_eq!(run("|a,b,c,d", "df,."), "|c,d");
}

#[test]
fn d_percent_is_inclusive() {
    assert_eq!(run("x|(a b) y", "d%"), "x| y");
}

#[test]
fn yank_and_put_words_and_lines() {
    assert_eq!(run("|foo bar", "ywP"), "foo| foo bar");
    assert_eq!(run("|foo bar", "yep"), "ffo|ooo bar");
    assert_eq!(run("|a\nb", "yyp"), "a\n|a\nb");
    assert_eq!(run("a\n|b", "yyP"), "a\n|b\nb");
    assert_eq!(run("a\n|b", "yyp"), "a\nb\n|b");
    assert_eq!(run("|a\nb", "yj"), "|a\nb");
    assert_eq!(run("a\n|b", "ykP"), "|a\nb\na\nb");
    assert_eq!(run("foo |bar", "yb"), "|foo bar");
}

#[test]
fn shift_lines_right_and_left() {
    assert_eq!(run("|a\nb", ">>"), "  |a\nb");
    assert_eq!(run("|a\nb\nc", "2>>"), "  |a\n  b\nc");
    assert_eq!(run("|a\n\nb", ">2j"), "  |a\n\n  b");
    assert_eq!(run("    |a", "<<"), "  |a");
    assert_eq!(run(" |a", "<<"), "|a");
    assert_eq!(run("\t|a", "<<"), "|a");
    assert_eq!(run("|a\nb", ">ip"), "  |a\n  b");
}

#[test]
fn shift_width_comes_from_the_options() {
    let mut e = ed_with(
        "|a",
        Options {
            shift_width: 4,
            ..Options::default()
        },
    );
    e.keys(">>");
    assert_eq!(e.show(), "    |a");
}

fn tabs() -> Options {
    Options {
        expand_tab: false,
        ..Options::default()
    }
}

#[test]
fn shifts_indent_with_tabs_when_expand_tab_is_off() {
    let mut e = ed_with("|a", tabs());
    e.keys(">>");
    assert_eq!(e.show(), "\t|a");
    e.keys("V2>");
    assert_eq!(e.show(), "\t\t\t|a");
    e.keys("<<");
    assert_eq!(e.show(), "\t\t|a");
}

#[test]
fn a_visual_count_shifts_by_that_many_levels() {
    assert_eq!(run("|a", "V2>"), "    |a");
    assert_eq!(run("      |a", "V2<"), "  |a");
}

#[test]
fn ctrl_t_and_a_repeated_tab_follow_expand_tab() {
    let mut e = ed_with("|a\nb", tabs());
    e.keys("A<C-t><Esc>");
    assert_eq!(e.show().replace('|', ""), "\ta\nb");
    e.keys("jA<Tab><Esc>k.");
    assert_eq!(e.show().replace('|', ""), "\ta\t\nb\t");
    let mut e = ed("a\n|b");
    e.keys("A<Tab><Esc>k.");
    assert_eq!(e.show().replace('|', ""), "a  \nb\t");
}

#[test]
fn case_operators() {
    assert_eq!(run("|foo bar", "gUw"), "|FOO bar");
    assert_eq!(run("|FOO BAR", "guiw"), "|foo BAR");
    assert_eq!(run("|Foo bar", "g~e"), "|fOO bar");
    assert_eq!(run("f|oo\nbar", "gUU"), "F|OO\nbar");
    assert_eq!(run("f|oo\nbar", "gUgU"), "F|OO\nbar");
    assert_eq!(run("f|oo\nbar", "guu"), "f|oo\nbar");
    assert_eq!(run("|foo\nbar", "gUj"), "|FOO\nBAR");
    assert_eq!(run("f|oo\nbar", "g~~"), "F|OO\nbar");
    assert_eq!(run("|straße", "gUw"), "|STRASSE");
}

#[test]
fn change_operators_enter_insert_mode() {
    let mut e = ed("a\n  |b c\nd");
    e.keys("cc");
    assert_eq!(e.mode(), Mode::Insert);
    assert_eq!(e.show(), "a\n  |\nd");
    e.keys("x<Esc>");
    assert_eq!(e.show(), "a\n  |x\nd");
    assert_eq!(run("|foo bar", "c$x<Esc>"), "|x");
    assert_eq!(run("foo |bar", "cbx<Esc>"), "|xbar");
}

#[test]
fn word_text_objects() {
    assert_eq!(run("foo b|ar baz", "diw"), "foo | baz");
    assert_eq!(run("foo b|ar baz", "daw"), "foo |baz");
    assert_eq!(run("foo b|ar", "daw"), "fo|o");
    assert_eq!(run("foo|   bar", "daw"), "fo|o");
    assert_eq!(run("a.b|c d", "diW"), "| d");
    assert_eq!(run("a.b|c d", "daW"), "|d");
    assert_eq!(run("|a b c d", "d2aw"), "|c d");
    assert_eq!(run("|a b c d", "d3iw"), "| c d");
    assert_eq!(run("foo b|ar baz", "ciwX<Esc>"), "foo |X baz");
}

#[test]
fn quote_text_objects() {
    assert_eq!(run("x = \"a|bc\" + y", "di\""), "x = \"|\" + y");
    assert_eq!(run("x = \"a|bc\" + y", "da\""), "x = |+ y");
    assert_eq!(run("x = 'a|bc'", "ci'Z<Esc>"), "x = '|Z'");
    assert_eq!(run("|x = `abc`", "di`"), "x = `|`");
    assert_eq!(run("\"a\\\"|b\"", "di\""), "\"|\"");
}

#[test]
fn bracket_text_objects() {
    assert_eq!(run("f(a, |b)", "di("), "f(|)");
    assert_eq!(run("f(a, |b)", "da("), "|f");
    assert_eq!(run("f(a, (|b))", "dib"), "f(a, (|))");
    assert_eq!(run("f(a, (|b))", "d2i("), "f(|)");
    assert_eq!(run("x[|1]", "di["), "x[|]");
    assert_eq!(run("x[|1]", "da]"), "|x");
    assert_eq!(run("{|a}", "diB"), "{|}");
    assert_eq!(run("{|a}", "da{"), "|");
    assert_eq!(run("<a|b>", "di<"), "<|>");
    assert_eq!(run("<a|b>", "da>"), "|");
    assert_eq!(run("f|(a)", "ci(x<Esc>"), "f(|x)");
}

#[test]
fn inner_block_spanning_lines_deletes_whole_lines() {
    assert_eq!(run("fn {\n    |a\n    b\n}", "di{"), "fn {\n|}");
    let mut e = ed("fn {\n    |a\n    b\n}");
    e.keys("ci{");
    assert_eq!(e.show(), "fn {\n    |\n}");
    assert_eq!(e.mode(), Mode::Insert);
}

#[test]
fn paragraph_text_objects() {
    assert_eq!(run("a\n|b\n\nc", "dip"), "|\nc");
    assert_eq!(run("a\n|b\n\nc", "dap"), "|c");
    assert_eq!(run("a\n\nb\n|c", "dap"), "|a");
    assert_eq!(run("|a\nb\n\nc\n\nd", "d2ap"), "|d");
    assert_eq!(run("|a\nb\n\nc", "yipP"), "|a\nb\na\nb\n\nc");
}

#[test]
fn a_failed_motion_rings_and_changes_nothing() {
    let mut e = ed("|abc");
    e.keys("dfz");
    assert_eq!(e.show(), "|abc");
    assert_eq!(e.bells(), 1);
    assert!(!e.log.iter().any(|x| matches!(x, Effect::Yank { .. })));
}

#[test]
fn one_command_is_one_edit() {
    let mut e = ed("|a\nb\nc\nd");
    let outcomes: Vec<_> = harness::keys(">3j").into_iter().map(|k| e.key(k)).collect();
    let edits = outcomes
        .iter()
        .flat_map(|o| &o.effects)
        .filter(|x| matches!(x, Effect::Edit { .. }))
        .count();
    assert_eq!(edits, 1);
    assert_eq!(e.show(), "  |a\n  b\n  c\n  d");
}
