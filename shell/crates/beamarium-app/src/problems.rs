//! The Problems tab: every diagnostic from every source, for every open project. Clicking a
//! row opens its file at the diagnostic.

use std::path::Path;

use beamarium_lsp::lsp_types::DiagnosticSeverity;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;

use crate::editor::{EditorPane, Problem};

pub fn heading(count: usize, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .px_2()
        .py_1()
        .text_xs()
        .text_color(theme.foreground)
        .child(if count == 0 {
            "Problems".to_string()
        } else {
            format!("Problems ({count})")
        })
}

pub fn severity(severity: Option<DiagnosticSeverity>) -> &'static str {
    match severity {
        Some(DiagnosticSeverity::ERROR) | None => "error",
        Some(DiagnosticSeverity::WARNING) => "warning",
        Some(DiagnosticSeverity::INFORMATION) => "info",
        Some(_) => "hint",
    }
}

/// The errors and warnings listed for files under `project`, counted as the rows show them.
pub fn count(problems: &[Problem], project: &Path) -> (usize, usize) {
    let under = problems.iter().filter(|p| p.path.starts_with(project));
    under.fold((0, 0), |(e, w), p| match severity(p.severity) {
        "error" => (e + 1, w),
        "warning" => (e, w + 1),
        _ => (e, w),
    })
}

pub fn list(
    root: &Path,
    problems: Vec<Problem>,
    editor: Entity<EditorPane>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .id("problems")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .text_xs()
        .when(problems.is_empty(), |d| {
            d.child(
                div()
                    .px_2()
                    .text_color(theme.muted_foreground)
                    .child("No problems"),
            )
        })
        .children(problems.into_iter().enumerate().map(|(ix, problem)| {
            let kind = severity(problem.severity);
            let color = match kind {
                "error" => theme.danger,
                "warning" => theme.warning,
                _ => theme.muted_foreground,
            };
            let file = problem
                .path
                .strip_prefix(root)
                .unwrap_or(&problem.path)
                .display()
                .to_string();
            let message = problem.message.lines().next().unwrap_or("").to_string();
            let editor = editor.clone();
            let (path, at) = (problem.path.clone(), problem.at);
            div()
                .id(("problem", ix))
                .flex()
                .gap_2()
                .px_2()
                .hover(|d| d.bg(theme.list_hover))
                .child(div().w_12().text_color(color).child(kind))
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("{file}:{}:{}", problem.line, problem.column)),
                )
                .child(div().flex_1().truncate().child(message))
                .on_click(move |_, window, cx| {
                    editor.update(cx, |pane, cx| pane.reveal(path.clone(), at, window, cx))
                })
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamarium_lsp::lsp_types::Position;

    fn row(path: &str, severity: Option<DiagnosticSeverity>) -> Problem {
        Problem {
            path: path.into(),
            at: Position::default(),
            line: 7,
            column: 22,
            severity,
            message: "unexpected token: )".into(),
        }
    }

    #[test]
    fn the_build_item_counts_the_rows_the_tab_lists_for_its_project() {
        let rows = [
            row("/w/toy_mix/lib/c.ex", Some(DiagnosticSeverity::ERROR)),
            row("/w/toy_mix/lib/c.ex", Some(DiagnosticSeverity::ERROR)),
            row("/w/toy_mix/lib/c.ex", None),
            row("/w/toy_mix/lib/c.ex", Some(DiagnosticSeverity::WARNING)),
            row("/w/toy_mix/lib/c.ex", Some(DiagnosticSeverity::HINT)),
            row("/w/other/lib/o.ex", Some(DiagnosticSeverity::ERROR)),
        ];
        assert_eq!(count(&rows, Path::new("/w/toy_mix")), (3, 1));
    }
}
