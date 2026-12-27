mod harness;

use beamarium_vim::{Effect, Ex, Ide, Mode, RevealAt};
use harness::{ed, run};

#[test]
fn macros_record_and_replay() {
    assert_eq!(
        run("|a1\na2\na3\nend", "qqA!<Esc>jq2@q"),
        "a1!\na2!\na3!\nen|d"
    );
    assert_eq!(run("|x\nx\nx", "qwrYjq@w@@"), "Y\nY\n|Y");
    assert_eq!(run("|foo bar baz", "qadwq@a"), "|baz");
}

#[test]
fn a_macro_replay_is_one_undo_step() {
    let mut e = ed("|a\nb\nc");
    e.keys("qqI-<Esc>jq");
    e.keys("@q");
    assert_eq!(e.show(), "-a\n-b\n|c");
    e.keys("u");
    assert_eq!(e.text.to_string(), "-a\nb\nc");
}

#[test]
fn a_failing_motion_stops_the_macro() {
    assert_eq!(run("|a\nb", "qqx<Esc>jq5@q"), "|\n");
}

#[test]
fn recording_shows_and_stops() {
    let mut e = ed("|a");
    e.keys("qa");
    assert_eq!(e.vim.recording(), Some('a'));
    e.keys("iX<Esc>q");
    assert_eq!(e.vim.recording(), None);
    e.keys("@a");
    assert_eq!(e.show(), "|XXa");
}

#[test]
fn macros_can_type_in_insert_mode() {
    assert_eq!(run("|one\ntwo", "qqIfoo <Esc>jq@q"), "foo one\nfoo| two");
}

#[test]
fn marks() {
    assert_eq!(run("a\n  |bc\nd\ne", "mxG'x"), "a\n  |bc\nd\ne");
    assert_eq!(run("a\n  b|c\nd\ne", "mxgg`x"), "a\n  b|c\nd\ne");
    assert_eq!(run("|a\nb\nc\nd", "jmajjd'a"), "|a");
    assert_eq!(run("a|bcdef", "mal3l`ad`a"), "a|bcdef");
    assert_eq!(run("ab|cdef", "lllmahhd`a"), "abc|f");
}

#[test]
fn jumps_and_the_jump_list() {
    assert_eq!(run("|a\nb\nc", "G''"), "|a\nb\nc");
    assert_eq!(run("|a\nb\nc", "G``"), "|a\nb\nc");
    assert_eq!(run("|a\nb\nc\nd", "G:2<CR><C-o>"), "a\nb\nc\n|d");
    assert_eq!(run("|a\nb\nc\nd", "G:2<CR><C-o><C-o>"), "|a\nb\nc\nd");
    assert_eq!(run("|a\nb\nc\nd", "G:2<CR><C-o><C-o><Tab>"), "a\nb\nc\n|d");
    assert_eq!(run("|a\nb", "<C-o>"), "|a\nb");
}

#[test]
fn increment_and_decrement() {
    assert_eq!(run("|x = 9;", "<C-a>"), "x = 1|0;");
    assert_eq!(run("|x = 9;", "5<C-x>"), "x = |4;");
    assert_eq!(run("|x = 3;", "5<C-x>"), "x = -|2;");
    assert_eq!(run("a -|7 b", "<C-a>"), "a -|6 b");
    assert_eq!(run("1|23", "<C-a>"), "12|4");
    assert_eq!(run("v|007", "<C-a>"), "v00|8");
    assert_eq!(run("|a 1 b 1", "<C-a>w.."), "a 2 b |3");
    let mut e = ed("|none");
    e.keys("<C-a>");
    assert_eq!(e.bells(), 1);
}

#[test]
fn substitute() {
    assert_eq!(run("|a a\na a", ":s/a/b<CR>"), "|b a\na a");
    assert_eq!(run("|a a\na a", ":s/a/b/g<CR>"), "|b b\na a");
    assert_eq!(run("|a a\na a", ":%s/a/b/g<CR>"), "b b\n|b b");
    assert_eq!(run("|x\nx\nx", ":2,3s/x/y<CR>"), "x\ny\n|y");
    assert_eq!(run("|x\nx\nx", ":.,$s/x/[&]<CR>"), "[x]\n[x]\n|[x]");
    assert_eq!(run("|a-b", r":s/-/\n<CR>"), "a\n|b");
    assert_eq!(
        run("|cat category", r":s/\<cat\>/dog/g<CR>"),
        "|dog category"
    );
    assert_eq!(run("|Ab ab", ":s/ab/x/gi<CR>"), "|x x");
    assert_eq!(run("|a/b", r":s#/#\\#<CR>"), "|a\\b");
    assert_eq!(run("|foo\nfoo", ":s/o/0/g<CR>j&"), "f00\n|f0o");
    assert_eq!(run("|foo\nfoo", "/o<CR>:%s//0/g<CR>"), "f00\n|f00");
    let mut e = ed("|abc");
    e.keys(":s/z/y<CR>");
    assert_eq!((e.show(), e.bells()), ("|abc".into(), 1));
}

#[test]
fn ranges_from_visual_mode_and_line_commands() {
    assert_eq!(run("|a\na\na", "Vj:s/a/b<CR>"), "b\n|b\na");
    let mut e = ed("|a\nb");
    e.keys("V:");
    assert_eq!(e.vim.status(), ":'<,'>");
    assert_eq!(run("|1\n2\n3\n4", ":2,3d<CR>"), "1\n|4");
    assert_eq!(run("|1\n2\n3", ":%y<CR>P"), "|1\n2\n3\n1\n2\n3");
    assert_eq!(run("|1\n2\n3\n4", ":$-1<CR>"), "1\n2\n|3\n4");
}

#[test]
fn colon_at_repeats_the_last_command_line() {
    assert_eq!(run("|1\n2\n3\n4", ":d<CR>@:"), "|3\n4");
}

#[test]
fn insert_mode_keys() {
    assert_eq!(run("|", "ifoo bar<C-w>baz<Esc>"), "foo ba|z");
    assert_eq!(run("|", "ifoo bar<C-u>x<Esc>"), "|x");
    assert_eq!(run("|", "iab<C-h>c<Esc>"), "a|c");
    assert_eq!(run("|word", "yiwA <C-r>\"<Esc>"), "word wor|d");
    assert_eq!(run("|ab", "A<C-t><Esc>"), "  a|b");
    assert_eq!(run("    |ab", "i<C-d><Esc>"), " | ab");
    assert_eq!(run("|x", "o<C-t>y<Esc>"), "x\n  |y");
}

#[test]
fn insert_ctrl_o_runs_one_command() {
    let mut e = ed("|abc def");
    e.keys("A!<C-o>");
    assert_eq!(
        (e.mode(), e.vim.status()),
        (Mode::Normal, "-- (insert) --".into())
    );
    e.keys("0");
    assert_eq!(e.mode(), Mode::Insert);
    e.keys("X<Esc>");
    assert_eq!(e.show(), "|Xabc def!");
    e.keys("j.");
    assert_eq!(e.show(), "|XXabc def!");
}

#[test]
fn insert_at_last_insert_with_gi() {
    assert_eq!(run("|abc\ndef", "Ax<Esc>jgiy<Esc>"), "abcx|y\ndef");
}

#[test]
fn visual_replace() {
    assert_eq!(run("|abcd", "vllrx"), "|xxxd");
    assert_eq!(run("|ab\ncd\nef", "Vjr-"), "|--\n--\nef");
}

#[test]
fn put_after_with_gp() {
    assert_eq!(run("|ab", "ylgpgp"), "aab|a");
    assert_eq!(run("|one\ntwo", "yyjgp"), "one\ntwo\n|one");
    assert_eq!(run("|one\ntwo\nthree", "yygPx"), "one\n|ne\ntwo\nthree");
}

#[test]
fn g_underscore_goes_to_the_last_non_blank() {
    assert_eq!(run("|ab  ", "g_"), "a|b  ");
    assert_eq!(run("|ab  \ncd", "dg_"), "|  \ncd");
}

#[test]
fn ide_keys_and_zz() {
    let mut e = ed("|a");
    e.keys("gdKgraZZZQ");
    assert_eq!(
        e.log,
        vec![
            Effect::Ide(Ide::Definition),
            Effect::Ide(Ide::Hover),
            Effect::Ide(Ide::CodeActions),
            Effect::Ex(Ex::WriteQuit),
            Effect::Ex(Ex::ForceQuit),
        ]
    );
}

#[test]
fn ctrl_e_and_ctrl_y_scroll_and_keep_the_cursor_on_screen() {
    let text = (0..20)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut e = ed(&format!("|{text}")).rows(0..5);
    e.keys("<C-e>");
    assert_eq!(
        e.log,
        vec![Effect::Reveal {
            row: 1,
            at: RevealAt::Top
        }]
    );
    assert_eq!(e.text.byte_to_line_idx(e.cursor, ropey::LineType::LF_CR), 1);
    let mut e = ed(&format!("|{text}")).rows(5..10);
    e.keys("6G<C-y>");
    assert_eq!(
        e.log.last(),
        Some(&Effect::Reveal {
            row: 4,
            at: RevealAt::Top
        })
    );
    assert_eq!(e.text.byte_to_line_idx(e.cursor, ropey::LineType::LF_CR), 5);
}

#[test]
fn scroll_off_keeps_the_cursor_clear_of_the_edges() {
    use beamarium_vim::Options;
    let text = (0..40)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let opts = Options {
        scroll_off: 3,
        ..Options::default()
    };
    let line = |e: &harness::Ed| e.text.byte_to_line_idx(e.cursor, ropey::LineType::LF_CR);
    let mut e = harness::ed_with(&format!("|{text}"), opts).rows(0..10);
    e.keys("<C-e>");
    assert_eq!(line(&e), 4);
    let mut e = harness::ed_with(&format!("|{text}"), opts).rows(10..20);
    e.keys("12GH");
    assert_eq!(line(&e), 13);
    e.keys("L");
    assert_eq!(line(&e), 16);
    let mut e = harness::ed_with(&format!("|{text}"), opts).rows(0..10);
    e.keys("H");
    assert_eq!(line(&e), 0);
}

#[test]
fn ciw_on_leading_space_replaces_the_whole_run() {
    assert_eq!(run("|  def x # hi", "0ciwxy<Esc>"), "x|ydef x # hi");
}

#[test]
fn inserts_vim_edited_in_undo_in_one_step() {
    for (start, keys, done) in [
        ("x |ab", "A foo bar<C-w>baz<Esc>", "x ab foo baz"),
        ("x |ab", "A foo<C-u>bar<Esc>", "bar"),
        ("x |ab", "A foo<C-h>x<Esc>", "x ab fox"),
        ("x |ab", "A <C-r>\"!<Esc>", "x ab ab!"),
        ("x |ab", "A!<C-t><Esc>", "  x ab!"),
        ("x |ab cd", "cwnew<Esc>", "x new cd"),
        ("x |ab", "o1<C-w>2<Esc>", "x ab\n2"),
        ("x |ab", "3ia<Esc>", "x aaaab"),
        ("x |ab", "RZY<Esc>", "x ZY"),
    ] {
        let mut e = ed(start);
        e.keys("yiw");
        e.keys(keys);
        assert_eq!(e.text.to_string(), done, "{keys}");
        e.keys("u");
        assert_eq!(e.text.to_string(), start.replace('|', ""), "{keys}: one u");
        e.keys("<C-r>");
        assert_eq!(e.text.to_string(), done, "{keys}: one redo");
    }
}
