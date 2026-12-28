//! The Assistant tab: a chat with the user's own Claude Code about the open project. It
//! reads freely, and every edit, command and evaluation waits for the user's Allow, unless
//! they chose to always allow its kind in this project.

mod allowed;
pub mod bridge;
mod chat;
mod claude;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use beamarium_app::core_client::CoreClient;
use futures::StreamExt as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use gpui_component::text::TextView;
use gpui_component::tooltip::Tooltip;

use crate::editor::EditorPane;
use crate::problems;
use allowed::Allowed;
use chat::{Call, Chat, Item, Mark, State};
use claude::{Event, Launch, Session};

const INSTALL: &str = "https://code.claude.com/docs/en/setup";
/// The most problems a message tells the assistant about, and the most selected text.
const PROBLEMS: usize = 20;
const SELECTED: usize = 4_000;

/// The assistant changed this file, with the user's leave.
pub struct Changed(pub PathBuf);

impl EventEmitter<Changed> for Assistant {}

pub struct Assistant {
    root: PathBuf,
    core: Arc<CoreClient>,
    editor: WeakEntity<EditorPane>,
    /// The environment of the project's toolchain, once the core has told it.
    pub env: BTreeMap<String, String>,
    chat: Chat,
    allowed: Allowed,
    /// The list of what is always allowed shows.
    listing: bool,
    session: Option<Session>,
    /// Counts sessions, so a late event of an old one is not taken for the new one's.
    generation: usize,
    program: Option<PathBuf>,
    skills: Option<PathBuf>,
    skill_list: Vec<(String, String)>,
    input: Entity<TextareaState>,
    scroll: ScrollHandle,
    _typed: Subscription,
}

impl Assistant {
    pub fn new(
        root: PathBuf,
        data_dir: &Path,
        core: Arc<CoreClient>,
        editor: WeakEntity<EditorPane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .submit_on_enter(true)
                .placeholder("Ask about this project")
        });
        let typed = cx.subscribe_in(
            &input,
            window,
            |panel, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    panel.send(window, cx)
                }
            },
        );
        let skills = claude::skills();
        Assistant {
            allowed: Allowed::load(data_dir.join("assistant.json"), &root),
            listing: false,
            root,
            core,
            editor,
            env: BTreeMap::new(),
            chat: Chat::default(),
            session: None,
            generation: 0,
            program: claude::find(),
            skill_list: skills
                .as_deref()
                .map(claude::skill_list)
                .unwrap_or_default(),
            skills,
            input,
            scroll: ScrollHandle::new(),
            _typed: typed,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    pub fn busy(&self) -> bool {
        self.chat.busy
    }

    /// How many calls wait for the user.
    pub fn asking(&self) -> usize {
        self.chat.asking()
    }

    pub fn is_empty(&self) -> bool {
        self.chat.items.is_empty()
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() || self.chat.busy {
            return;
        }
        // Someone who just installed it should not have to restart the app.
        self.program = self.program.take().or_else(claude::find);
        let Some(program) = self.program.clone() else {
            return cx.notify();
        };
        if self.session.is_none()
            && let Err(e) = self.start(program, cx)
        {
            self.chat.note(format!("Claude Code did not start: {e}"));
            return cx.notify();
        }
        let context = self.context(cx);
        if let Some(session) = &self.session {
            session.say(&format!("{text}\n\n<ide>\n{context}</ide>"));
        }
        self.chat.said(&text);
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn start(&mut self, program: PathBuf, cx: &mut Context<Self>) -> std::io::Result<()> {
        let launch = Launch {
            program,
            root: self.root.clone(),
            env: self.env.clone(),
            skills: self.skills.clone(),
            bridge: std::env::current_exe()?,
            tools: self.core.socket_dir().join("tools.sock"),
        };
        let (tx, mut events) = futures::channel::mpsc::unbounded();
        self.session = Some(Session::start(&launch, move |event| {
            let _ = tx.unbounded_send(event);
        })?);
        self.generation += 1;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let current = this.update(cx, |panel, cx| {
                    let current = panel.generation == generation;
                    if current {
                        panel.take(event, cx);
                    }
                    current
                });
                if !matches!(current, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
        Ok(())
    }

    fn take(&mut self, event: Event, cx: &mut Context<Self>) {
        let at_end = self.scroll.offset().y <= -self.scroll.max_offset().y + px(24.);
        if matches!(event, Event::Closed { .. }) {
            self.session = None;
        }
        let asked = match &event {
            Event::Ask { id, .. } => Some(id.clone()),
            _ => None,
        };
        if let Some(path) = self.chat.apply(event) {
            cx.emit(Changed(path));
        }
        if let Some(call) = asked.and_then(|id| self.chat.call(&id))
            && let Some(file) = call.file()
        {
            call.before = std::fs::read_to_string(file).ok();
        }
        self.answer_allowed(cx);
        if at_end || self.chat.asking() > 0 {
            self.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    /// Allows the waiting calls that the user always allows. An edit of a file with unsaved
    /// text still waits, since it would conflict.
    fn answer_allowed(&mut self, cx: &mut Context<Self>) {
        let waiting = self.chat.items.iter().filter_map(|item| match item {
            Item::Call(call) if matches!(call.state, State::Asking(_)) => Some(call),
            _ => None,
        });
        let covered: Vec<_> = waiting
            .filter(|call| self.allowed.covers(call) && !self.unsaved(call, cx))
            .map(|call| call.id.clone())
            .collect();
        for id in covered {
            self.answer(&id, true, cx);
        }
    }

    fn unsaved(&self, call: &Call, cx: &App) -> bool {
        let editor = self.editor.upgrade();
        call.file()
            .zip(editor)
            .is_some_and(|(file, editor)| editor.read(cx).unsaved_under(&file).is_some())
    }

    /// Allows this call, and from now on each one of its kind in this project.
    pub fn always(&mut self, id: &str, cx: &mut Context<Self>) {
        let rule = self.chat.call(id).map(|call| call.clone());
        let Some(rule) = rule.and_then(|call| allowed::rule(&call, &self.root)) else {
            return;
        };
        let saved = self.allowed.add(rule);
        self.kept(saved);
        self.answer(id, true, cx);
        self.answer_allowed(cx);
    }

    fn ask_again(&mut self, rule: &str, cx: &mut Context<Self>) {
        let saved = self.allowed.remove(rule);
        self.kept(saved);
        self.listing &= !self.allowed.rules.is_empty();
        cx.notify();
    }

    fn kept(&mut self, saved: std::io::Result<()>) {
        if let Err(e) = saved {
            self.chat.note(format!(
                "What you always allow could not be saved, so it changes in this window only: {e}"
            ));
        }
    }

    pub fn answer(&mut self, id: &str, allow: bool, cx: &mut Context<Self>) {
        let Some(call) = self.chat.call(id) else {
            return;
        };
        let State::Asking(request) = call.state.clone() else {
            return;
        };
        call.state = match allow {
            true => State::Running,
            false => State::Denied,
        };
        if let Some(session) = &self.session {
            session.answer(&request, &call.input, allow);
        }
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session
            && self.chat.busy
        {
            self.chat.stopping = true;
            session.interrupt();
            cx.notify();
        }
    }

    pub fn new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.session = None;
        self.chat = Chat::default();
        self.focus(window, cx);
        cx.notify();
    }

    /// What the IDE shows now, which goes with each message.
    fn context(&self, cx: &mut Context<Self>) -> String {
        let root = self.root.clone();
        let rel = |path: &Path| {
            path.strip_prefix(&root)
                .unwrap_or(path)
                .display()
                .to_string()
        };
        let mut lines: Vec<String> = ["AGENTS.md", "CLAUDE.md"]
            .into_iter()
            .filter(|name| root.join(name).is_file())
            .map(|name| format!("Project rules: {name}"))
            .collect();
        let shown = self.editor.update(cx, |pane, cx| {
            if let Some((path, state)) = pane.active_path().zip(pane.active_state()) {
                let state = state.read(cx);
                let (text, selected) = (state.text(), state.selected_range());
                let at = gpui_component::RopeExt::offset_to_position(text, state.cursor());
                lines.push(format!("Open file: {}, line {}", rel(path), at.line + 1));
                if !selected.is_empty() {
                    let code: String = text.slice(selected).chars().take(SELECTED).collect();
                    lines.push(format!("Selected:\n{code}"));
                }
            }
            for path in pane.tab_paths() {
                if pane.unsaved_under(path).is_some() {
                    lines.push(format!("Unsaved: {}", rel(path)));
                }
            }
            let problems = pane.problems();
            for p in problems.iter().take(PROBLEMS) {
                let (kind, at) = (problems::severity(p.severity), rel(&p.path));
                lines.push(format!("Problem: {at}:{} {kind}: {}", p.line, p.message));
            }
            if problems.len() > PROBLEMS {
                lines.push(format!("and {} more problems", problems.len() - PROBLEMS));
            }
        });
        if shown.is_err() || lines.is_empty() {
            return "Nothing is open.\n".into();
        }
        lines.join("\n") + "\n"
    }

    /// What the panel shows, for the live checks.
    #[cfg(debug_assertions)]
    pub fn describe(&self) -> serde_json::Value {
        use serde_json::json;
        let items = self.chat.items.iter().map(|item| match item {
            Item::User(text) => json!({"user": text}),
            Item::Text(text) => json!({"text": text}),
            Item::Note(text) => json!({"note": text}),
            Item::Call(call) => json!({
                "call": call.title(&self.root),
                "id": call.id,
                "state": format!("{:?}", call.state),
            }),
        });
        json!({
            "busy": self.chat.busy,
            "asking": self.asking(),
            "live": self.chat.live,
            "always": self.allowed.rules,
            "listing": self.listing,
            "skills": self.skill_list.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            "items": items.collect::<Vec<_>>(),
        })
    }

    /// Answers the first call that waits, for the live checks.
    #[cfg(debug_assertions)]
    pub fn answer_first(&mut self, answer: &str, cx: &mut Context<Self>) {
        let first = self.chat.items.iter().find_map(|item| match item {
            Item::Call(call) if matches!(call.state, State::Asking(_)) => Some(call.id.clone()),
            _ => None,
        });
        if let Some(id) = first {
            match answer {
                "always" => self.always(&id, cx),
                _ => self.answer(&id, answer == "allow", cx),
            }
        }
    }

    fn intro(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let muted = |text: &str| {
            div()
                .text_color(theme.muted_foreground)
                .child(text.to_string())
        };
        let skills = self.skill_list.iter().map(|(name, about)| {
            let start = format!("/beamarium:{name} ");
            div()
                .id(SharedString::from(format!("skill-{name}")))
                .px_2()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary))
                .on_click(cx.listener(move |panel, _, window, cx| {
                    panel
                        .input
                        .update(cx, |input, cx| input.set_value(start.clone(), window, cx));
                    panel.focus(window, cx);
                }))
                .child(div().child(name.replace('-', " ")))
                .child(muted(about).text_xs())
        });
        let missing = self.program.is_none().then(|| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(6.))
                .border_1()
                .border_color(theme.warning)
                .child("The assistant runs Claude Code, which is not on this Mac yet.")
                .child(
                    div()
                        .id("assistant-install")
                        .text_color(theme.link)
                        .cursor_pointer()
                        .child("How to install it")
                        .on_click(|_, _, cx| cx.open_url(INSTALL)),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(missing)
            .child(muted(
                "Ask about the code, an error, or the running node. The assistant reads \
                 freely, and asks before each edit, command, or evaluation, unless you choose Always \
                 allow.",
            ))
            .child(muted(
                "It runs your own Claude Code. Your messages and what it reads go to \
                 Anthropic under your account.",
            ))
            .child(muted("Start with a skill:").mt_1())
            .children(skills)
    }

    fn call(&self, call: &Call, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let (sign, color) = match call.state {
            State::Running => ("…", theme.muted_foreground),
            State::Asking(_) => ("?", theme.warning),
            State::Done => ("✓", theme.success),
            State::Denied => ("Denied:", theme.warning),
            State::Failed(_) => ("✕", theme.danger),
        };
        let failed = match &call.state {
            State::Failed(why) => Some(why.clone()),
            _ => None,
        };
        div()
            .id(SharedString::from(call.id.clone()))
            .flex()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_shrink_0().text_color(color).child(sign))
            .child(div().min_w_0().truncate().child(call.title(&self.root)))
            .when_some(failed, |d, why| {
                d.tooltip(move |window, cx| {
                    let why: String = why.chars().take(600).collect();
                    Tooltip::new(why).build(window, cx)
                })
            })
    }

    /// The question that waits, all of it, with its two answers.
    fn question(&self, call: &Call, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let title = call.title(&self.root);
        let unsaved = self.unsaved(call, cx);
        let rule = allowed::rule(call, &self.root);
        let detail = call.detail();
        // About what fits before the card scrolls.
        let long =
            (detail.len() > 14).then(|| format!("{} lines. Scroll to see all.", detail.len()));
        let lines = detail.into_iter().map(|(mark, text)| {
            let (sign, color) = match mark {
                Mark::Same => (" ", theme.foreground),
                Mark::Out => ("-", theme.danger),
                Mark::In => ("+", theme.success),
            };
            div()
                .flex()
                .gap_1()
                .text_color(color)
                .child(div().flex_shrink_0().w(px(8.)).child(sign))
                .child(div().flex_1().min_w_0().child(text))
        });
        let button = |label: &'static str| {
            let allow = label == "Allow";
            let call = call.id.clone();
            div()
                .id(SharedString::from(format!("{label}-{call}")))
                .px_3()
                .py_1()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .cursor_pointer()
                .when(allow, |d| {
                    d.bg(theme.primary).text_color(theme.primary_foreground)
                })
                .when(!allow, |d| {
                    d.bg(theme.background).hover(|s| s.bg(theme.secondary))
                })
                .on_click(cx.listener(move |panel, _, _, cx| match label {
                    "Always allow" => panel.always(&call, cx),
                    _ => panel.answer(&call, allow, cx),
                }))
                .child(label)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded(px(6.))
            .border_1()
            .border_color(theme.primary)
            .bg(theme.background)
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(format!("{title}?")),
            )
            .when(unsaved, |d| {
                d.child(div().text_xs().text_color(theme.warning).child(
                    "This file has unsaved edits. Save it first, or the two versions will \
                     conflict.",
                ))
            })
            .child(
                div()
                    .id(SharedString::from(format!("detail-{}", call.id)))
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines),
            )
            .children(long.map(|text| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(text)
            }))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(button("Allow"))
                    .children(rule.is_some().then(|| button("Always allow")))
                    .child(button("Deny")),
            )
            .children(rule.map(|rule| {
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Always allow covers: {rule}"))
            }))
    }
}

impl Render for Assistant {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let chip = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_2()
                .py(px(1.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_xs()
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary))
                .child(label)
        };
        let status = match (self.asking(), self.chat.busy) {
            (1.., _) => "Waiting for you",
            (0, true) => "Working…",
            (0, false) => "",
        };
        let bar = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(status),
            )
            .when(self.chat.busy, |d| {
                d.child(
                    chip("assistant-stop", "Stop")
                        .on_click(cx.listener(|panel, _, _, cx| panel.stop(cx))),
                )
            })
            .when(!self.allowed.rules.is_empty(), |d| {
                d.child(
                    chip("assistant-allowed", "Always allowed").on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.listing = !panel.listing;
                            cx.notify();
                        },
                    )),
                )
            })
            .child(
                chip("assistant-new", "New chat")
                    .on_click(cx.listener(|panel, _, window, cx| panel.new_chat(window, cx))),
            );
        let markdown = |id: usize, text: &str| {
            let id = SharedString::from(format!("said-{id}"));
            div().child(TextView::markdown(id, text.to_string()).selectable(true))
        };
        let mut items = Vec::new();
        for (ix, item) in self.chat.items.iter().enumerate() {
            items.push(match item {
                Item::User(text) => div()
                    .p_2()
                    .rounded(px(6.))
                    .bg(theme.secondary)
                    .child(text.clone())
                    .into_any_element(),
                Item::Text(text) => markdown(ix, text).into_any_element(),
                Item::Note(text) => markdown(ix, text)
                    .text_color(theme.warning)
                    .into_any_element(),
                Item::Call(call) => self.call(call, cx).into_any_element(),
            });
        }
        if !self.chat.live.is_empty() {
            items.push(markdown(self.chat.items.len(), &self.chat.live).into_any_element());
        }
        let listed = self.listing.then(|| {
            let rows = self.allowed.rules.iter().enumerate().map(|(ix, rule)| {
                let taken = rule.clone();
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(rule.clone()))
                    .child(
                        div()
                            .id(("ask-again", ix))
                            .flex_shrink_0()
                            .text_color(theme.link)
                            .cursor_pointer()
                            .child("Ask again")
                            .on_click(
                                cx.listener(move |panel, _, _, cx| panel.ask_again(&taken, cx)),
                            ),
                    )
            });
            div()
                .id("assistant-always")
                .flex_shrink_0()
                .max_h(px(200.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(6.))
                .border_1()
                .border_color(theme.border)
                .text_xs()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("Runs without a question in this project:"),
                )
                .children(rows)
        });
        let question = self.chat.items.iter().find_map(|item| match item {
            Item::Call(call) if matches!(call.state, State::Asking(_)) => Some(call),
            _ => None,
        });
        let question = question.map(|call| self.question(call, cx));
        let intro = self.is_empty().then(|| self.intro(cx));
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pb_2()
            .text_sm()
            .when(!self.is_empty() || !self.allowed.rules.is_empty(), |d| {
                d.child(bar)
            })
            .children(listed)
            .child(
                div()
                    .id("assistant-chat")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(intro)
                    .children(items),
            )
            .children(question)
            .child(Textarea::new(&self.input))
    }
}
