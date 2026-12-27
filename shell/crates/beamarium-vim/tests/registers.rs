mod harness;

use beamarium_vim::{Effect, Options};
use harness::{ed, ed_with, run};

fn yanks(e: &harness::Ed) -> Vec<(String, bool, bool)> {
    e.log
        .iter()
        .filter_map(|x| match x {
            Effect::Yank {
                text,
                linewise,
                system,
            } => Some((text.clone(), *linewise, *system)),
            _ => None,
        })
        .collect()
}

#[test]
fn named_registers() {
    assert_eq!(run("|foo bar", "\"ayiw$\"ap"), "foo barfo|o");
    assert_eq!(run("|foo bar", "\"ayiww\"Ayiw\"ap"), "foo bfooba|rar");
    assert_eq!(run("|foo bar", "\"ayiw\"byy\"bp"), "foo bar\n|foo bar");
}

#[test]
fn uppercase_register_appends() {
    let mut e = ed("|ab");
    e.keys("\"ayl\"Ayl");
    assert_eq!(yanks(&e).last().unwrap().0, "aa");
}

#[test]
fn yank_register_zero_survives_deletes() {
    assert_eq!(run("|foo bar", "yiwwdiw\"0p"), "foo fo|o");
    assert_eq!(run("|foo bar", "yiwwdiwp"), "foo ba|r");
}

#[test]
fn black_hole_register_keeps_the_unnamed_register() {
    let mut e = ed("|foo bar");
    e.keys("yiww\"_diwp");
    assert_eq!(e.show(), "foo fo|o");
    assert_eq!(yanks(&e).len(), 1);
}

#[test]
fn count_before_or_after_the_register() {
    assert_eq!(run("|a\nb\nc\nd", "2\"add\"ap"), "c\n|a\nb\nd");
    assert_eq!(run("|a\nb\nc\nd", "\"a2dd\"ap"), "c\n|a\nb\nd");
}

#[test]
fn system_registers_copy_to_the_clipboard() {
    let mut e = ed("|foo bar");
    e.keys("\"+yiw");
    assert_eq!(yanks(&e), vec![("foo".to_string(), false, true)]);
    assert_eq!(e.clipboard.as_deref(), Some("foo"));
    e.keys("yiw");
    assert_eq!(yanks(&e)[1], ("foo".to_string(), false, false));
}

#[test]
fn star_register_is_the_clipboard_too() {
    let mut e = ed("|foo bar");
    e.clipboard = Some("XY".into());
    e.keys("\"*P");
    assert_eq!(e.show(), "X|Yfoo bar");
}

#[test]
fn put_from_the_clipboard_uses_text_copied_elsewhere() {
    let mut e = ed("|a\nb");
    e.clipboard = Some("line\n".into());
    e.keys("\"+p");
    assert_eq!(e.show(), "a\n|line\nb");
}

#[test]
fn system_clipboard_option_makes_the_unnamed_register_the_clipboard() {
    let mut e = ed_with(
        "|foo bar",
        Options {
            system_clipboard: true,
            ..Options::default()
        },
    );
    e.keys("yiw");
    assert_eq!(yanks(&e), vec![("foo".to_string(), false, true)]);
    e.clipboard = Some("ZZ".into());
    e.keys("P");
    assert_eq!(e.show(), "Z|Zfoo bar");
}

#[test]
fn our_own_yank_keeps_its_linewise_flag_through_the_clipboard() {
    let mut e = ed_with(
        "|a\nb",
        Options {
            system_clipboard: true,
            ..Options::default()
        },
    );
    e.keys("yyjp");
    assert_eq!(e.show(), "a\nb\n|a");
}

#[test]
fn deletes_and_changes_fill_the_unnamed_register() {
    let mut e = ed("|foo bar");
    e.keys("dwcwx<Esc>");
    assert_eq!(
        yanks(&e),
        vec![("foo ".into(), false, false), ("bar".into(), false, false)]
    );
    let mut e = ed("|a\nb");
    e.keys("dd");
    assert_eq!(yanks(&e), vec![("a\n".into(), true, false)]);
    let mut e = ed("a\n|b");
    e.keys("dd");
    assert_eq!(yanks(&e), vec![("b\n".into(), true, false)]);
}

#[test]
fn linewise_puts_open_lines_below_and_above() {
    assert_eq!(run("|a\nb", "yyjp"), "a\nb\n|a");
    assert_eq!(run("a\n|  b", "yyP"), "a\n  |b\n  b");
    assert_eq!(run("a|b\nc", "yyp"), "ab\n|ab\nc");
}
