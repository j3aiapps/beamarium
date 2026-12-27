mod harness;

use beamarium_vim::{Effect, Ex, HELP, Mode};
use harness::ed;

const TEXT: &str =
    "|defp run(a, [b]) do\n  \"str\" word 'q' `t` <x>\nend\n\nnext para 12 abc\nlast\n";

#[test]
fn every_help_row_works() {
    for row in HELP {
        let mut e = ed(TEXT).rows(2..5);
        e.keys(row.example);
        let failed: Vec<_> = e
            .log
            .iter()
            .filter(|f| matches!(f, Effect::Bell | Effect::Ex(Ex::Unknown(_))))
            .collect();
        assert!(
            failed.is_empty(),
            "{} ({}) via {:?}: {failed:?}",
            row.keys,
            row.label,
            row.example
        );
        assert_eq!(
            e.vim.mode(),
            Mode::Normal,
            "{} leaves Normal mode",
            row.keys
        );
    }
}

#[test]
fn rows_are_grouped_together() {
    let mut seen: Vec<&str> = Vec::new();
    for row in HELP {
        if seen.last() != Some(&row.group) {
            assert!(!seen.contains(&row.group), "{} is split", row.group);
            seen.push(row.group);
        }
    }
}
