//! The Tests tab: one run of a project's unit tests. It shows the run's state, the tests
//! that failed, and the test tool's output as it comes. Clicking a failed test opens it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use beamarium_app::core_client::CoreClient;
use beamarium_lsp::lsp_types::Position;
use beamarium_protocol::{TestOutcome, TestResult, ToCore};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    ClipboardItem, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window,
    div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::tooltip::Tooltip;

use crate::editor::EditorPane;

/// The output kept, counted from its end. A longer run loses its first lines.
const KEPT: usize = 400_000;
/// The lines of output drawn, counted from the end.
const SHOWN: usize = 1500;

/// What a run covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub project: PathBuf,
    pub file: Option<PathBuf>,
    /// Counted from 1.
    pub line: Option<u32>,
    /// Only the tests that failed when they last ran, as the test tool remembers them.
    pub failed: bool,
}

impl Scope {
    /// What the tab calls the run, such as `test/cart_test.exs:12`.
    pub fn title(&self) -> String {
        let Some(file) = &self.file else {
            return if self.failed {
                "failed tests"
            } else {
                "all tests"
            }
            .into();
        };
        let file = file.strip_prefix(&self.project).unwrap_or(file).display();
        match self.line {
            Some(line) => format!("{file}:{line}"),
            None => file.to_string(),
        }
    }
}

/// A test that failed, where it is when that is known, and why, when the test tool
/// reported its tests one by one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub title: String,
    pub at: Option<(PathBuf, u32)>,
    pub message: Option<String>,
}

/// What the test tool's output says about a run.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// How many tests ran, when the output has a totals line.
    pub tests: Option<u32>,
    pub failed: u32,
    pub failures: Vec<Failure>,
}

/// The number and the text of a line such as `  1) test adds (CartTest)`.
fn numbered(line: &str) -> Option<(u32, &str)> {
    let (number, title) = line.trim_start().split_once(") ")?;
    Some((number.parse().ok()?, title.trim()))
}

/// The first source file and line a line of output names, such as `test/cart_test.exs:12`.
fn place(line: &str) -> Option<(&str, u32)> {
    line.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches(['(', '[', '%']);
        [".exs:", ".ex:", ".erl:", ".hrl:"].iter().find_map(|ext| {
            let at = word.find(ext)? + ext.len();
            let digits: String = word[at..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            Some((&word[..at - 1], digits.parse().ok()?))
        })
    })
}

/// The count before `word` in a totals line such as `1 doctest, 3 tests, 1 failure`.
fn total(line: &str, word: &str) -> Option<u32> {
    line.split(", ").find_map(|part| {
        let (count, what) = part.trim().split_once(' ')?;
        what.starts_with(word).then(|| count.parse().ok())?
    })
}

/// How many tests ran and passed, from ExUnit's `Result: 2/3 passed (...)` or
/// `Result: 3 passed (...)`.
fn result(line: &str) -> Option<(u32, u32)> {
    let counts = line.strip_prefix("Result: ")?.split_once(" passed")?.0;
    match counts.split_once('/') {
        Some((passed, ran)) => Some((ran.parse().ok()?, passed.parse().ok()?)),
        None => counts.parse().ok().map(|ran| (ran, ran)),
    }
}

/// Reads the failed tests and the totals out of ExUnit's or EUnit's output.
pub fn summary(output: &str, project: &Path) -> Summary {
    let mut summary = Summary::default();
    let mut next = 1;
    for line in output.lines() {
        if let Some((number, title)) = numbered(line)
            && number == next
        {
            next += 1;
            summary.failures.push(Failure {
                title: title.to_string(),
                at: None,
                message: None,
            });
        } else if let Some(failure) = summary.failures.last_mut()
            && failure.at.is_none()
            && let Some((file, line)) = place(line)
        {
            failure.at = Some((project.join(file), line));
        }
        if let Some((ran, passed)) = result(line) {
            (summary.tests, summary.failed) = (Some(ran), ran.saturating_sub(passed));
        } else if let Some(failed) = total(line, "failure") {
            let ran = ["doctest", "test", "propert"]
                .iter()
                .filter_map(|word| total(line, word))
                .sum();
            (summary.tests, summary.failed) = (Some(ran), failed);
        }
    }
    summary
}

impl Summary {
    /// This run's totals and failures, then `other`'s.
    fn and(mut self, other: Summary) -> Summary {
        self.tests = match (self.tests, other.tests) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        self.failed += other.failed;
        self.failures.extend(other.failures);
        self
    }
}

/// What EUnit wrote in a rebar3 run's output, up to the Common Test step.
fn eunit_output(output: &str) -> Option<&str> {
    let start = output.find("===> Performing EUnit tests")?;
    let rest = &output[start..];
    Some(rest.find("$ rebar3 ct").map_or(rest, |end| &rest[..end]))
}

/// The totals and failures of a run whose test tool reported each test. A skipped or
/// excluded test did not run, as ExUnit counts it.
pub fn summary_of(results: &[TestResult]) -> Summary {
    let ran = results.iter().filter(|r| {
        matches!(
            r.outcome,
            TestOutcome::Passed | TestOutcome::Failed | TestOutcome::Invalid
        )
    });
    let failures: Vec<Failure> = results
        .iter()
        .filter(|r| matches!(r.outcome, TestOutcome::Failed | TestOutcome::Invalid))
        .map(|r| Failure {
            title: format!("{} ({})", r.name, r.module),
            at: r
                .file
                .clone()
                .and_then(|file| Some((file, r.failed_at.or(r.line)?))),
            message: r.message.clone(),
        })
        .collect();
    Summary {
        tests: Some(ran.count() as u32),
        failed: failures.len() as u32,
        failures,
    }
}

/// A failed test as the editor marks it: the line it failed on, from 1, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub file: PathBuf,
    pub line: u32,
    pub message: String,
}

/// The tests that failed when they last ran, by project, module and name. A run of one file
/// or one test, or of the failed ones, changes only the tests it ran; a run of all tests
/// replaces its project's.
#[derive(Debug, Default)]
pub struct Failing {
    tests: BTreeMap<(PathBuf, String, String), Failed>,
}

impl Failing {
    /// Takes what a run reported, and returns each file whose failures may have changed,
    /// with every failure it has now. A file with none is in it, to clear its marks.
    pub fn ran(&mut self, scope: &Scope, results: &[TestResult]) -> BTreeMap<PathBuf, Vec<Failed>> {
        let mut files: BTreeSet<PathBuf> = BTreeSet::new();
        if scope.file.is_none() && !scope.failed {
            self.tests.retain(|(project, _, _), failed| {
                let keep = *project != scope.project;
                if !keep {
                    files.insert(failed.file.clone());
                }
                keep
            });
        }
        for r in results {
            if !matches!(
                r.outcome,
                TestOutcome::Passed | TestOutcome::Failed | TestOutcome::Invalid
            ) {
                continue;
            }
            let key = (scope.project.clone(), r.module.clone(), r.name.clone());
            if let Some(was) = self.tests.remove(&key) {
                files.insert(was.file);
            }
            let (Some(file), Some(line)) = (&r.file, r.failed_at.or(r.line)) else {
                continue;
            };
            files.insert(file.clone());
            if r.outcome != TestOutcome::Passed {
                let message = failed_message(&r.name, r.message.as_deref());
                let file = file.clone();
                self.tests.insert(
                    key,
                    Failed {
                        file,
                        line,
                        message,
                    },
                );
            }
        }
        files
            .into_iter()
            .map(|file| {
                let failed = self
                    .tests
                    .values()
                    .filter(|f| f.file == file)
                    .cloned()
                    .collect();
                (file, failed)
            })
            .collect()
    }
}

/// What a failed test's mark says, as Markdown: the test and the first line of why, which
/// the Problems tab shows, then the rest as code, so values keep their lines.
fn failed_message(name: &str, why: Option<&str>) -> String {
    let why = why.map(str::trim).unwrap_or("");
    let (headline, rest) = why.split_once('\n').unwrap_or((why, ""));
    let rest = rest.trim_end();
    match (headline.trim(), rest) {
        ("", _) => format!("{name} failed"),
        (headline, "") => format!("{name}: {headline}"),
        (headline, rest) => format!("{name}: {headline}\n\n```\n{rest}\n```"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Running,
    /// The tool ended with this exit status.
    Done {
        status: i32,
        ms: u64,
    },
    /// The run did not end by itself: it was stopped or could not start.
    Ended(String),
}

struct Run {
    id: u64,
    scope: Scope,
    output: String,
    state: State,
    /// Each test's result, once the run has ended, when the test tool reported them.
    results: Option<Vec<TestResult>>,
}

impl Run {
    /// From the results when there are some, else from the output. A rebar3 run's results
    /// come from Common Test alone, so EUnit's part of its output still counts.
    fn summary(&self) -> Summary {
        let project = &self.scope.project;
        match &self.results {
            Some(results) => match eunit_output(&self.output) {
                Some(eunit) => summary(eunit, project).and(summary_of(results)),
                None => summary_of(results),
            },
            None => summary(&self.output, project),
        }
    }
}

pub struct TestsPanel {
    core: Arc<CoreClient>,
    editor: WeakEntity<EditorPane>,
    run: Option<Run>,
    failing: Failing,
    scroll: ScrollHandle,
}

impl TestsPanel {
    pub fn new(core: Arc<CoreClient>, editor: WeakEntity<EditorPane>) -> Self {
        TestsPanel {
            core,
            editor,
            run: None,
            failing: Failing::default(),
            scroll: ScrollHandle::new(),
        }
    }

    /// Starts a run of `scope`. The core ends the project's run before it, if one is on.
    pub fn start(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let (project, file, line) = (scope.project.clone(), scope.file.clone(), scope.line);
        let failed = scope.failed;
        let id = self.core.request(|id| ToCore::Test {
            id,
            project,
            file,
            line,
            failed,
        });
        self.run = Some(Run {
            id,
            scope,
            output: String::new(),
            state: State::Running,
            results: None,
        });
        cx.notify();
    }

    /// Runs what the last run ran.
    pub fn again(&mut self, cx: &mut Context<Self>) {
        if let Some(scope) = self.run.as_ref().map(|run| run.scope.clone()) {
            self.start(scope, cx);
        }
    }

    /// Runs the tests of the last run's project that failed when they last ran.
    pub fn failed_again(&mut self, cx: &mut Context<Self>) {
        if let Some(project) = self.run.as_ref().map(|run| run.scope.project.clone()) {
            let scope = Scope {
                project,
                file: None,
                line: None,
                failed: true,
            };
            self.start(scope, cx);
        }
    }

    pub fn stop(&mut self) {
        if let Some(run) = self.run.as_ref().filter(|run| run.state == State::Running) {
            self.core.send(ToCore::TestStop {
                project: run.scope.project.clone(),
            });
        }
    }

    pub fn running(&self) -> bool {
        matches!(&self.run, Some(run) if run.state == State::Running)
    }

    pub fn ran(&self) -> bool {
        self.run.is_some()
    }

    /// More output of run `id`. Output of an older run is dropped.
    pub fn output(&mut self, id: u64, text: &str, cx: &mut Context<Self>) {
        let Some(run) = self.run.as_mut().filter(|run| run.id == id) else {
            return;
        };
        run.output.push_str(text);
        if run.output.len() > KEPT {
            let mut cut = run.output.len() - KEPT;
            while !run.output.is_char_boundary(cut) {
                cut += 1;
            }
            let line = run.output[cut..].find('\n').map_or(cut, |at| cut + at + 1);
            run.output.drain(..line);
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Run `id` ended.
    pub fn ended(
        &mut self,
        id: u64,
        status: Option<i32>,
        ms: u64,
        error: Option<String>,
        results: Option<Vec<TestResult>>,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.run.as_mut().filter(|run| run.id == id) else {
            return;
        };
        if let Some(results) = &results {
            let files = self.failing.ran(&run.scope, results);
            let _ = self
                .editor
                .update(cx, |pane, cx| pane.test_failures(files, cx));
        }
        run.results = results;
        run.state = match (status, error) {
            (Some(status), None) => State::Done { status, ms },
            (_, error) => State::Ended(error.unwrap_or_else(|| "The run ended.".into())),
        };
        cx.notify();
    }

    /// How many tests the last run failed, for the tab's heading.
    pub fn failed(&self) -> usize {
        self.run.as_ref().map_or(0, |run| {
            let summary = run.summary();
            (summary.failed as usize).max(summary.failures.len())
        })
    }

    /// The run's state in words, and whether it is bad news.
    pub fn status(&self) -> Option<(String, bool)> {
        let run = self.run.as_ref()?;
        let title = run.scope.title();
        Some(match &run.state {
            State::Running => (format!("Running {title}…"), false),
            State::Ended(why) => (why.clone(), true),
            State::Done { status, ms } => {
                let summary = run.summary();
                let secs = *ms as f64 / 1000.;
                let text = match (summary.tests, summary.failed, *status) {
                    (Some(tests), 0, 0) => format!("{tests} passed"),
                    (Some(tests), failed, _) if failed > 0 => {
                        format!("{failed} of {tests} failed")
                    }
                    (_, _, 0) => "Passed".to_string(),
                    _ => "The tests did not run. See the output.".to_string(),
                };
                (format!("{text} · {title} · {secs:.1} s"), *status != 0)
            }
        })
    }

    pub fn text(&self) -> &str {
        self.run.as_ref().map_or("", |run| &run.output)
    }
}

impl Render for TestsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let chip = |id: &'static str, label: &'static str, tip: &'static str| {
            div()
                .id(id)
                .px_2()
                .py(px(1.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(label)
        };
        let Some(run) = &self.run else {
            return div()
                .size_full()
                .px_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("No test run yet. Run Tests (⌘U) runs the project's tests.")
                .into_any_element();
        };
        let (status, bad) = self.status().unwrap_or_default();
        let any_failed = self.failed() > 0;
        let running = run.state == State::Running;
        let failures = run.summary().failures;
        let lines = run.output.lines().count();
        let shown: SharedString = run
            .output
            .lines()
            .skip(lines.saturating_sub(SHOWN))
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let editor = self.editor.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_xs()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pb_1()
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(match (running, bad) {
                                (true, _) => theme.muted_foreground,
                                (_, true) => theme.danger,
                                _ => theme.success,
                            })
                            .child(status),
                    )
                    .when(running, |d| {
                        d.child(
                            chip("tests-stop", "Stop", "End this run")
                                .on_click(cx.listener(|panel, _, _, _| panel.stop())),
                        )
                    })
                    .when(!running && any_failed, |d| {
                        d.child(
                            chip(
                                "tests-failed",
                                "Run Failed",
                                "Run only the tests that failed",
                            )
                            .on_click(cx.listener(|panel, _, _, cx| panel.failed_again(cx))),
                        )
                    })
                    .when(!running, |d| {
                        d.child(
                            chip("tests-again", "Run Again", "Run the same tests again")
                                .on_click(cx.listener(|panel, _, _, cx| panel.again(cx))),
                        )
                    })
                    .child(
                        chip("tests-copy", "Copy Output", "Copy the test tool's output").on_click(
                            cx.listener(|panel, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    panel.text().to_string(),
                                ))
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .id("tests-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .children(failures.into_iter().enumerate().map(|(ix, failure)| {
                        let editor = editor.clone();
                        let at = failure.at.clone();
                        let place = at.as_ref().map(|(path, line)| {
                            let path = path.strip_prefix(&run.scope.project).unwrap_or(path);
                            format!("{}:{line}", path.display())
                        });
                        // The message's first line says what failed. The rest is in the output.
                        let why = failure
                            .message
                            .as_deref()
                            .and_then(|m| m.lines().find(|l| !l.trim().is_empty()))
                            .map(|l| l.trim().to_string());
                        div()
                            .id(("test-failure", ix))
                            .px_2()
                            .hover(|d| d.bg(theme.list_hover))
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(div().text_color(theme.danger).child("failed"))
                                    .child(div().child(failure.title))
                                    .children(place.map(|p| {
                                        div().text_color(theme.muted_foreground).child(p)
                                    })),
                            )
                            .children(why.map(|why| {
                                div()
                                    .pl(px(46.))
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(why)
                            }))
                            .when_some(at, |d, (path, line)| {
                                d.cursor_pointer().on_click(move |_, window, cx| {
                                    let at = Position::new(line.saturating_sub(1), 0);
                                    let _ = editor.update(cx, |pane, cx| {
                                        pane.reveal(path.clone(), at, window, cx)
                                    });
                                })
                            })
                    }))
                    .child(
                        div()
                            .px_2()
                            .pt_1()
                            .font_family(theme.mono_font_family.clone())
                            .text_color(theme.foreground)
                            .whitespace_nowrap()
                            .child(shown),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXUNIT: &str = "$ mix test
Compiling 1 file (.ex)
..

  1) test adds an item (ShopCartTest)
     test/shop_cart_test.exs:8
     Assertion with == failed
     code:  assert ShopCart.add(1, 2) == 4
     left:  3
     right: 4
     stacktrace:
       test/shop_cart_test.exs:9: (test)

  2) test empties (ShopCartTest)
     test/shop_cart_test.exs:12
     ** (RuntimeError) no
     stacktrace:
       (shop_cart 0.1.0) lib/shop_cart.ex:5: ShopCart.empty/0

Finished in 0.02 seconds (0.00s async, 0.02s sync)
1 doctest, 4 tests, 2 failures
";

    const EUNIT: &str = "$ rebar3 eunit
===> Performing EUnit tests...
F.
Failures:

  1) toy_tests:bad_test/0: module 'toy_tests'
     Failure/Error: ?assertEqual(1, 2)
       expected: 1
            got: 2
     %% /w/toy/test/toy_tests.erl:8:in `toy_tests:bad_test/0`
     Output:

Finished in 0.012 seconds
2 tests, 1 failures
===> Error running tests
";

    #[test]
    fn exunit_failures_come_with_the_line_of_their_test() {
        let summary = summary(EXUNIT, Path::new("/w/shop"));
        assert_eq!((summary.tests, summary.failed), (Some(5), 2));
        let got: Vec<_> = summary
            .failures
            .iter()
            .map(|f| (f.title.as_str(), f.at.clone()))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "test adds an item (ShopCartTest)",
                    Some(("/w/shop/test/shop_cart_test.exs".into(), 8))
                ),
                (
                    "test empties (ShopCartTest)",
                    Some(("/w/shop/test/shop_cart_test.exs".into(), 12))
                ),
            ]
        );
    }

    #[test]
    fn eunit_failures_come_with_the_line_that_failed() {
        let summary = summary(EUNIT, Path::new("/w/toy"));
        assert_eq!((summary.tests, summary.failed), (Some(2), 1));
        assert_eq!(
            summary.failures,
            [Failure {
                title: "toy_tests:bad_test/0: module 'toy_tests'".into(),
                at: Some(("/w/toy/test/toy_tests.erl".into(), 8)),
                message: None,
            }]
        );
    }

    fn result(name: &str, outcome: TestOutcome) -> TestResult {
        TestResult {
            module: "CartTest".into(),
            name: name.into(),
            file: Some("/w/test/cart_test.exs".into()),
            line: Some(4),
            outcome,
            us: 10,
            message: None,
            failed_at: None,
        }
    }

    #[test]
    fn reported_results_count_what_ran_and_place_each_failure_where_it_failed() {
        let results = [
            result("test passes", TestOutcome::Passed),
            TestResult {
                message: Some("Assertion with == failed\nleft:  2".into()),
                failed_at: Some(6),
                ..result("test adds", TestOutcome::Failed)
            },
            TestResult {
                file: None,
                ..result("test broken setup", TestOutcome::Invalid)
            },
            result("test later", TestOutcome::Skipped),
            result("test other", TestOutcome::Excluded),
        ];
        let summary = summary_of(&results);
        assert_eq!((summary.tests, summary.failed), (Some(3), 2));
        assert_eq!(
            summary.failures[0],
            Failure {
                title: "test adds (CartTest)".into(),
                at: Some(("/w/test/cart_test.exs".into(), 6)),
                message: Some("Assertion with == failed\nleft:  2".into()),
            }
        );
        assert_eq!(summary.failures[1].at, None);
    }

    #[test]
    fn a_run_of_one_test_changes_only_that_test_and_a_full_run_replaces_all() {
        let all = Scope {
            project: "/w".into(),
            file: None,
            line: None,
            failed: false,
        };
        let failed_ones = Scope {
            failed: true,
            ..all.clone()
        };
        let one = Scope {
            file: Some("/w/test/cart_test.exs".into()),
            line: Some(4),
            ..all.clone()
        };
        let failed = |name: &str, at: u32| TestResult {
            message: Some(format!("  {name} broke\n")),
            failed_at: Some(at),
            ..result(name, TestOutcome::Failed)
        };
        let cart = PathBuf::from("/w/test/cart_test.exs");
        let mut failing = Failing::default();

        let files = failing.ran(&all, &[failed("test adds", 6), failed("test empties", 9)]);
        let lines = |files: &BTreeMap<PathBuf, Vec<Failed>>| -> Vec<u32> {
            files[&cart].iter().map(|f| f.line).collect()
        };
        assert_eq!(lines(&files), [6, 9]);
        assert_eq!(files[&cart][0].message, "test adds: test adds broke");
        assert_eq!(
            failed_message(
                "test adds",
                Some("Assertion with == failed\ncode:  assert 2 == 3\nleft:  2\n")
            ),
            "test adds: Assertion with == failed\n\n```\ncode:  assert 2 == 3\nleft:  2\n```"
        );
        assert_eq!(failed_message("test adds", None), "test adds failed");

        let files = failing.ran(
            &one,
            &[
                result("test adds", TestOutcome::Passed),
                result("test empties", TestOutcome::Excluded),
            ],
        );
        assert_eq!(lines(&files), [9], "an excluded test keeps its mark");

        assert!(
            failing.ran(&failed_ones, &[]).is_empty(),
            "a run of the failed tests clears nothing it did not run"
        );
        let files = failing.ran(&failed_ones, &[result("test empties", TestOutcome::Passed)]);
        assert_eq!(
            lines(&files),
            Vec::<u32>::new(),
            "a failed test that passes again loses its mark"
        );
        failing.ran(&all, &[failed("test empties", 9)]);

        let gone = TestResult {
            file: Some("/w/test/new_test.exs".into()),
            ..result("test new", TestOutcome::Passed)
        };
        let files = failing.ran(&all, &[gone]);
        assert_eq!(
            lines(&files),
            Vec::<u32>::new(),
            "a full run clears what it no longer reports"
        );
    }

    #[test]
    fn a_rebar3_run_counts_eunit_from_its_output_and_common_test_from_its_results() {
        let output = format!("{EUNIT}$ rebar3 ct\n%%% counter_SUITE ==> breaks: FAILED\n");
        let run = Run {
            id: 1,
            scope: Scope {
                project: "/w".into(),
                file: None,
                line: None,
                failed: false,
            },
            output,
            state: State::Done { status: 1, ms: 9 },
            results: Some(vec![
                result("adds", TestOutcome::Passed),
                TestResult {
                    failed_at: Some(14),
                    ..result("breaks", TestOutcome::Failed)
                },
            ]),
        };
        let summary = run.summary();
        assert_eq!((summary.tests, summary.failed), (Some(4), 2));
        let titles: Vec<_> = summary.failures.iter().map(|f| f.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "toy_tests:bad_test/0: module 'toy_tests'",
                "breaks (CartTest)"
            ]
        );
    }

    #[test]
    fn newer_exunit_totals_read_too() {
        let failed = "Result: 2/3 passed (1/1 doctest, 1/2 tests)\nFailed: 1 test\n";
        let summary = super::summary(failed, Path::new("/w"));
        assert_eq!((summary.tests, summary.failed), (Some(3), 1));
        let green = super::summary("Result: 3 passed (1 doctest, 2 tests)\n", Path::new("/w"));
        assert_eq!((green.tests, green.failed), (Some(3), 0));
    }

    #[test]
    fn a_green_run_has_totals_and_no_failures() {
        let summary = summary(
            "...\nFinished in 0.01 seconds\n3 tests, 0 failures\n",
            Path::new("/w"),
        );
        assert_eq!(
            summary,
            Summary {
                tests: Some(3),
                failed: 0,
                failures: vec![]
            }
        );
    }

    #[test]
    fn a_run_is_named_for_what_it_covers() {
        let scope = |file: Option<&str>, line| Scope {
            project: "/w/shop".into(),
            file: file.map(PathBuf::from),
            line,
            failed: false,
        };
        assert_eq!(scope(None, None).title(), "all tests");
        let failed = Scope {
            failed: true,
            ..scope(None, None)
        };
        assert_eq!(failed.title(), "failed tests");
        assert_eq!(
            scope(Some("/w/shop/test/a_test.exs"), None).title(),
            "test/a_test.exs"
        );
        assert_eq!(
            scope(Some("/w/shop/test/a_test.exs"), Some(7)).title(),
            "test/a_test.exs:7"
        );
    }
}
