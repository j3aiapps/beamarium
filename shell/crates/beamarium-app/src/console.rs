//! The Console: a REPL for the project's node, in one buffer. The buffer holds what was
//! evaluated so far, then a prompt, then what is being typed. Enter evaluates the input on
//! the node that is up, in Elixir or in Erlang, and what the code printed and returned is
//! written under it, with a new prompt. The node keeps the bindings while it runs.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use beamarium_app::core_client::CoreClient;
use beamarium_lsp::lsp_types::CompletionItem;
use beamarium_protocol::{Completion, Lang, ToCore};
use futures::channel::oneshot;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{
    Editor, EditorState, Enter, IndentInline, InputEvent, MoveDown, MoveUp, Position, Rope,
};
use gpui_component::tooltip::Tooltip;

use crate::runtime::RuntimePanel;
use crate::suggest::{self, Suggest};

/// The most inputs Up goes back through.
const HISTORY: usize = 500;
/// The most text the buffer keeps above the prompt. Older lines drop off the top.
const KEPT: usize = 400_000;

pub fn prompt(lang: Lang) -> &'static str {
    match lang {
        Lang::Elixir => "iex> ",
        Lang::Erlang => "erl> ",
    }
}

/// The REPL's text without its editor. `frozen` is everything up to and with the prompt,
/// which typing cannot change. `input` is what follows it.
#[derive(Debug)]
pub struct Transcript {
    pub frozen: String,
    pub input: String,
    pub lang: Lang,
    /// The request that an answer is due for. There is no prompt while one is.
    pub running: Option<u64>,
    history: Vec<String>,
    /// How far back Up has gone: 0 is the draft, 1 the last input.
    back: usize,
    /// What was typed before Up left it.
    draft: String,
}

impl Transcript {
    pub fn new(lang: Lang) -> Self {
        Transcript {
            frozen: prompt(lang).to_string(),
            input: String::new(),
            lang,
            running: None,
            history: Vec::new(),
            back: 0,
            draft: String::new(),
        }
    }

    /// The whole buffer.
    pub fn text(&self) -> String {
        format!("{}{}", self.frozen, self.input)
    }

    /// The editor's text became `value`. An edit after the prompt is the new input. One
    /// that reached above it, or came while an evaluation runs, is refused: false says the
    /// editor must take `text()` back.
    pub fn edited(&mut self, value: &str) -> bool {
        match value.strip_prefix(self.frozen.as_str()) {
            Some(input) if self.running.is_none() || input.is_empty() => {
                self.input = input.to_string();
                true
            }
            _ => false,
        }
    }

    /// Takes the input to evaluate, and moves it above the line the answer goes on. `None`
    /// while an evaluation runs. An empty input gives a new prompt, as a shell does.
    pub fn submit(&mut self) -> Option<String> {
        if self.running.is_some() {
            return None;
        }
        let code = std::mem::take(&mut self.input);
        self.frozen.push_str(&code);
        self.frozen.push('\n');
        if code.trim().is_empty() {
            self.frozen.push_str(prompt(self.lang));
            return None;
        }
        if self.history.last() != Some(&code) {
            self.history.push(code.clone());
        }
        let extra = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..extra);
        (self.back, self.draft) = (0, String::new());
        Some(code)
    }

    /// The input went to the node as request `id`.
    pub fn sent(&mut self, id: u64) {
        self.running = Some(id);
    }

    /// Writes what came of the input, then a new prompt.
    pub fn wrote(&mut self, output: &str, result: &str) {
        self.running = None;
        self.frozen.push_str(output);
        if !output.is_empty() && !output.ends_with('\n') {
            self.frozen.push('\n');
        }
        self.frozen.push_str(result);
        if !result.is_empty() {
            self.frozen.push('\n');
        }
        self.frozen.push_str(prompt(self.lang));
        self.trim();
    }

    /// The node answered request `id`. False if nothing waited for it.
    pub fn answer(
        &mut self,
        id: u64,
        output: &str,
        value: Option<&str>,
        error: Option<&str>,
    ) -> bool {
        if self.running != Some(id) {
            return false;
        }
        self.wrote(output, error.or(value).unwrap_or_default());
        true
    }

    /// Drops whole lines from the top once the text above the prompt is past its size.
    fn trim(&mut self) {
        if self.frozen.len() > KEPT {
            let from = self.frozen.len() - KEPT / 2;
            let cut = self.frozen[..from].rfind('\n').map_or(0, |at| at + 1);
            let cut = (0..=cut).rev().find(|&at| self.frozen.is_char_boundary(at));
            self.frozen.drain(..cut.unwrap_or(0));
        }
    }

    /// Empties the buffer down to the prompt, or to nothing while an evaluation runs.
    pub fn clear(&mut self) {
        self.frozen = match self.running {
            Some(_) => String::new(),
            None => prompt(self.lang).to_string(),
        };
    }

    /// Changes the language of the next input, and the prompt that waits for it.
    pub fn set_lang(&mut self, lang: Lang) {
        if self.running.is_none()
            && let Some(above) = self.frozen.strip_suffix(prompt(self.lang))
        {
            self.frozen = format!("{above}{}", prompt(lang));
        }
        self.lang = lang;
    }

    /// Puts the input one step back in the box. False at the oldest.
    pub fn older(&mut self) -> bool {
        if self.back >= self.history.len() {
            return false;
        }
        if self.back == 0 {
            self.draft = std::mem::take(&mut self.input);
        }
        self.back += 1;
        self.input = self.history[self.history.len() - self.back].clone();
        true
    }

    /// Puts the input one step forward in the box, which at the end is what was typed
    /// before Up. False when Up has not been used.
    pub fn newer(&mut self) -> bool {
        match self.back {
            0 => return false,
            1 => self.input = std::mem::take(&mut self.draft),
            _ => self.input = self.history[self.history.len() - self.back + 1].clone(),
        }
        self.back -= 1;
        true
    }
}

pub struct Console {
    pub model: Transcript,
    /// Whether the user chose the language. Until then it follows the project's kind.
    chose_lang: bool,
    pub editor: Entity<EditorState>,
    /// Set while the console itself writes the editor's text, which is not an edit.
    writing: bool,
    /// The window the console is in, for a change that comes with no window at hand, as
    /// when the node answers.
    window: gpui::AnyWindowHandle,
    core: Arc<CoreClient>,
    runtime: Entity<RuntimePanel>,
    /// The names asked for last, until the node gives them.
    asked: Option<Asked>,
    /// The names that the open menu shows.
    found: suggest::Found,
    /// Whether Up or Down went into the open menu, after which Enter takes its name. Until
    /// then Enter evaluates, as it does with no menu.
    chose_name: bool,
    _editor: Subscription,
}

struct Asked {
    id: u64,
    text: Rope,
    offset: usize,
    reply: oneshot::Sender<Vec<CompletionItem>>,
}

fn language(lang: Lang) -> &'static str {
    match lang {
        Lang::Elixir => "elixir",
        Lang::Erlang => "erlang",
    }
}

impl Console {
    pub fn new(
        core: Arc<CoreClient>,
        runtime: Entity<RuntimePanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = Transcript::new(Lang::Elixir);
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language(model.lang))
                .line_number(false)
                .soft_wrap(true)
                .submit_on_enter(true)
                .default_value(model.text())
        });
        let provider = Rc::new(Suggest(cx.entity().downgrade()));
        editor.update(cx, |editor, _| {
            editor.lsp_mut().completion_provider = Some(provider)
        });
        let _editor = cx.subscribe_in(
            &editor,
            window,
            |console, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => console.edited(window, cx),
                InputEvent::PressEnter { shift: false, .. } => console.submit(window, cx),
                _ => {}
            },
        );
        Console {
            model,
            chose_lang: false,
            editor,
            writing: false,
            window: window.window_handle(),
            core,
            runtime,
            asked: None,
            found: suggest::Found::default(),
            chose_name: false,
            _editor,
        }
    }

    /// Makes the editor show the model's text, with the cursor at its end.
    fn write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.model.text();
        let line = text.matches('\n').count() as u32;
        let column = text.rsplit('\n').next().map_or(0, |l| l.chars().count()) as u32;
        self.writing = true;
        self.editor.update(cx, |editor, cx| {
            editor.set_value(text, window, cx);
            editor.set_cursor_position(Position::new(line, column), window, cx);
        });
        self.writing = false;
        cx.notify();
    }

    /// Writes the model to the editor once this update is over. It must not wait for a
    /// frame, which a window that is covered does not draw.
    fn changed(&mut self, cx: &mut Context<Self>) {
        let (console, handle) = (cx.entity().downgrade(), self.window);
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = console.update(cx, |console, cx| {
                    let focused = console.editor.read(cx).focus_handle(cx).is_focused(window);
                    let before = window.focused(cx);
                    console.write(window, cx);
                    // Writing puts the cursor at the end, which focuses the editor. An
                    // answer must not take the keyboard from the file being edited.
                    if let (false, Some(before)) = (focused, before) {
                        window.focus(&before, cx);
                    }
                });
            });
        });
    }

    fn edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.writing {
            return;
        }
        let value = self.editor.read(cx).value().to_string();
        if !self.model.edited(&value) {
            self.write(window, cx);
            return;
        }
        if self.menu_open(cx) {
            self.narrow(cx);
        }
    }

    fn menu_open(&self, cx: &App) -> bool {
        self.editor.read(cx).completion_menu_state().open
    }

    /// Fits the open menu to the text after an edit. The node's next names replace them.
    fn narrow(&mut self, cx: &mut Context<Self>) {
        self.chose_name = false;
        self.editor.update(cx, |editor, cx| {
            let (text, cursor) = (editor.text().clone(), editor.cursor());
            if self.found.narrow(&text, cursor) {
                let range = self.found.start..cursor;
                let word = text.slice(range.clone()).to_string();
                let items = suggest::items(&self.found.names, range, &text);
                editor.present_completion_items(self.found.start, word, items, cx);
            } else {
                editor.dismiss_completion_overlay(cx);
            }
        });
    }

    /// Asks the node which names the input can end in at `offset` of the buffer. `None`
    /// where there is no node, or no input to go on with.
    pub fn suggest(
        &mut self,
        text: &Rope,
        offset: usize,
        cx: &mut Context<Self>,
    ) -> Option<oneshot::Receiver<Vec<CompletionItem>>> {
        self.asked = None;
        let from = self.model.frozen.len();
        if self.model.running.is_some() || offset <= from || offset > text.len() {
            return None;
        }
        let (project, node) = self.target(cx)?;
        let (lang, code) = (self.model.lang, text.slice(from..offset).to_string());
        let id = self.core.request(|id| ToCore::Complete {
            id,
            project,
            node,
            lang,
            code,
        });
        let (reply, answer) = oneshot::channel();
        self.asked = Some(Asked {
            id,
            text: text.clone(),
            offset,
            reply,
        });
        Some(answer)
    }

    /// The node gave the names for request `id`, which replace `size` bytes before the
    /// cursor. Names for text that has changed since are of no use.
    pub fn suggested(&mut self, id: u64, size: usize, names: Vec<Completion>) {
        let Some(asked) = self.asked.take_if(|asked| asked.id == id) else {
            return;
        };
        let start = asked.offset.saturating_sub(size);
        let items = suggest::items(&names, start..asked.offset, &asked.text);
        self.found = suggest::Found { start, names };
        self.chose_name = false;
        let _ = asked.reply.send(items);
    }

    /// Tab takes the name the menu is on, or asks for names. At the start of a line it
    /// indents.
    fn tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.menu_open(cx);
        let after_name = {
            let editor = self.editor.read(cx);
            let before = editor.text().slice(..editor.cursor());
            before.chars().last().is_some_and(suggest::in_name)
        };
        if !open && !after_name {
            return;
        }
        match open {
            true => self.take_name(window, cx),
            false => self
                .editor
                .update(cx, |editor, cx| editor.show_completions(window, cx)),
        }
        cx.stop_propagation();
    }

    /// Writes the name that the open menu is on, and closes the menu.
    fn take_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let take = Enter {
            secondary: false,
            shift: false,
        };
        self.editor.update(cx, |editor, cx| {
            editor.route_overlay_action(Box::new(take), window, cx);
        });
    }

    /// Enter evaluates, and closes the menu, unless Up or Down chose a name in it.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.menu_open(cx) {
            return;
        }
        if self.chose_name {
            self.take_name(window, cx);
            // The menu lets the key through, which would also start a new line.
            cx.stop_propagation();
        } else {
            self.editor
                .update(cx, |editor, cx| editor.dismiss_completion_overlay(cx));
        }
    }

    /// The project's language, used until the user picks one.
    pub fn project_lang(&mut self, lang: Lang, cx: &mut Context<Self>) {
        if !self.chose_lang && lang != self.model.lang {
            self.model.set_lang(lang);
            self.editor
                .update(cx, |editor, cx| editor.set_highlighter(language(lang), cx));
            self.changed(cx);
        }
    }

    pub fn toggle_lang(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let lang = match self.model.lang {
            Lang::Elixir => Lang::Erlang,
            Lang::Erlang => Lang::Elixir,
        };
        self.choose_lang(lang, window, cx);
    }

    /// The user picked the language, which the project's kind no longer changes.
    pub fn choose_lang(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        self.chose_lang = true;
        self.set_lang(lang, window, cx);
    }

    fn set_lang(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        self.model.set_lang(lang);
        self.editor
            .update(cx, |editor, cx| editor.set_highlighter(language(lang), cx));
        self.write(window, cx);
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.write(window, cx);
    }

    /// The project and its node that is up, where an evaluation goes.
    fn target(&self, cx: &Context<Self>) -> Option<(PathBuf, String)> {
        let model = &self.runtime.read(cx).model;
        Some((model.project.clone()?, model.up_node()?.to_string()))
    }

    /// Evaluates the input on the node.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send(cx);
        self.write(window, cx);
    }

    /// Whether the keyboard is in the console.
    pub fn focused(&self, window: &Window, cx: &App) -> bool {
        self.editor.read(cx).focus_handle(cx).is_focused(window)
    }

    /// Evaluates `code` from a file as if it were typed here, in the file's language. It
    /// takes the place of an input not yet sent, and leaves the keyboard where it is. False
    /// while an evaluation runs.
    pub fn evaluate(
        &mut self,
        code: &str,
        lang: Lang,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.model.running.is_some() {
            return false;
        }
        if self.model.lang != lang {
            self.chose_lang = true;
            self.set_lang(lang, window, cx);
        }
        self.model.input = code.trim().to_string();
        self.send(cx);
        self.changed(cx);
        true
    }

    /// Sends the input to the node and moves it above a new prompt.
    fn send(&mut self, cx: &mut Context<Self>) {
        if let Some(code) = self.model.submit() {
            match self.target(cx) {
                Some((project, node)) => {
                    let lang = self.model.lang;
                    let id = self.core.request(|id| ToCore::Eval {
                        id,
                        project,
                        node,
                        lang,
                        code,
                    });
                    self.model.sent(id);
                }
                None => self.model.wrote(
                    "",
                    "** No node is up. Start or attach one in the Runtime panel.",
                ),
            }
        }
    }

    /// Ends the evaluation that is running on the node.
    pub fn interrupt(&mut self, cx: &mut Context<Self>) {
        if let (Some(_), Some((project, node))) = (self.model.running, self.target(cx)) {
            self.core.send(ToCore::EvalStop { project, node });
        }
    }

    pub fn answer(
        &mut self,
        id: u64,
        output: &str,
        value: Option<&str>,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.model.answer(id, output, value, error) {
            self.changed(cx);
        }
    }

    /// The core went away: an answer that was due will not come.
    pub fn lost(&mut self, why: &str, cx: &mut Context<Self>) {
        self.asked = None;
        if self.model.running.is_some() {
            self.model.wrote("", &format!("** {why}"));
            self.changed(cx);
        }
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.clear();
        self.write(window, cx);
    }

    /// Up or Down on a one-line input, with the cursor in it, walks the earlier inputs.
    /// Anywhere else the key moves the cursor, and in an open menu it moves to a name.
    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu_open(cx) {
            self.chose_name = true;
            return;
        }
        let in_input = self.editor.read(cx).cursor() >= self.model.frozen.len();
        if !in_input || self.model.input.contains('\n') || self.model.running.is_some() {
            return;
        }
        let moved = match older {
            true => self.model.older(),
            false => self.model.newer(),
        };
        if moved {
            self.write(window, cx);
        }
        cx.stop_propagation();
    }
}

impl Render for Console {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let running = self.model.running.is_some();
        let chip = |id: &'static str, label: &'static str, tip: &'static str| {
            div()
                .id(id)
                .px_2()
                .py(px(1.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(label)
        };
        // Both languages show, with the one in use lit, so a click says where it goes.
        let now = self.model.lang;
        let side =
            |id: &'static str, label: &'static str, lang: Lang| {
                div()
                    .id(id)
                    .px_2()
                    .py(px(1.))
                    .cursor_pointer()
                    .when(lang == now, |d| {
                        d.bg(theme.primary).text_color(theme.primary_foreground)
                    })
                    .when(lang != now, |d| {
                        d.text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.secondary))
                    })
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("Evaluate in {label}")).build(window, cx)
                    })
                    .on_click(cx.listener(move |console, _, window, cx| {
                        console.choose_lang(lang, window, cx)
                    }))
                    .child(label)
            };
        let langs = div()
            .flex()
            .rounded(px(5.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_hidden()
            .child(side("console-elixir", "Elixir", Lang::Elixir))
            .child(side("console-erlang", "Erlang", Lang::Erlang));
        div()
            .size_full()
            .min_h_0()
            .relative()
            .text_xs()
            // The editor takes the arrow keys as actions, before any key listener.
            .capture_action(
                cx.listener(|console, _: &MoveUp, window, cx| console.recall(true, window, cx)),
            )
            .capture_action(
                cx.listener(|console, _: &MoveDown, window, cx| console.recall(false, window, cx)),
            )
            .capture_action(
                cx.listener(|console, _: &IndentInline, window, cx| console.tab(window, cx)),
            )
            .capture_action(cx.listener(|console, _: &Enter, window, cx| console.enter(window, cx)))
            .capture_key_down(
                cx.listener(|console, event: &gpui::KeyDownEvent, window, cx| {
                    let key = &event.keystroke;
                    let (ctrl, cmd) = (key.modifiers.control, key.modifiers.platform);
                    match key.key.as_str() {
                        "c" if ctrl => console.interrupt(cx),
                        "l" if ctrl => console.clear(window, cx),
                        "k" if cmd => console.clear(window, cx),
                        "enter" if cmd => console.submit(window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            )
            .child(Editor::new(&self.editor).h_full())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_3()
                    .occlude()
                    .flex()
                    .gap_1()
                    .when(running, |d| {
                        d.child(
                            chip(
                                "console-stop",
                                "Interrupt",
                                "End the running evaluation (⌃C)",
                            )
                            .on_click(cx.listener(|console, _, _, cx| console.interrupt(cx))),
                        )
                    })
                    .child(langs)
                    .child(
                        chip("console-clear", "Clear", "Clear the Console (⌃L)").on_click(
                            cx.listener(|console, _, window, cx| console.clear(window, cx)),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(t: &mut Transcript, input: &str) {
        let value = format!("{}{input}", t.frozen);
        assert!(t.edited(&value));
    }

    #[test]
    fn an_input_and_its_answer_go_above_a_new_prompt() {
        let mut t = Transcript::new(Lang::Elixir);
        assert_eq!(t.text(), "iex> ");
        typed(&mut t, "IO.puts(1); 2");
        assert_eq!(t.submit().as_deref(), Some("IO.puts(1); 2"));
        t.sent(7);
        assert_eq!(t.text(), "iex> IO.puts(1); 2\n");
        assert!(!t.answer(8, "", Some("x"), None));
        assert!(t.answer(7, "1\n", Some("2"), None));
        assert_eq!(t.text(), "iex> IO.puts(1); 2\n1\n2\niex> ");

        typed(&mut t, "1 / 0");
        t.submit();
        t.sent(9);
        assert!(t.answer(9, "partial", None, Some("** (ArithmeticError) bad")));
        assert!(
            t.text()
                .ends_with("iex> 1 / 0\npartial\n** (ArithmeticError) bad\niex> ")
        );
    }

    #[test]
    fn only_the_text_after_the_prompt_can_change() {
        let mut t = Transcript::new(Lang::Elixir);
        typed(&mut t, "1");
        t.submit();
        t.sent(1);
        // Nothing can be typed while the evaluation runs.
        assert!(!t.edited("iex> 1\nx"));
        t.answer(1, "", Some("1"), None);
        assert!(t.edited("iex> 1\n1\niex> ab"));
        assert_eq!(t.input, "ab");
        // An edit that reaches above the prompt is refused and the input stays.
        assert!(!t.edited("iex> 9\n1\niex> ab"));
        assert!(!t.edited("iex> 1\n1\niex>"));
        assert_eq!(t.text(), "iex> 1\n1\niex> ab");
    }

    #[test]
    fn an_empty_input_gives_a_new_prompt_and_is_not_sent() {
        let mut t = Transcript::new(Lang::Erlang);
        typed(&mut t, "  ");
        assert_eq!(t.submit(), None);
        assert_eq!(t.text(), "erl>   \nerl> ");
        assert_eq!(t.running, None);
    }

    #[test]
    fn up_and_down_walk_the_inputs_and_come_back_to_what_was_typed() {
        let mut t = Transcript::new(Lang::Elixir);
        for (id, code) in ["a", "b", "b", "c"].into_iter().enumerate() {
            typed(&mut t, code);
            t.submit();
            t.sent(id as u64);
            t.answer(id as u64, "", Some(""), None);
        }
        typed(&mut t, "dra");
        let mut seen = Vec::new();
        while t.older() {
            seen.push(t.input.clone());
        }
        assert_eq!(seen, ["c", "b", "a"]);
        assert!(t.newer() && t.input == "b");
        assert!(t.newer() && t.input == "c");
        assert!(t.newer() && t.input == "dra");
        assert!(!t.newer());
    }

    #[test]
    fn the_prompt_follows_the_language_and_clear_keeps_only_the_prompt() {
        let mut t = Transcript::new(Lang::Elixir);
        typed(&mut t, "x");
        t.set_lang(Lang::Erlang);
        assert_eq!(t.text(), "erl> x");
        t.submit();
        t.sent(1);
        t.clear();
        assert_eq!(t.text(), "");
        t.answer(1, "", Some("1"), None);
        assert_eq!(t.text(), "1\nerl> ");
        t.clear();
        assert_eq!(t.text(), "erl> ");
    }

    #[test]
    fn old_lines_drop_off_the_top_of_a_long_buffer() {
        let mut t = Transcript::new(Lang::Elixir);
        t.sent(1);
        let output = "line é\n".repeat(KEPT / 6);
        t.answer(1, &output, Some("done"), None);
        assert!(t.frozen.len() <= KEPT / 2 + 20);
        assert!(t.frozen.starts_with("line é\n") && t.frozen.ends_with("done\niex> "));
    }
}
