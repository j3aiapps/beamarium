//! The Runtime panel's and the diagram's buttons as commands, so the palette can run them.
//! Each command does what its button does and is offered only while that button shows.

use beamarium_protocol::ProcSort;
use gpui::{Action, AnyWindowHandle, App, Entity, Window};

use crate::runtime::PanelButton;
use crate::runtime::diagram_tabs::{Kind, PAGE_SIZE};
use crate::shortcuts::{
    AttachNode, BuildProject, ClearConsole, ClearTerminal, CompileFile, DetachNode, DiagramFit,
    DiagramFlip, DiagramZoomIn, DiagramZoomOut, DocsBack, EvaluateFile, EvaluateSelection,
    ExpandMacro, InterruptEvaluation, NewChat, NewTerminal, RefreshProcesses, RunFailedTests,
    RunFileTests, RunTestAtCursor, RunTests, RunTestsAgain, ShowAssistant, ShowConsole, ShowDocs,
    ShowProblems, ShowSupervisionTree, ShowTerminal, ShowTests, ShowTrace, SortByMailbox,
    SortByMemory, SortByReductions, StartNode, StopAllTraces, StopAssistant, StopNode, StopTests,
    ToggleConsoleLanguage, ToggleDocsFollow, ToggleDocsPanel, ToggleDocsWindow, ToggleTrace,
};
use crate::{BottomTab, RightPane, Workspace};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Node(PanelButton),
    Refresh,
    Sort(ProcSort),
    Tree,
    Zoom(f32),
    Fit,
    Flip,
    ShowDocs,
    DocsPanel,
    DocsFollow,
    DocsBack,
    DocsWindow,
    Console,
    Problems,
    Terminal,
    TerminalNew,
    TerminalClear,
    ConsoleClear,
    ConsoleStop,
    ConsoleLang,
    ExpandMacro,
    Evaluate { file: bool },
    CompileFile,
    BuildProject,
    Tests(crate::TestRun),
    TestsAgain,
    TestsStop,
    TestsTab,
    TraceToggle,
    TraceStop,
    TraceTab,
    Assistant,
    AssistantNew,
    AssistantStop,
}

macro_rules! targets {
    ($($action:ident => $target:expr,)*) => {
        /// The button an action stands for, if it is one of these commands.
        pub fn target(action: &dyn Action) -> Option<Target> {
            $(if action.as_any().is::<$action>() {
                return Some($target);
            })*
            None
        }

        /// Handles each command's action anywhere in the window.
        pub fn register(window: AnyWindowHandle, workspace: &Entity<Workspace>, cx: &mut App) {
            $({
                let ws = workspace.clone();
                cx.on_action(move |_: &$action, cx| {
                    let ws = ws.clone();
                    // The window is busy dispatching, so the command waits until that ends.
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| run($target, &ws, window, cx));
                    });
                });
            })*
        }
    };
}

targets! {
    StartNode => Target::Node(PanelButton::Start),
    AttachNode => Target::Node(PanelButton::Attach),
    StopNode => Target::Node(PanelButton::Stop),
    DetachNode => Target::Node(PanelButton::Detach),
    RefreshProcesses => Target::Refresh,
    SortByMemory => Target::Sort(ProcSort::Memory),
    SortByMailbox => Target::Sort(ProcSort::Mailbox),
    SortByReductions => Target::Sort(ProcSort::Reductions),
    ShowSupervisionTree => Target::Tree,
    DiagramZoomIn => Target::Zoom(beamarium_diagrams::ZOOM_STEP),
    DiagramZoomOut => Target::Zoom(1. / beamarium_diagrams::ZOOM_STEP),
    DiagramFit => Target::Fit,
    DiagramFlip => Target::Flip,
    ShowDocs => Target::ShowDocs,
    ToggleDocsPanel => Target::DocsPanel,
    ToggleDocsFollow => Target::DocsFollow,
    DocsBack => Target::DocsBack,
    ToggleDocsWindow => Target::DocsWindow,
    ShowConsole => Target::Console,
    ShowProblems => Target::Problems,
    ShowTerminal => Target::Terminal,
    NewTerminal => Target::TerminalNew,
    ClearTerminal => Target::TerminalClear,
    ClearConsole => Target::ConsoleClear,
    InterruptEvaluation => Target::ConsoleStop,
    ToggleConsoleLanguage => Target::ConsoleLang,
    ExpandMacro => Target::ExpandMacro,
    EvaluateSelection => Target::Evaluate { file: false },
    EvaluateFile => Target::Evaluate { file: true },
    CompileFile => Target::CompileFile,
    BuildProject => Target::BuildProject,
    RunTests => Target::Tests(crate::TestRun::All),
    RunFileTests => Target::Tests(crate::TestRun::File),
    RunTestAtCursor => Target::Tests(crate::TestRun::Cursor),
    RunFailedTests => Target::Tests(crate::TestRun::Failed),
    RunTestsAgain => Target::TestsAgain,
    StopTests => Target::TestsStop,
    ShowTests => Target::TestsTab,
    ToggleTrace => Target::TraceToggle,
    StopAllTraces => Target::TraceStop,
    ShowTrace => Target::TraceTab,
    ShowAssistant => Target::Assistant,
    NewChat => Target::AssistantNew,
    StopAssistant => Target::AssistantStop,
}

/// Whether the command's button shows right now.
pub fn available(target: Target, ws: &Workspace, cx: &App) -> bool {
    let model = &ws.runtime.read(cx).model;
    let shown = ws.diagrams.read(cx).shown_kind();
    match target {
        Target::Node(button) => model.buttons().contains(&button),
        Target::Refresh | Target::Sort(_) | Target::Tree => model.up_node().is_some(),
        Target::Zoom(_) | Target::Fit => shown.is_some(),
        Target::Flip => shown == Some(Kind::Tree),
        Target::ShowDocs | Target::ExpandMacro => ws.editor.read(cx).active_path().is_some(),
        Target::DocsPanel | Target::DocsFollow | Target::DocsWindow => true,
        Target::Console | Target::Problems | Target::ConsoleLang => true,
        Target::ConsoleClear => true,
        Target::Terminal | Target::TerminalNew => true,
        Target::TerminalClear => ws.terminals.read(cx).active_term().is_some(),
        Target::ConsoleStop => ws.console.read(cx).model.running.is_some(),
        Target::DocsBack => ws.docs.read(cx).model.history() > 0,
        // These say why when they have nothing to act on.
        Target::Evaluate { .. } | Target::CompileFile | Target::BuildProject => true,
        Target::Tests(_) | Target::TestsTab => true,
        Target::TestsAgain => ws.tests.read(cx).ran(),
        Target::TestsStop => ws.tests.read(cx).running(),
        Target::TraceToggle | Target::TraceTab => true,
        Target::Assistant => true,
        Target::AssistantNew => !ws.assistant.read(cx).is_empty(),
        Target::AssistantStop => ws.assistant.read(cx).busy(),
        Target::TraceStop => !ws.traces.read(cx).points().is_empty(),
    }
}

fn run(target: Target, ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let (runtime, diagrams) = {
        let ws = ws.read(cx);
        if !available(target, ws, cx) {
            return;
        }
        (ws.runtime.clone(), ws.diagrams.clone())
    };
    let docs = ws.read(cx).docs.clone();
    let console = ws.read(cx).console.clone();
    let assistant = ws.read(cx).assistant.clone();
    match target {
        Target::Assistant => {
            ws.update(cx, |ws, cx| ws.show_right(RightPane::Assistant, cx));
            return assistant.update(cx, |a, cx| a.focus(window, cx));
        }
        Target::AssistantNew => return assistant.update(cx, |a, cx| a.new_chat(window, cx)),
        Target::AssistantStop => return assistant.update(cx, |a, cx| a.stop(cx)),
        Target::Console => {
            ws.update(cx, |ws, cx| ws.show_bottom(BottomTab::Console, cx));
            return console.update(cx, |c, cx| c.focus(window, cx));
        }
        Target::Problems => {
            return ws.update(cx, |ws, cx| ws.show_bottom(BottomTab::Problems, cx));
        }
        Target::Terminal => return ws.update(cx, |ws, cx| ws.show_terminal(false, window, cx)),
        Target::TerminalNew => return ws.update(cx, |ws, cx| ws.show_terminal(true, window, cx)),
        Target::TerminalClear => {
            let term = ws.read(cx).terminals.read(cx).active_term().cloned();
            if let Some(term) = term {
                term.update(cx, |term, cx| term.clear(cx));
            }
            return;
        }
        Target::ConsoleClear => return console.update(cx, |c, cx| c.clear(window, cx)),
        Target::ConsoleStop => return console.update(cx, |c, cx| c.interrupt(cx)),
        Target::ConsoleLang => return console.update(cx, |c, cx| c.toggle_lang(window, cx)),
        Target::DocsWindow => {
            return ws.update(cx, |ws, cx| ws.toggle_docs_window(window, cx));
        }
        Target::ExpandMacro => return ws.update(cx, |ws, cx| ws.expand_macro(cx)),
        Target::Evaluate { file } => {
            return ws.update(cx, |ws, cx| ws.evaluate(file, window, cx));
        }
        Target::CompileFile => return ws.update(cx, |ws, cx| ws.compile_file(window, cx)),
        Target::BuildProject => return ws.update(cx, |ws, cx| ws.build_project(cx)),
        Target::Tests(run) => return ws.update(cx, |ws, cx| ws.run_tests(run, cx)),
        Target::TestsAgain => {
            let tests = ws.read(cx).tests.clone();
            ws.update(cx, |ws, cx| ws.show_bottom(BottomTab::Tests, cx));
            return tests.update(cx, |tests, cx| tests.again(cx));
        }
        Target::TestsStop => return ws.read(cx).tests.clone().update(cx, |t, _| t.stop()),
        Target::TestsTab => return ws.update(cx, |ws, cx| ws.show_bottom(BottomTab::Tests, cx)),
        Target::TraceToggle => return ws.update(cx, |ws, cx| ws.toggle_trace_at_cursor(cx)),
        Target::TraceStop => {
            return ws
                .read(cx)
                .traces
                .clone()
                .update(cx, |t, cx| t.stop_all(cx));
        }
        Target::TraceTab => return ws.update(cx, |ws, cx| ws.show_bottom(BottomTab::Trace, cx)),
        Target::ShowDocs => {
            ws.update(cx, |ws, cx| {
                if ws.docs_window.is_none() {
                    ws.show_right(RightPane::Docs, cx)
                }
            });
            return docs.update(cx, |d, cx| d.show_at_cursor(cx));
        }
        Target::DocsPanel => {
            return ws.update(cx, |ws, cx| {
                let next = match ws.right {
                    RightPane::Docs => RightPane::Runtime,
                    RightPane::Runtime | RightPane::Assistant => RightPane::Docs,
                };
                ws.show_right(next, cx)
            });
        }
        Target::DocsFollow => return docs.update(cx, |d, cx| d.toggle_follow(cx)),
        Target::DocsBack => return docs.update(cx, |d, cx| d.back(cx)),
        _ => {}
    }
    let view = diagrams.read(cx).shown_view();
    match (target, view) {
        (Target::Node(button), _) => runtime.update(cx, |p, cx| p.press(button, window, cx)),
        (Target::Refresh, _) => runtime.update(cx, |p, cx| p.refresh(cx)),
        (Target::Sort(sort), _) => runtime.update(cx, |p, cx| p.set_sort(sort, cx)),
        (Target::Tree, _) => diagrams.update(cx, |d, cx| d.open_tree(None, PAGE_SIZE, cx)),
        (Target::Zoom(factor), Some(view)) => view.update(cx, |v, cx| v.zoom_by(factor, cx)),
        (Target::Fit, Some(view)) => view.update(cx, |v, cx| v.fit_whole(cx)),
        (Target::Flip, Some(view)) => view.update(cx, |v, cx| v.toggle_dir(cx)),
        _ => {}
    }
}
