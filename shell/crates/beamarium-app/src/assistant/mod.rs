//! The Assistant tab: a chat about the open project with the user's own Claude Code or Codex,
//! or with a local model.
//! It reads freely, and every edit, command and evaluation waits for the user's Allow, unless
//! they chose to always allow its kind in this project.

mod allowed;
pub mod bridge;
mod chat;
pub mod chatgpt;
mod claude;
mod codex;
pub mod local;
mod session;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use beamarium_app::core_client::CoreClient;
use beamarium_app::preferences::{DEFAULT_MODEL, Engine};
use futures::StreamExt as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, App, AppContext as _, Context, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::text::TextView;
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Sizable as _};

use crate::appearance::Prefs;
use crate::editor::EditorPane;
use crate::problems;
use allowed::Allowed;
use chat::{Call, Chat, Item, Mark, State};
use session::{Event, Launch, Model, Session};

pub fn install_page(engine: Engine) -> &'static str {
    match engine {
        Engine::Claude => "https://code.claude.com/docs/en/setup",
        Engine::Codex => "https://developers.openai.com/codex/cli",
        Engine::Local => "https://docs.ollama.com/quickstart",
    }
}

pub fn installed(engine: Engine) -> bool {
    session::find(engine).is_some()
}

/// Where a sign-in with ChatGPT is, besides what is saved of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum SignIn {
    #[default]
    Idle,
    /// The page is open in the browser.
    Waiting,
    Leaving,
    /// How the last one ended, when that needs saying.
    Said(String),
}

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
    /// Codex's folder in the app's data.
    codex_home: PathBuf,
    claude_helpers: PathBuf,
    chatgpt: chatgpt::Store,
    account: chatgpt::Status,
    sign_in: SignIn,
    /// Ends the wait for the browser.
    stop_waiting: Arc<AtomicBool>,
    /// What Settings says. A chat keeps the engine it began with.
    chosen: Engine,
    /// What Claude Code offers, once it has said so.
    claude_models: Vec<Model>,
    /// What the local AI server offers. None while it is not known, and empty when there is
    /// no server.
    local_models: Option<Vec<Model>>,
    /// The address that the local models are from.
    local_address: String,
    /// Where Settings has that address typed.
    pub address: Entity<InputState>,
    /// The engines that were asked for their models.
    looked_up: Vec<Engine>,
    /// The model that the session has. None is the default one.
    model: Option<String>,
    chat: Chat,
    allowed: Allowed,
    /// The list of what is always allowed shows.
    listing: bool,
    session: Option<Session>,
    /// Counts sessions, so a late event of an old one is not taken for the new one's.
    generation: usize,
    skills: Option<PathBuf>,
    skill_list: Vec<(String, String)>,
    input: Entity<TextareaState>,
    scroll: ScrollHandle,
    _typed: Subscription,
    _prefs: Subscription,
    _address: Subscription,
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
        let local_address = Prefs::get(cx).assistant.local_address.clone();
        let address = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Found by itself")
                .default_value(local_address.clone())
        });
        let address_typed = cx.subscribe(&address, |panel, input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                let typed = input.read(cx).value().trim().to_string();
                if typed != panel.local_address {
                    let typed = serde_json::json!(typed);
                    crate::settings_view::set("assistant.local_address", typed, cx);
                }
            }
        });
        let skills = session::skills();
        let chosen = Prefs::get(cx).assistant.engine;
        let chatgpt = chatgpt::Store::new(data_dir.join("chatgpt/account.json"));
        Assistant {
            codex_home: data_dir.join("codex"),
            claude_helpers: data_dir.join("claude.json"),
            account: chatgpt.status(),
            chatgpt,
            sign_in: SignIn::Idle,
            stop_waiting: Arc::default(),
            chosen,
            claude_models: Vec::new(),
            local_models: None,
            local_address,
            address,
            looked_up: Vec::new(),
            model: None,
            allowed: Allowed::load(data_dir.join("assistant.json"), &root),
            listing: false,
            root,
            core,
            editor,
            env: BTreeMap::new(),
            chat: Chat {
                engine: chosen,
                ..Chat::default()
            },
            session: None,
            generation: 0,
            skill_list: skills
                .as_deref()
                .map(session::skill_list)
                .unwrap_or_default(),
            skills,
            input,
            scroll: ScrollHandle::new(),
            _typed: typed,
            _prefs: cx.observe_global_in::<Prefs>(window, |panel, window, cx| {
                panel.prefs_changed(window, cx)
            }),
            _address: address_typed,
        }
    }

    fn prefs_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = Prefs::get(cx).assistant.local_address.clone();
        if address != self.local_address {
            self.local_address = address.clone();
            self.address
                .update(cx, |input, cx| input.set_value(address, window, cx));
            if self.chat.engine == Engine::Local && self.session.take().is_some() {
                self.generation += 1;
                self.chat.apply(Event::Done { error: None });
                self.chat
                    .note("The server changed. The next message starts a new conversation.");
            }
            self.look_again(cx);
        }
        let model = self.wanted_model(self.chat.engine, cx);
        if let Some(session) = &self.session
            && model != self.model
        {
            session.model(model.clone());
            self.model = model;
        }
        cx.notify();
        let chosen = Prefs::get(cx).assistant.engine;
        if chosen == self.chosen {
            return;
        }
        self.chosen = chosen;
        self.read_account();
        self.look_up_local(cx);
        if self.is_empty() {
            self.chat.engine = chosen;
        } else if chosen != self.chat.engine {
            let name = chosen.name();
            self.chat
                .note(format!("{name} takes over with your next new chat."));
        }
        cx.notify();
    }

    /// Looks for the local AI server once more.
    pub fn look_again(&mut self, cx: &mut Context<Self>) {
        self.local_models = None;
        self.looked_up.retain(|engine| *engine != Engine::Local);
        self.look_up_local(cx);
        cx.notify();
    }

    /// Settings shows what is found too, so this does not wait for the panel.
    fn look_up_local(&mut self, cx: &mut Context<Self>) {
        if self.chosen == Engine::Local {
            self.look_up_models(Engine::Local, cx);
        }
    }

    /// The local models. None while they are not known, and empty when there is no server.
    pub fn local_models(&self) -> Option<&[Model]> {
        self.local_models.as_deref()
    }

    /// What an engine offers, with the default first. Empty until it is known.
    fn models(&self, engine: Engine) -> Vec<Model> {
        let models = match engine {
            Engine::Claude => return self.claude_models.clone(),
            Engine::Codex => &self.account.models[..],
            Engine::Local => self.local_models().unwrap_or_default(),
        };
        let default = models.first().map(|first| Model {
            id: DEFAULT_MODEL.into(),
            name: format!("Default ({})", first.name),
            more: false,
        });
        default.into_iter().chain(models.iter().cloned()).collect()
    }

    /// The model to work with. None leaves it to the engine.
    fn wanted_model(&self, engine: Engine, cx: &App) -> Option<String> {
        let chosen = Prefs::get(cx).assistant.model(engine);
        let chosen = Some(chosen.to_string()).filter(|id| id != DEFAULT_MODEL);
        // The local assistant sees for itself whether the server has it.
        if engine != Engine::Codex {
            return chosen;
        }
        // Another account may not have the one that was chosen.
        let offered = &self.account.models;
        chosen
            .filter(|id| offered.iter().any(|m| m.id == *id))
            .or_else(|| offered.first().map(|m| m.id.clone()))
    }

    /// Asks an engine once for its models.
    fn look_up_models(&mut self, engine: Engine, cx: &mut Context<Self>) {
        let known = engine != Engine::Local && !self.models(engine).is_empty();
        if known || self.looked_up.contains(&engine) {
            return;
        }
        match engine {
            Engine::Codex if self.account.signed_in => {
                let store = self.chatgpt.clone();
                cx.spawn(async move |this, cx| {
                    let found = cx.background_spawn(async move { store.look_up_models() });
                    let _ = found.await;
                    let _ = this.update(cx, |panel, cx| {
                        panel.read_account();
                        cx.notify();
                    });
                })
                .detach();
            }
            Engine::Codex => return,
            Engine::Claude | Engine::Local => {
                let Some(launch) =
                    session::find(engine).and_then(|p| self.launch(engine, p, cx).ok())
                else {
                    return;
                };
                // It tells them as it starts, before any message, so nothing goes out.
                let (tx, mut events) = futures::channel::mpsc::unbounded();
                let started = cx.background_spawn(async move {
                    Session::start(&launch, move |event| {
                        let _ = tx.unbounded_send(event);
                    })
                });
                cx.spawn(async move |this, cx| {
                    let Ok(_session) = started.await else {
                        return;
                    };
                    while let Some(event) = events.next().await {
                        match event {
                            Event::Models(models) => {
                                let _ = this.update(cx, |panel, cx| {
                                    panel.offers(engine, models);
                                    cx.notify();
                                });
                                return;
                            }
                            Event::Closed { .. } => return,
                            _ => {}
                        }
                    }
                })
                .detach();
            }
        }
        self.looked_up.push(engine);
    }

    fn offers(&mut self, engine: Engine, models: Vec<Model>) {
        match engine {
            Engine::Claude => self.claude_models = models,
            Engine::Local => self.local_models = Some(models),
            Engine::Codex => {}
        }
    }

    /// The button that says which model works here, with the others behind it.
    fn model_menu(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let engine = self.chat.engine;
        let models = self.models(engine);
        let wanted = Prefs::get(cx).assistant.model(engine);
        let known = models.iter().find(|m| m.id == wanted);
        // What is no longer offered is still named for Claude Code, which will say so.
        let current = match (engine, known) {
            (_, Some(model)) => model.clone(),
            (Engine::Claude, None) if !models.is_empty() => Model {
                id: wanted.into(),
                name: wanted.into(),
                more: false,
            },
            _ => models.first()?.clone(),
        };
        let button = Button::new("assistant-model")
            .label(current.name.clone())
            .tooltip("The model of this chat and the next ones")
            .dropdown_caret(true)
            .xsmall()
            .ghost();
        let key = match engine {
            Engine::Claude => "assistant.claude_model",
            Engine::Codex => "assistant.codex_model",
            Engine::Local => "assistant.local_model",
        };
        Some(
            button.dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                let mut menu = menu.scrollable(true).max_h(px(320.));
                for (ix, model) in models.iter().enumerate() {
                    if model.more && ix > 0 && !models[ix - 1].more {
                        menu = menu.separator();
                    }
                    let id = model.id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(model.name.clone())
                            .checked(model.id == current.id)
                            .on_click(move |_, _, cx| {
                                crate::settings_view::set(key, serde_json::json!(id), cx)
                            }),
                    );
                }
                menu
            }),
        )
    }

    /// What is saved of the sign-in with ChatGPT, and where one under way is.
    pub fn chatgpt(&self) -> (&chatgpt::Status, &SignIn) {
        (&self.account, &self.sign_in)
    }

    /// Another window of the app may have signed in or out.
    pub fn read_account(&mut self) {
        self.account = self.chatgpt.status();
    }

    pub fn sign_in(&mut self, another: bool, cx: &mut Context<Self>) {
        self.stop_sign_in();
        self.read_account();
        if self.account.signed_in {
            return cx.notify();
        }
        let attempt = match chatgpt::Attempt::new(&self.chatgpt, another) {
            Ok(attempt) => attempt,
            Err(e) => {
                self.sign_in = SignIn::Said(format!("The sign-in could not start: {e}"));
                return cx.notify();
            }
        };
        match chatgpt::stand_in() {
            // A test plays the browser.
            Some(_) => eprintln!("sign-in page: {}", attempt.page),
            None => cx.open_url(&attempt.page),
        }
        self.sign_in = SignIn::Waiting;
        let stop = Arc::new(AtomicBool::new(false));
        self.stop_waiting = stop.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let waited = stop.clone();
            let done = cx.background_spawn(async move { attempt.finish(&waited) });
            let done = done.await;
            let _ = this.update(cx, |panel, cx| {
                panel.read_account();
                // A cancelled one has no say over the one that came after it.
                if !stop.load(Ordering::Relaxed) {
                    panel.sign_in = match done {
                        Ok(()) => SignIn::Idle,
                        Err(why) => SignIn::Said(why.to_string()),
                    };
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_sign_in(&mut self) {
        self.stop_waiting.store(true, Ordering::Relaxed);
    }

    pub fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        self.stop_sign_in();
        self.sign_in = SignIn::Idle;
        cx.notify();
    }

    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        if self.chat.engine == Engine::Codex && self.session.take().is_some() {
            self.generation += 1;
            if self.chat.busy {
                self.chat.apply(Event::SignedOut);
            }
        }
        self.sign_in = SignIn::Leaving;
        cx.notify();
        let store = self.chatgpt.clone();
        cx.spawn(async move |this, cx| {
            let done = cx.background_spawn(async move { store.sign_out() }).await;
            let _ = this.update(cx, |panel, cx| {
                panel.read_account();
                panel.sign_in = match done {
                    Ok(true) => SignIn::Idle,
                    Ok(false) => SignIn::Said(
                        "Signed out on this Mac, but OpenAI did not confirm it. To be sure, \
                         disconnect Beamarium in ChatGPT's settings."
                            .into(),
                    ),
                    Err(e) => SignIn::Said(format!("The sign-out failed: {e}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks OpenAI for a new token after it refused one, which tells whether the user has
    /// to sign in again.
    fn check_account(&mut self, cx: &mut Context<Self>) {
        let store = self.chatgpt.clone();
        cx.spawn(async move |this, cx| {
            let renewed = cx.background_spawn(async move { store.token(true).map(|_| ()) });
            let renewed = renewed.await;
            let _ = this.update(cx, |panel, cx| {
                panel.read_account();
                if renewed == Err(chatgpt::Failure::SignedOut) {
                    panel.session = None;
                    panel.generation += 1;
                    panel.chat.apply(Event::SignedOut);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn welcomed(&mut self, cx: &mut Context<Self>) {
        let _ = self.chatgpt.welcomed();
        self.read_account();
        cx.notify();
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
        let Some(program) = session::find(self.chat.engine) else {
            return cx.notify();
        };
        self.read_account();
        if self.chat.engine == Engine::Codex && !self.account.signed_in {
            self.session = None;
            self.generation += 1;
            self.chat.said(&text);
            self.chat.apply(Event::SignedOut);
            // Kept, without the line break of the Return key, to send after the sign-in.
            self.input
                .update(cx, |input, cx| input.set_value(text, window, cx));
            return cx.notify();
        }
        if self.session.is_none()
            && let Err(e) = self.start(program, cx)
        {
            let name = self.chat.engine.name();
            self.chat.note(format!("{name} did not start: {e}"));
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

    fn launch(&self, engine: Engine, program: PathBuf, cx: &App) -> std::io::Result<Launch> {
        Ok(Launch {
            engine,
            model: self.wanted_model(engine, cx),
            codex_home: self.codex_home.clone(),
            claude_helpers: self.claude_helpers.clone(),
            chatgpt: self.chatgpt.clone(),
            local_address: self.local_address.clone(),
            program,
            root: self.root.clone(),
            env: self.env.clone(),
            skills: self.skills.clone(),
            bridge: std::env::current_exe()?,
            tools: self.core.socket_dir().join("tools.sock"),
        })
    }

    fn start(&mut self, program: PathBuf, cx: &mut Context<Self>) -> std::io::Result<()> {
        let launch = self.launch(self.chat.engine, program, cx)?;
        self.model = launch.model.clone();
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
        if let Event::Models(models) = event {
            self.offers(self.chat.engine, models);
            return cx.notify();
        }
        let at_end = self.scroll.offset().y <= -self.scroll.max_offset().y + px(24.);
        if matches!(event, Event::Closed { .. } | Event::SignedOut) {
            self.session = None;
            // The program may still have to end, which is no news.
            self.generation += 1;
        }
        if event == Event::SignedOut {
            self.read_account();
        }
        if matches!(&event, Event::Done { error: Some(why) } if why == codex::REFUSED) {
            self.check_account(cx);
        }
        let asked = match &event {
            Event::Ask { id, .. } => Some(id.clone()),
            _ => None,
        };
        for path in self.chat.apply(event) {
            cx.emit(Changed(path));
        }
        if let Some(call) = asked.and_then(|id| self.chat.call(&id))
            && call.name == "Write"
            && let Some(file) = call.files().first()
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
        self.editor.upgrade().is_some_and(|editor| {
            let editor = editor.read(cx);
            let files = call.files();
            files
                .iter()
                .any(|file| editor.unsaved_under(file).is_some())
        })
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
        if let Some(session) = &self.session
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
        self.chat = Chat {
            engine: self.chosen,
            ..Chat::default()
        };
        // The user may have got another model since.
        self.looked_up.retain(|engine| *engine != Engine::Local);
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
        if self.chat.engine == Engine::Local {
            // A small model else tells what a file does from its name. Ollama also garbles the
            // tool list for some models, such as Qwen3, so that they overlook the tools.
            lines.push("Whole files are not shown here. Use Read to see one.".into());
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
            "engine": self.chat.engine,
            "account": format!("{:?} {:?}", self.account, self.sign_in),
            "models": self.models(self.chat.engine),
            "model": self.model,
            "busy": self.chat.busy,
            "asking": self.asking(),
            "live": self.chat.live,
            "thinking": self.chat.thinking,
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
        let engine = self.chat.engine;
        let missing = session::find(engine).is_none();
        let theme = cx.theme().clone();
        let muted = |text: &str| {
            div()
                .text_color(theme.muted_foreground)
                .child(text.to_string())
        };
        let skills = self.skill_list.iter().map(|(name, about)| {
            let start = match engine {
                Engine::Claude => format!("/beamarium:{name} "),
                Engine::Codex => format!("${name} "),
                Engine::Local => format!("/{name} "),
            };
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
        let boxed = |text: String| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(px(6.))
                .border_1()
                .border_color(theme.warning)
                .child(text)
        };
        let link = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .self_start()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .hover(|d| d.bg(theme.accent))
                .cursor_pointer()
                .child(label)
        };
        let needs = if missing {
            let text = format!(
                "The assistant runs {}, which is not on this Mac yet.",
                engine.name()
            );
            Some(
                boxed(text).child(
                    link("assistant-install", "How to install it")
                        .on_click(move |_, _, cx| cx.open_url(install_page(engine))),
                ),
            )
        } else if engine == Engine::Codex {
            let signing = match &self.sign_in {
                SignIn::Waiting => Some((
                    "Sign in on the page that opened in your browser.".to_string(),
                    link("assistant-sign-in-cancel", "Cancel")
                        .on_click(cx.listener(|panel, _, _, cx| panel.cancel_sign_in(cx))),
                )),
                SignIn::Leaving => None,
                _ if self.account.signed_in && self.account.welcomed => None,
                _ if self.account.signed_in => Some((
                    "You're using your ChatGPT plan. What the assistant does here counts toward \
                     your plan's usage. You can see and limit it in ChatGPT's settings."
                        .to_string(),
                    link("assistant-welcomed", "Got it")
                        .on_click(cx.listener(|panel, _, _, cx| panel.welcomed(cx))),
                )),
                said => Some((
                    match said {
                        SignIn::Said(why) => why.clone(),
                        _ => "Codex works here with your ChatGPT plan.".into(),
                    },
                    link("assistant-sign-in", "Continue with ChatGPT")
                        .on_click(cx.listener(|panel, _, _, cx| panel.sign_in(false, cx))),
                )),
            };
            signing.map(|(text, act)| boxed(text).child(act))
        } else if engine == Engine::Local && self.local_models.as_ref().is_some_and(Vec::is_empty) {
            let text = match self.local_address.is_empty() {
                true => {
                    "No AI server with a model was found on this Mac. Start Ollama, LM Studio's \
                     server or llama-server, or give an address in Settings."
                        .to_string()
                }
                false => format!(
                    "No AI server with a model answers at {}.",
                    self.local_address
                ),
            };
            Some(
                boxed(text)
                    .child(
                        link("assistant-look-again", "Look again")
                            .on_click(cx.listener(|panel, _, _, cx| panel.look_again(cx))),
                    )
                    .child(
                        link("assistant-install", "How to get a local model")
                            .on_click(move |_, _, cx| cx.open_url(install_page(engine))),
                    ),
            )
        } else {
            None
        };
        let account = |company: &str| {
            format!(
                "It runs your own {}. Your messages and what it reads go to {company} under \
                 your account.",
                engine.name()
            )
        };
        let place = match engine {
            Engine::Claude => account("Anthropic"),
            Engine::Codex => account("OpenAI"),
            Engine::Local => match local::elsewhere(&self.local_address) {
                None => "It runs on the AI server on this Mac, and Beamarium sends your messages \
                         nowhere else. How well it works depends on the model."
                    .into(),
                Some(host) => format!(
                    "It runs on the AI server at {host}. Your messages and what it reads go there."
                ),
            },
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(needs)
            .child(muted(
                "Ask about the code, an error, or the running node. The assistant reads \
                 freely, and asks before each edit, command, or evaluation, unless you choose Always \
                 allow.",
            ))
            .child(muted(&place))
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
        let detail = call.detail(&self.root);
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
            (0, true) if self.chat.thinking => "Thinking…",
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
        self.look_up_models(self.chat.engine, cx);
        let signed_in = self.chat.engine != Engine::Codex || self.account.signed_in;
        let model_menu = signed_in.then(|| self.model_menu(cx)).flatten();
        let on_plan = self.chat.engine == Engine::Codex && self.account.signed_in;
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
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(model_menu)
                    .when(on_plan, |d| {
                        d.child("Using ChatGPT plan").child(
                            div()
                                .id("assistant-usage")
                                .text_color(theme.link)
                                .cursor_pointer()
                                .child("Manage usage")
                                .on_click(|_, _, cx| cx.open_url(chatgpt::USAGE)),
                        )
                    }),
            )
    }
}

impl Drop for Assistant {
    fn drop(&mut self) {
        self.stop_sign_in();
    }
}
