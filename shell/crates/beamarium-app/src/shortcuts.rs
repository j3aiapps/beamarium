//! Every command with a key, in one table. The key bindings, the menu bar and the shortcuts
//! screen (⇧⌘/) are built from it, and the screen reads each key back from the keymap, so
//! it shows what a key press really does.

use gpui::{
    Action, App, AppContext as _, Context, Div, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyBinding, Menu, MenuItem, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, actions, div,
    px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{self, Input, InputEvent, InputState};
use gpui_component::kbd::Kbd;
use gpui_component::{ActiveTheme as _, Sizable as _, Theme};

use crate::Workspace;
use crate::appearance::Prefs;

actions!(
    beamarium,
    [
        Quit,
        ShowAbout,
        NewProject,
        OpenProject,
        CloseProject,
        RestartCore,
        CheckForUpdates,
        OpenSettings,
        Save,
        CloseTab,
        GoToFile,
        CommandPalette,
        SelectTheme,
        ShowDocs,
        ExpandMacro,
        EvaluateSelection,
        EvaluateFile,
        CompileFile,
        BuildProject,
        RunTests,
        RunFileTests,
        RunTestAtCursor,
        RunFailedTests,
        RunTestsAgain,
        StopTests,
        ShowTests,
        ToggleTrace,
        StopAllTraces,
        ShowTrace,
        ShowAssistant,
        NewChat,
        StopAssistant,
        ToggleDocsPanel,
        ToggleDocsFollow,
        ToggleDocsWindow,
        ShowConsole,
        ShowTerminal,
        NewTerminal,
        ClearTerminal,
        ShowProblems,
        ClearConsole,
        InterruptEvaluation,
        ToggleConsoleLanguage,
        DocsBack,
        StartNode,
        AttachNode,
        StopNode,
        DetachNode,
        RefreshProcesses,
        SortByMemory,
        SortByMailbox,
        SortByReductions,
        ShowSupervisionTree,
        DiagramZoomIn,
        DiagramZoomOut,
        DiagramFit,
        DiagramFlip,
        ShowShortcuts
    ]
);

struct Command {
    label: &'static str,
    /// The heading it sits under on the shortcuts screen.
    category: &'static str,
    /// The menu bar menu it appears in, if any.
    menu: Option<&'static str>,
    /// A separator goes above it in its menu.
    separated: bool,
    /// The key the app binds. `None` for the editor's own commands, which gpui-component
    /// binds; their keys come from the keymap.
    key: Option<&'static str>,
    action: fn() -> Box<dyn Action>,
}

const APP_MENU: &str = "Beamarium";

/// Where Mac apps have it, and in Help too, where people also look.
const ABOUT: &str = "About Beamarium";

const COMMANDS: &[Command] = &[
    app(ABOUT, APP_MENU, false, None, || Box::new(ShowAbout)),
    app("Settings…", APP_MENU, true, Some("cmd-,"), || {
        Box::new(OpenSettings)
    }),
    app("Check for Updates…", APP_MENU, false, None, || {
        Box::new(CheckForUpdates)
    }),
    app("Restart Core", APP_MENU, false, None, || {
        Box::new(RestartCore)
    }),
    app("Quit Beamarium", APP_MENU, true, Some("cmd-q"), || {
        Box::new(Quit)
    }),
    app("New Project…", "File", false, Some("cmd-shift-n"), || {
        Box::new(NewProject)
    }),
    app("Open Project…", "File", false, Some("cmd-o"), || {
        Box::new(OpenProject)
    }),
    app("Close Project", "File", false, None, || {
        Box::new(CloseProject)
    }),
    app("Save", "File", true, Some("cmd-s"), || Box::new(Save)),
    app("Close Tab", "File", false, Some("cmd-w"), || {
        Box::new(CloseTab)
    }),
    edit("Undo", "Edit", Some("Edit"), false, || {
        Box::new(input::Undo)
    }),
    edit("Redo", "Edit", Some("Edit"), false, || {
        Box::new(input::Redo)
    }),
    edit("Cut", "Edit", Some("Edit"), true, || Box::new(input::Cut)),
    edit("Copy", "Edit", Some("Edit"), false, || {
        Box::new(input::Copy)
    }),
    edit("Paste", "Edit", Some("Edit"), false, || {
        Box::new(input::Paste)
    }),
    edit("Select All", "Edit", Some("Edit"), false, || {
        Box::new(input::SelectAll)
    }),
    edit("Find", "Edit", Some("Edit"), true, || {
        Box::new(input::Search)
    }),
    edit("Find and Replace", "Edit", Some("Edit"), false, || {
        Box::new(input::Replace)
    }),
    edit("Indent", "Edit", None, false, || Box::new(input::Indent)),
    edit("Outdent", "Edit", None, false, || Box::new(input::Outdent)),
    edit("Code actions", "Edit", None, false, || {
        Box::new(input::ToggleCodeActions)
    }),
    edit("Delete the word before", "Edit", None, false, || {
        Box::new(input::DeleteToPreviousWordStart)
    }),
    edit("Delete to line start", "Edit", None, false, || {
        Box::new(input::DeleteToBeginningOfLine)
    }),
    edit("Delete to line end", "Edit", None, false, || {
        Box::new(input::DeleteToEndOfLine)
    }),
    edit("Word back", "Cursor", None, false, || {
        Box::new(input::MoveToPreviousWord)
    }),
    edit("Word forward", "Cursor", None, false, || {
        Box::new(input::MoveToNextWord)
    }),
    edit("Line start", "Cursor", None, false, || {
        Box::new(input::MoveHome)
    }),
    edit("Line end", "Cursor", None, false, || {
        Box::new(input::MoveEnd)
    }),
    edit("File start", "Cursor", None, false, || {
        Box::new(input::MoveToStart)
    }),
    edit("File end", "Cursor", None, false, || {
        Box::new(input::MoveToEnd)
    }),
    edit("Select a word back", "Cursor", None, false, || {
        Box::new(input::SelectToPreviousWordStart)
    }),
    edit("Select a word forward", "Cursor", None, false, || {
        Box::new(input::SelectToNextWordEnd)
    }),
    edit("Select to line start", "Cursor", None, false, || {
        Box::new(input::SelectToStartOfLine)
    }),
    edit("Select to line end", "Cursor", None, false, || {
        Box::new(input::SelectToEndOfLine)
    }),
    app("Go to File…", "Go", false, Some("cmd-p"), || {
        Box::new(GoToFile)
    }),
    app(
        "Command Palette…",
        "Go",
        false,
        Some("cmd-shift-p"),
        || Box::new(CommandPalette),
    ),
    panel("Start the Node", "Runtime", || Box::new(StartNode)),
    panel("Attach to a Node…", "Runtime", || Box::new(AttachNode)),
    panel("Stop the Node", "Runtime", || Box::new(StopNode)),
    panel("Detach from the Node", "Runtime", || Box::new(DetachNode)),
    panel("Refresh Processes", "Runtime", || {
        Box::new(RefreshProcesses)
    }),
    panel("Sort Processes by Memory", "Runtime", || {
        Box::new(SortByMemory)
    }),
    panel("Sort Processes by Mailbox", "Runtime", || {
        Box::new(SortByMailbox)
    }),
    panel("Sort Processes by Reductions", "Runtime", || {
        Box::new(SortByReductions)
    }),
    panel("Show the Supervision Tree", "Diagram", || {
        Box::new(ShowSupervisionTree)
    }),
    panel("Zoom In", "Diagram", || Box::new(DiagramZoomIn)),
    panel("Zoom Out", "Diagram", || Box::new(DiagramZoomOut)),
    panel("Fit the Whole Diagram", "Diagram", || Box::new(DiagramFit)),
    panel("Flip the Layout", "Diagram", || Box::new(DiagramFlip)),
    panel("Color Theme…", "Preferences", || Box::new(SelectTheme)),
    panel("Show or Hide the Panel", "Docs", || {
        Box::new(ToggleDocsPanel)
    }),
    panel("Follow the Cursor", "Docs", || Box::new(ToggleDocsFollow)),
    panel("Back", "Docs", || Box::new(DocsBack)),
    panel("Move to its Own Window or Back", "Docs", || {
        Box::new(ToggleDocsWindow)
    }),
    Command {
        label: "Show the Console",
        category: "Console",
        menu: None,
        separated: false,
        key: Some("ctrl-`"),
        action: || Box::new(ShowConsole),
    },
    panel("Clear", "Console", || Box::new(ClearConsole)),
    panel("Interrupt the Evaluation", "Console", || {
        Box::new(InterruptEvaluation)
    }),
    panel("Switch between Elixir and Erlang", "Console", || {
        Box::new(ToggleConsoleLanguage)
    }),
    Command {
        label: "Show the Terminal",
        category: "Terminal",
        menu: Some("Go"),
        separated: true,
        key: Some("ctrl-shift-`"),
        action: || Box::new(ShowTerminal),
    },
    Command {
        label: "New Terminal",
        category: "Terminal",
        menu: Some("Go"),
        separated: false,
        key: None,
        action: || Box::new(NewTerminal),
    },
    panel("Clear the Terminal", "Terminal", || Box::new(ClearTerminal)),
    panel("Show the Problems", "Problems", || Box::new(ShowProblems)),
    app(
        "Evaluate Selection or Line",
        "Run",
        false,
        Some("cmd-enter"),
        || Box::new(EvaluateSelection),
    ),
    app(
        "Evaluate File",
        "Run",
        false,
        Some("cmd-shift-enter"),
        || Box::new(EvaluateFile),
    ),
    app("Compile File", "Run", true, Some("cmd-b"), || {
        Box::new(CompileFile)
    }),
    app("Build Project", "Run", false, Some("cmd-shift-b"), || {
        Box::new(BuildProject)
    }),
    app("Run Tests", "Run", true, Some("cmd-u"), || {
        Box::new(RunTests)
    }),
    app(
        "Run Tests in File",
        "Run",
        false,
        Some("cmd-shift-u"),
        || Box::new(RunFileTests),
    ),
    app(
        "Run Test at Cursor",
        "Run",
        false,
        Some("ctrl-cmd-u"),
        || Box::new(RunTestAtCursor),
    ),
    app("Run Failed Tests", "Run", false, Some("alt-cmd-u"), || {
        Box::new(RunFailedTests)
    }),
    app("Run Tests Again", "Run", false, None, || {
        Box::new(RunTestsAgain)
    }),
    app("Stop Tests", "Run", false, None, || Box::new(StopTests)),
    panel("Show the Tests", "Tests", || Box::new(ShowTests)),
    app("Toggle Trace", "Run", true, Some("f9"), || {
        Box::new(ToggleTrace)
    }),
    app("Stop All Traces", "Run", false, None, || {
        Box::new(StopAllTraces)
    }),
    panel("Show the Trace", "Trace", || Box::new(ShowTrace)),
    Command {
        label: "Ask the Assistant",
        category: "Assistant",
        menu: None,
        separated: false,
        key: Some("cmd-shift-a"),
        action: || Box::new(ShowAssistant),
    },
    panel("New Chat", "Assistant", || Box::new(NewChat)),
    panel("Stop", "Assistant", || Box::new(StopAssistant)),
    app(
        "Show Documentation",
        "Help",
        false,
        Some("cmd-shift-d"),
        || Box::new(ShowDocs),
    ),
    app("Expand Macro", "Help", false, Some("cmd-shift-m"), || {
        Box::new(ExpandMacro)
    }),
    app(
        "Keyboard Shortcuts",
        "Help",
        false,
        Some("cmd-shift-/"),
        || Box::new(ShowShortcuts),
    ),
    app(ABOUT, "Help", true, None, || Box::new(ShowAbout)),
];

const fn app(
    label: &'static str,
    menu: &'static str,
    separated: bool,
    key: Option<&'static str>,
    action: fn() -> Box<dyn Action>,
) -> Command {
    Command {
        label,
        category: menu,
        menu: Some(menu),
        separated,
        key,
        action,
    }
}

const fn edit(
    label: &'static str,
    category: &'static str,
    menu: Option<&'static str>,
    separated: bool,
    action: fn() -> Box<dyn Action>,
) -> Command {
    Command {
        label,
        category,
        menu,
        separated,
        key: None,
        action,
    }
}

/// A panel button as a command: no key and no menu, so only the palette lists it.
const fn panel(
    label: &'static str,
    category: &'static str,
    action: fn() -> Box<dyn Action>,
) -> Command {
    Command {
        label,
        category,
        menu: None,
        separated: false,
        key: None,
        action,
    }
}

/// The app's own key bindings.
pub fn bindings(cx: &App) -> Vec<KeyBinding> {
    COMMANDS
        .iter()
        .filter_map(|c| {
            let key = c.key?;
            Some(KeyBinding::load(key, (c.action)(), None, false, None, cx).expect(key))
        })
        // With Ctrl and Shift down, macOS names this key by what Shift types on it. The menu
        // shows the first of an action's keys, the one in the table.
        .chain([KeyBinding::new("ctrl-~", ShowTerminal, None)])
        .chain(crate::terminal::bindings())
        .collect()
}

/// The menu bar, menus in the order they first appear in the table.
pub fn menus() -> Vec<Menu> {
    let mut menus: Vec<Menu> = Vec::new();
    for c in COMMANDS {
        let Some(name) = c.menu else { continue };
        let at = match menus.iter().position(|m| m.name.as_ref() == name) {
            Some(at) => at,
            None => {
                menus.push(Menu::new(name));
                menus.len() - 1
            }
        };
        let items = &mut menus[at].items;
        if c.separated && !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.push(MenuItem::Action {
            name: c.label.into(),
            action: (c.action)(),
            os_action: None,
            checked: false,
            disabled: false,
        });
    }
    menus
}

/// A command's key as the keymap has it, such as ⇧⌘/: one with Cmd, Option or Ctrl when
/// there is one, since plain keys such as Home also move the cursor.
fn key_text(action: &dyn Action, cx: &App) -> Option<String> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let bindings: Vec<_> = keymap.bindings_for_action(action).collect();
    let chord = |b: &&KeyBinding| {
        b.keystrokes().iter().all(|k| {
            let m = k.inner().modifiers;
            m.platform || m.alt || m.control
        })
    };
    let binding = bindings
        .iter()
        .rev()
        .find(|b| chord(b))
        .or(bindings.last())?;
    Some(
        binding
            .keystrokes()
            .iter()
            .map(|k| Kbd::format(k.inner()))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Splits a key such as `⇧⌘P` into the keys to press: each modifier, then the rest.
fn caps(keys: &str) -> Vec<SharedString> {
    let rest = keys.trim_start_matches(['⌃', '⌥', '⇧', '⌘']);
    let mut caps: Vec<SharedString> = keys[..keys.len() - rest.len()]
        .chars()
        .map(|c| c.to_string().into())
        .collect();
    if !rest.is_empty() {
        caps.push(rest.to_string().into());
    }
    caps
}

/// Draws a key as one keycap for each key to press. The interface font draws them, since an
/// editor font squeezes symbols such as ⌘ and ⏎ into the width of a letter.
pub fn keycaps(keys: &str, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .gap_1()
        .children(caps(keys).into_iter().map(|cap| keycap(cap, theme)))
}

fn keycap(text: SharedString, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .h(px(22.))
        .min_w(px(22.))
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_color(theme.secondary_foreground)
        .font_family(theme.font_family.clone())
        .text_size(px(14.))
        .line_height(px(20.))
        .child(text)
}

/// A command as the palette lists it.
pub struct PaletteCommand {
    /// The heading and the name, such as `File: Close Tab`.
    pub label: SharedString,
    /// Its key, or empty when it has none.
    pub keys: SharedString,
    pub action: Box<dyn Action>,
}

/// Every command the palette can run: the table, less the two that open the palette.
pub fn palette_commands(cx: &App) -> Vec<PaletteCommand> {
    COMMANDS
        .iter()
        .filter(|c| c.category != "Go")
        .filter(|c| c.label != ABOUT || c.category == APP_MENU)
        .map(|c| {
            let action = (c.action)();
            PaletteCommand {
                label: format!("{}: {}", c.category, c.label.trim_end_matches('…')).into(),
                keys: key_text(&*action, cx).unwrap_or_default().into(),
                action,
            }
        })
        .collect()
}

struct Row {
    category: SharedString,
    label: SharedString,
    keys: SharedString,
    vim: bool,
}

/// Every row the screen can show: the commands, then vim's keys while vim is on.
fn rows(cx: &App) -> Vec<Row> {
    let mut rows: Vec<Row> = COMMANDS
        .iter()
        .filter_map(|c| {
            Some(Row {
                category: c.category.into(),
                label: c.label.into(),
                keys: key_text(&*(c.action)(), cx)?.into(),
                vim: false,
            })
        })
        .collect();
    if Prefs::get(cx).vim.enabled {
        rows.extend(beamarium_vim::HELP.iter().map(|r| Row {
            category: r.group.into(),
            label: r.label.into(),
            keys: r.keys.into(),
            vim: true,
        }));
    }
    rows
}

fn matches(row: &Row, words: &[String]) -> bool {
    let text = format!("{} {} {}", row.category, row.label, row.keys).to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

/// A filter over every row, the rows grouped under their headings. Settings shows one, and
/// so does the shortcuts screen.
pub struct ShortcutsList {
    filter: Entity<InputState>,
    _filter_changed: Subscription,
}

impl ShortcutsList {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter shortcuts"));
        let _filter_changed = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            filter,
            _filter_changed,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.filter.update(cx, |f, cx| f.focus(window, cx));
    }
}

impl Render for ShortcutsList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let words: Vec<String> = self
            .filter
            .read(cx)
            .value()
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let shown: Vec<Row> = rows(cx)
            .into_iter()
            .filter(|r| matches(r, &words))
            .collect();
        let theme = cx.theme().clone();
        let mut list = div().flex().flex_col().gap_0p5();
        let mut heading: Option<SharedString> = None;
        for row in &shown {
            // Vim tells `I` from `l`, which look alike in the interface font.
            let keys = if row.vim {
                keycap(row.keys.clone(), &theme).font_family(theme.mono_font_family.clone())
            } else {
                keycaps(&row.keys, &theme)
            };
            if heading.as_ref() != Some(&row.category) {
                heading = Some(row.category.clone());
                list = list.child(
                    div()
                        .pt_3()
                        .pb_1()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(row.category.clone()),
                );
            }
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_0p5()
                    .text_sm()
                    .child(div().flex_1().min_w_0().child(row.label.clone()))
                    .child(keys),
            );
        }
        let empty = shown.is_empty().then(|| {
            div()
                .py_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("No shortcut matches.")
        });
        let vim_note = (!Prefs::get(cx).vim.enabled).then(|| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Vim keys show here when Vim mode is on.")
        });
        let rows = div()
            .id("shortcuts-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(div().pr_2().child(list).children(empty));
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.filter).small())
            .children(vim_note)
            .child(rows)
    }
}

/// The shortcuts screen (⇧⌘/): the list over the window, focused on its filter.
pub struct ShortcutsView {
    list: Entity<ShortcutsList>,
    /// Where focus was before the screen opened, to give it back on close.
    previous: Option<FocusHandle>,
    workspace: WeakEntity<Workspace>,
}

impl ShortcutsView {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let previous = window.focused(cx);
        let list = cx.new(|cx| ShortcutsList::new(window, cx));
        let filter = list.read(cx).filter.clone();
        filter.update(cx, |f, cx| f.focus(window, cx));
        Self {
            list,
            previous,
            workspace,
        }
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(previous) = self.previous.take() {
            window.focus(&previous, cx);
        }
        let _ = self.workspace.update(cx, |ws, cx| {
            ws.shortcuts = None;
            cx.notify();
        });
    }
}

impl Render for ShortcutsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        div()
            .id("shortcuts-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(48.))
            .bg(theme.overlay)
            .capture_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.close(window, cx);
                }
            }))
            .on_click(cx.listener(|view, _, window, cx| view.close(window, cx)))
            .child(
                div()
                    .id("shortcuts")
                    .w(px(620.))
                    .h(gpui::relative(0.85))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("Keyboard Shortcuts"),
                            )
                            .child(
                                Button::new("shortcuts-close")
                                    .label("Close")
                                    .xsmall()
                                    .ghost()
                                    .on_click(
                                        cx.listener(|view, _, window, cx| view.close(window, cx)),
                                    ),
                            ),
                    )
                    .child(div().flex_1().min_h_0().child(self.list.clone())),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_key_parses_and_each_menu_item_is_unique() {
        for key in COMMANDS.iter().filter_map(|c| c.key) {
            gpui::Keystroke::parse(key).unwrap_or_else(|e| panic!("{key}: {e}"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for c in COMMANDS {
            assert!(
                seen.insert((c.menu, c.label)),
                "{} is listed twice",
                c.label
            );
        }
    }

    #[test]
    fn menus_keep_table_order_and_separators() {
        let menus = menus();
        let names: Vec<_> = menus.iter().map(|m| m.name.to_string()).collect();
        assert_eq!(names, ["Beamarium", "File", "Edit", "Go", "Run", "Help"]);
        let app: Vec<_> = menus[0]
            .items
            .iter()
            .map(|i| match i {
                MenuItem::Action { name, .. } => name.to_string(),
                MenuItem::Separator => "-".into(),
                _ => "?".into(),
            })
            .collect();
        assert_eq!(
            app,
            [
                "About Beamarium",
                "-",
                "Settings…",
                "Check for Updates…",
                "Restart Core",
                "-",
                "Quit Beamarium"
            ]
        );
    }

    #[test]
    fn each_key_to_press_has_its_own_cap() {
        assert_eq!(caps("⇧⌘⏎"), ["⇧", "⌘", "⏎"]);
        assert_eq!(caps("⌘Page Down"), ["⌘", "Page Down"]);
        assert_eq!(caps("F9"), ["F9"]);
        assert!(caps("").is_empty());
    }

    #[test]
    fn the_filter_matches_every_word_in_any_column() {
        let row = Row {
            category: "Vim: motions".into(),
            label: "Word forward".into(),
            keys: "w b e ge".into(),
            vim: true,
        };
        assert!(matches(&row, &["vim".into(), "forward".into()]));
        assert!(matches(&row, &["ge".into()]));
        assert!(!matches(&row, &["vim".into(), "paste".into()]));
    }
}
