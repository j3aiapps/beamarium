//! The palette: one box over the window. Plain text finds a file by name (⌘P). Text after
//! `>` finds a command (⇧⌘P), so either key reaches both by typing or deleting the `>`.
//! The Color Theme command turns it into a list of themes, each previewed as it is selected.

use std::ops::Range;
use std::path::PathBuf;

use beamarium_app::preferences::Preferences;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Action, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, UniformListScrollHandle,
    WeakEntity, Window, div, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState, Position};
use gpui_component::{ActiveTheme as _, Sizable as _};
use serde_json::json;

use crate::Workspace;
use crate::appearance::Prefs;
use crate::editor::OpenFocus;
use crate::{panel_commands, shortcuts};

/// The most rows the palette lists. A longer list is narrowed by typing, not by scrolling.
const MAX_ROWS: usize = 50;
const ROW_HEIGHT: f32 = 28.;
const LIST_HEIGHT: f32 = ROW_HEIGHT * 12.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Files,
    Commands,
    Themes,
}

impl Mode {
    fn prefix(self) -> &'static str {
        match self {
            Mode::Files | Mode::Themes => "",
            Mode::Commands => ">",
        }
    }
}

/// What the box's text asks for: the mode and the words to match.
pub fn parse(text: &str) -> (Mode, &str) {
    match text.trim_start().strip_prefix('>') {
        Some(rest) => (Mode::Commands, rest.trim()),
        None => (Mode::Files, text.trim()),
    }
}

/// How well `query` matches `text`, or `None` when its letters are not all there in order.
/// Case and spaces in the query are ignored. Letters that sit together or start a word
/// count for more, and a gap between two matched letters counts against.
fn subsequence(query: &str, text: &str) -> Option<i32> {
    let text: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut score = 0;
    let mut at = 0;
    let mut last: Option<usize> = None;
    for q in query.chars().filter(|c| !c.is_whitespace()) {
        let q = q.to_lowercase().next()?;
        let found = at + text[at..].iter().position(|&c| c == q)?;
        let word_start = found == 0 || !text[found - 1].is_alphanumeric();
        score += match last {
            Some(last) if found == last + 1 => 8,
            _ if word_start => 6,
            Some(last) => -((found - last).min(4) as i32),
            None => -(found.min(4) as i32),
        };
        last = Some(found);
        at = found + 1;
    }
    Some(score)
}

/// A file's score for `query`. A match inside the file's name beats one spread over its
/// folders, and of two equal matches the shorter path wins.
pub fn file_score(query: &str, path: &str) -> Option<i32> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let short = -(path.len().min(200) as i32) / 8;
    match subsequence(query, name) {
        Some(score) => Some(1000 + score + short),
        None => subsequence(query, path).map(|score| score + short),
    }
}

/// The best `MAX_ROWS` of `texts` for `query`, best first, as indexes into `texts`. Ties
/// keep the order they came in.
pub fn rank<'a>(
    query: &str,
    texts: impl Iterator<Item = &'a str>,
    score: impl Fn(&str, &str) -> Option<i32>,
) -> Vec<usize> {
    let mut scored: Vec<(i32, usize)> = texts
        .enumerate()
        .filter_map(|(ix, text)| Some((score(query, text)?, ix)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(MAX_ROWS)
        .map(|(_, ix)| ix)
        .collect()
}

pub struct Row {
    pub label: SharedString,
    /// A file's folder, or a command's key.
    pub detail: SharedString,
    /// The index into the palette's files or commands.
    target: usize,
}

pub struct Palette {
    input: Entity<InputState>,
    root: PathBuf,
    /// Every file in the folder, relative to it.
    files: Vec<String>,
    commands: Vec<shortcuts::PaletteCommand>,
    /// Every theme and whether it is a dark one, by name.
    themes: Vec<(SharedString, bool)>,
    /// While the palette lists themes: the preferences to put back if none is chosen, and
    /// whether the app was dark when the list opened.
    choosing_theme: Option<(Preferences, bool)>,
    pub rows: Vec<Row>,
    pub selected: usize,
    scroll: UniformListScrollHandle,
    /// Where focus was before the palette opened, to give it back on close.
    previous: Option<FocusHandle>,
    workspace: WeakEntity<Workspace>,
    _input_changed: Subscription,
}

impl Palette {
    pub fn new(
        mode: Mode,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let previous = window.focused(cx);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(match mode {
                    Mode::Themes => "Pick a color theme",
                    _ => "Find a file by name, or type > for a command",
                })
                .default_value(mode.prefix())
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        Self::cursor_to_end(&input, mode, window, cx);
        let _input_changed = cx.subscribe(&input, |palette, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                palette.refresh(cx);
            }
        });
        let (root, files) = workspace
            .read_with(cx, |ws, cx| {
                let files = ws.tree.read(cx).files();
                let relative = files
                    .iter()
                    .filter_map(|f| Some(f.strip_prefix(&ws.root).ok()?.to_str()?.to_owned()))
                    .collect();
                (ws.root.clone(), relative)
            })
            .unwrap_or_default();
        let mut commands = shortcuts::palette_commands(cx);
        let _ = workspace.read_with(cx, |ws, cx| {
            commands.retain(|c| {
                panel_commands::target(&*c.action)
                    .is_none_or(|target| panel_commands::available(target, ws, cx))
            })
        });
        let mut palette = Palette {
            input,
            root,
            files,
            commands,
            themes: vec![],
            choosing_theme: None,
            rows: vec![],
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            previous,
            workspace,
            _input_changed,
        };
        if mode == Mode::Themes {
            palette.list_themes(cx);
        } else {
            palette.refresh(cx);
        }
        palette
    }

    /// Turns the palette into the theme list, with the theme in use selected.
    fn list_themes(&mut self, cx: &mut Context<Self>) {
        let mut themes: Vec<(SharedString, bool)> = [true, false]
            .into_iter()
            .flat_map(|dark| {
                Prefs::theme_names(dark, cx)
                    .into_iter()
                    .map(move |n| (n, dark))
            })
            .collect();
        themes.sort();
        self.themes = themes;
        let theme = cx.theme();
        let (current, dark) = (theme.theme_name().clone(), theme.mode.is_dark());
        self.choosing_theme = Some((Prefs::get(cx).clone(), dark));
        self.refresh(cx);
        let at = self.rows.iter().position(|r| r.label == current);
        self.select(at.unwrap_or(0), cx);
    }

    /// Leaves the theme list, putting back the theme a preview replaced.
    fn stop_choosing_theme(&mut self, cx: &mut App) {
        if let Some((saved, _)) = self.choosing_theme.take() {
            Prefs::restore(saved, cx);
        }
    }

    /// The preference changes that show theme `ix`: its name, then its mode.
    fn theme_changes(&self, ix: usize) -> [(&'static str, serde_json::Value); 2] {
        let (name, dark) = &self.themes[ix];
        let mode = if *dark { "dark" } else { "light" };
        let slot = if *dark { "theme.dark" } else { "theme.light" };
        [(slot, json!(name)), ("theme.mode", json!(mode))]
    }

    /// Puts the cursor after the mode's prefix, so typing goes after the `>`.
    fn cursor_to_end(input: &Entity<InputState>, mode: Mode, window: &mut Window, cx: &mut App) {
        let column = mode.prefix().len() as u32;
        input.update(cx, |input, cx| {
            input.set_cursor_position(Position::new(0, column), window, cx)
        });
    }

    pub fn text(&self, cx: &App) -> SharedString {
        self.input.read(cx).value()
    }

    pub fn mode(&self, cx: &App) -> Mode {
        match self.choosing_theme {
            Some(_) => Mode::Themes,
            None => parse(&self.text(cx)).0,
        }
    }

    /// Switches to `mode`, keeping the palette open.
    pub fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_choosing_theme(cx);
        self.input
            .update(cx, |input, cx| input.set_value(mode.prefix(), window, cx));
        Self::cursor_to_end(&self.input, mode, window, cx);
        if mode == Mode::Themes {
            self.list_themes(cx);
        } else {
            self.refresh(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let (mode, query) = match self.choosing_theme {
            Some(_) => (Mode::Themes, text.trim()),
            None => parse(&text),
        };
        self.rows = match mode {
            Mode::Themes => rank(query, self.themes.iter().map(|t| t.0.as_ref()), subsequence)
                .into_iter()
                .map(|ix| Row {
                    label: self.themes[ix].0.clone(),
                    detail: if self.themes[ix].1 { "Dark" } else { "Light" }.into(),
                    target: ix,
                })
                .collect(),
            Mode::Files => rank(query, self.files.iter().map(String::as_str), file_score)
                .into_iter()
                .map(|ix| {
                    let (folder, name) = self.files[ix].rsplit_once('/').unwrap_or_default();
                    let name = if name.is_empty() {
                        &self.files[ix]
                    } else {
                        name
                    };
                    Row {
                        label: name.to_owned().into(),
                        detail: folder.to_owned().into(),
                        target: ix,
                    }
                })
                .collect(),
            Mode::Commands => rank(
                query,
                self.commands.iter().map(|c| c.label.as_ref()),
                subsequence,
            )
            .into_iter()
            .map(|ix| Row {
                label: self.commands[ix].label.clone(),
                detail: self.commands[ix].keys.clone(),
                target: ix,
            })
            .collect(),
        };
        self.select(0, cx);
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = ix;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
        if let (Some(_), Some(row)) = (&self.choosing_theme, self.rows.get(ix)) {
            for (name, value) in self.theme_changes(row.target) {
                let _ = Prefs::preview(name, value, cx);
            }
        }
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = self.rows.len() as isize;
        if count > 0 {
            self.select((self.selected as isize + by).rem_euclid(count) as usize, cx);
        }
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut App) {
        self.stop_choosing_theme(cx);
        if let Some(previous) = self.previous.take() {
            window.focus(&previous, cx);
        }
        let _ = self.workspace.update(cx, |ws, cx| {
            ws.palette = None;
            cx.notify();
        });
    }

    /// Closes the palette, then opens the row's file or runs its command where the keyboard
    /// was before the palette opened.
    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix) else {
            return;
        };
        let mode = self.mode(cx);
        let target = row.target;
        let was_dark = self.choosing_theme.as_ref().map(|c| c.1);
        self.close(window, cx);
        match mode {
            Mode::Themes => {
                // The mode setting changes only when the theme is of the other mode, so a
                // window that follows the system keeps following it.
                let [theme, mode] = self.theme_changes(target);
                let keeps_mode = was_dark == Some(self.themes[target].1);
                for (name, value) in [Some(theme), (!keeps_mode).then_some(mode)]
                    .into_iter()
                    .flatten()
                {
                    let _ = Prefs::set(name, value, cx);
                }
            }
            Mode::Files => {
                let path = self.root.join(&self.files[target]);
                let _ = self.workspace.update(cx, |ws, cx| {
                    ws.editor.update(cx, |pane, cx| {
                        pane.open_with(path, OpenFocus::Editor, window, cx)
                    })
                });
            }
            Mode::Commands => {
                let action: Box<dyn Action> = self.commands[target].action.boxed_clone();
                window.dispatch_action(action, cx);
            }
        }
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let theme = cx.theme().clone();
        let keys = self.mode(cx) == Mode::Commands;
        range
            .map(|ix| {
                let row = &self.rows[ix];
                let selected = ix == self.selected;
                let detail = div()
                    .flex_shrink_0()
                    .max_w(gpui::relative(0.6))
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when(keys && !row.detail.is_empty(), |d| {
                        d.px_1p5()
                            .rounded_sm()
                            .bg(theme.secondary)
                            .text_color(theme.secondary_foreground)
                            .font_family(theme.mono_font_family.clone())
                    })
                    .child(row.detail.clone());
                div()
                    .id(("palette-row", ix))
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded_sm()
                    .text_sm()
                    .when(selected, |d| d.bg(theme.list_active))
                    .hover(|d| d.bg(theme.list_hover))
                    .on_click(cx.listener(move |palette, _, window, cx| {
                        cx.stop_propagation();
                        palette.run(ix, window, cx);
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
                    .child(detail)
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let count = self.rows.len();
        let empty = (count == 0).then(|| {
            div()
                .py_3()
                .px_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(match self.mode(cx) {
                    Mode::Themes => "No theme matches.",
                    Mode::Files => "No file matches.",
                    Mode::Commands => "No command matches.",
                })
        });
        let list = (count > 0).then(|| {
            uniform_list("palette-rows", count, cx.processor(Self::render_rows))
                .track_scroll(&self.scroll)
                .w_full()
                .h(px(LIST_HEIGHT.min(ROW_HEIGHT * count as f32)))
        });
        div()
            .id("palette-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(48.))
            .capture_key_down(
                cx.listener(|palette, event: &gpui::KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    let ctrl = key.modifiers.control;
                    match key.key.as_str() {
                        "escape" => palette.close(window, cx),
                        "enter" => palette.run(palette.selected, window, cx),
                        "down" => palette.step(1, cx),
                        "up" => palette.step(-1, cx),
                        "n" if ctrl => palette.step(1, cx),
                        "p" if ctrl => palette.step(-1, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(|palette, _, window, cx| palette.close(window, cx)))
            .child(
                div()
                    .id("palette")
                    .w(px(560.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_lg()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(Input::new(&self.input).small())
                    .children(list)
                    .children(empty),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best(query: &str, files: &[&str]) -> Vec<String> {
        rank(query, files.iter().copied(), file_score)
            .into_iter()
            .map(|ix| files[ix].to_owned())
            .collect()
    }

    #[test]
    fn a_leading_angle_bracket_asks_for_a_command() {
        assert_eq!(parse("work er"), (Mode::Files, "work er"));
        assert_eq!(parse(">"), (Mode::Commands, ""));
        assert_eq!(parse(" > close tab "), (Mode::Commands, "close tab"));
    }

    #[test]
    fn a_file_name_match_beats_a_match_spread_over_folders() {
        let files = [
            "lib/work/pool/supervisor.ex",
            "lib/worker.ex",
            "test/worker_test.exs",
            "README.md",
        ];
        assert_eq!(
            best("worker", &files),
            [
                "lib/worker.ex",
                "test/worker_test.exs",
                "lib/work/pool/supervisor.ex"
            ]
        );
        assert_eq!(best("wps", &files), ["lib/work/pool/supervisor.ex"]);
        assert_eq!(best("zzz", &files), [] as [&str; 0]);
    }

    #[test]
    fn case_and_spaces_in_the_query_do_not_matter() {
        let files = ["lib/toy_mix/counter.ex", "mix.exs"];
        assert_eq!(best("Toy Counter", &files), ["lib/toy_mix/counter.ex"]);
    }

    #[test]
    fn an_empty_query_lists_files_in_order_up_to_the_limit() {
        let files: Vec<String> = (0..MAX_ROWS + 5).map(|n| format!("f{n:03}.ex")).collect();
        let ranked = rank("", files.iter().map(String::as_str), file_score);
        assert_eq!(ranked, (0..MAX_ROWS).collect::<Vec<_>>());
    }

    #[test]
    fn letters_that_start_words_rank_a_command_first() {
        let commands = ["Edit: Select All", "File: Close Tab", "File: Save"];
        let ranked = rank("ct", commands.iter().copied(), subsequence);
        assert_eq!(commands[ranked[0]], "File: Close Tab");
    }
}
