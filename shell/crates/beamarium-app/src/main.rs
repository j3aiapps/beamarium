mod appearance;
mod assets;
mod assistant;
#[cfg(debug_assertions)]
mod automation;
mod console;
mod docs;
mod docs_window;
mod editor;
mod new_project;
mod palette;
mod pane_sizes;
mod panel_commands;
mod problems;
mod projects;
mod recent;
mod runtime;
mod servers_view;
mod settings_view;
mod shortcuts;
mod suggest;
mod terminal;
mod test_runs;
mod trace_sequence;
mod trace_view;
mod tree;
mod window_state;

use gpui::StatefulInteractiveElement as _;
use gpui::prelude::FluentBuilder as _;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use beamarium_app::core_client::{Backoff, CoreClient, CoreCommand, CoreStatus, CoreUpdate};
use beamarium_app::hotload::{self, HotLoad};
use beamarium_app::log_milestone;
use beamarium_app::servers::{Button as ItemButton, ServerHost, Servers};
use beamarium_app::workspace_lock::{self, Claim};
use beamarium_lsp::{Binary, Config, Host, LspClient, Published, Status as LspStatus};
use beamarium_protocol::{BuildState, Project, ProjectKind, SavedFile, ToCore, ToShell};
use beamarium_servers::{ServerKind, Settings};
use editor::EditorPane;
use editor::watch::Watch;
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use gpui::{
    App, AppContext as _, Bounds, Context, Div, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Render,
    SharedString, Styled as _, TitlebarOptions, Window, WindowBounds, WindowOptions, canvas, div,
    px, size,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::theme::Theme;
use gpui_component::{ActiveTheme as _, Root, Sizable as _};
use pane_sizes::Pane;
use runtime::RuntimePanel;
use runtime::diagram_tabs::DiagramTabs;
use shortcuts::{
    CheckForUpdates, CloseTab, CommandPalette, GoToFile, OpenSettings, Quit, RestartCore, Save,
    SelectTheme, ShortcutsList, ShortcutsView, ShowAbout, ShowShortcuts,
};
use tree::FileTree;

const USAGE: &str = "usage: beamarium [--core-dev <core-dir>] [--open <file>] [<folder>]";

struct Args {
    /// The project to open. With none the app shows its Welcome window.
    folder: Option<PathBuf>,
    /// A file to show once the project is open.
    open: Option<PathBuf>,
    core_dev: Option<PathBuf>,
    #[cfg(debug_assertions)]
    automation: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut folder = None;
    let mut open = None;
    let mut core_dev = None;
    #[cfg(debug_assertions)]
    let mut automation = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().map(PathBuf::from).ok_or(USAGE.to_string());
        match arg.to_str() {
            Some("--core-dev") => core_dev = Some(value()?),
            Some("--open") => open = Some(value()?),
            #[cfg(debug_assertions)]
            Some("--automation") => automation = Some(value()?),
            Some(flag) if flag.starts_with("--") => {
                return Err(format!("unknown flag {flag}\n{USAGE}"));
            }
            _ if folder.is_none() => folder = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.to_string()),
        }
    }
    let folder = match folder {
        Some(folder) => Some(
            folder
                .canonicalize()
                .map_err(|e| format!("cannot open {}: {e}", folder.display()))?,
        ),
        None => None,
    };
    Ok(Args {
        folder,
        open,
        core_dev,
        #[cfg(debug_assertions)]
        automation,
    })
}

pub struct Workspace {
    pub status: CoreStatus,
    /// `None` until the core has answered `open_workspace`.
    pub projects: Option<Vec<Project>>,
    pub core: Arc<CoreClient>,
    pub servers: Arc<Servers>,
    /// Beamarium's own updates, when it runs from an app bundle.
    pub app_updates: Option<Arc<beamarium_app::app_updates::AppUpdates>>,
    /// One language server per server kind and project root.
    pub clients: BTreeMap<(ServerKind, PathBuf), LspClient>,
    /// Each project's toolchain environment, from the core.
    envs: BTreeMap<PathBuf, BTreeMap<String, String>>,
    /// Wakes the UI after a server item or a client changes.
    changed: UnboundedSender<()>,
    /// Carries each client's diagnostics to the UI, named by their source.
    diagnostics: UnboundedSender<(String, Published)>,
    pub settings_open: bool,
    /// The keyboard shortcuts screen, while it is open.
    pub shortcuts: Option<Entity<ShortcutsView>>,
    /// The file and command palette, while it is open.
    pub palette: Option<Entity<palette::Palette>>,
    pub settings_page: settings_view::SettingsPage,
    /// Holds focus while Settings is open, so Escape reaches it.
    pub settings_focus: FocusHandle,
    /// Where focus was before Settings opened, to give it back on close.
    pub settings_previous: Option<FocusHandle>,
    /// Settings opened since the last frame and still needs focus.
    pub settings_focus_pending: bool,
    /// The shortcut list in Settings, made the first time Settings opens.
    pub settings_shortcuts: Option<Entity<ShortcutsList>>,
    /// The server whose log the editor area shows.
    pub log_open: Option<ServerKind>,
    /// Frame intervals and main-thread stalls while the automation socket's frame timer runs.
    pub frames: Option<FrameStats>,
    /// Which `frames start` the running stall timer belongs to.
    frames_generation: u64,
    /// Frames painted since launch, so automation can wait for one before a screenshot.
    pub paints: u64,
    /// Painted bounds of each region by name, for automation queries.
    pub regions: Rc<RefCell<BTreeMap<&'static str, Bounds<Pixels>>>>,
    first_frame_logged: bool,
    pub root: PathBuf,
    pub editor: Entity<EditorPane>,
    pub tree: Entity<FileTree>,
    pub runtime: Entity<RuntimePanel>,
    pub docs: Entity<docs::DocsPanel>,
    /// How big the panes around the editor are.
    pub sizes: pane_sizes::Sizes,
    /// The main window's bounds when they last changed. It outlives the window, so the
    /// quit that follows a close can still save it.
    pub bounds: WindowBounds,
    /// How much taller the main window's frame is than its content: the title bar. A frame
    /// is what gpui reports, and the content's size is what it takes to open a window.
    chrome: Pixels,
    /// How wide the docs window was when it was last open.
    pub docs_width: f32,
    /// The pane whose edge is being dragged.
    resizing: Option<pane_sizes::Drag>,
    pub console: Entity<console::Console>,
    terminals: Entity<terminal::Terminals>,
    /// The question about commands in terminals is on screen.
    asking_terminals: bool,
    pub tests: Entity<test_runs::TestsPanel>,
    pub traces: Entity<trace_view::TracePanel>,
    /// The user asked for the build that runs, so its errors bring up the Problems tab.
    asked_build: bool,
    /// Which panel the bottom pane shows.
    pub bottom: BottomTab,
    /// Which panel the right-hand pane shows.
    pub right: RightPane,
    /// The docs window, while the Docs panel is in a window of its own.
    pub docs_window: Option<(gpui::AnyWindowHandle, Entity<docs_window::DocsWindow>)>,
    pub diagrams: Entity<DiagramTabs>,
    /// Watches the workspace folder until the window closes. `None` if watching failed.
    watch: Option<Rc<Watch>>,
    pub hotload: HotLoad,
    pub assistant: Entity<assistant::Assistant>,
    _assistant_changed: gpui::Subscription,
    _assistant_asks: gpui::Subscription,
    _saved: gpui::Subscription,
    _sequence_shown: gpui::Subscription,
    /// Keeps the file tree on the editor's active file.
    _active_file: gpui::Subscription,
}

/// How tall the status bar is.
const STATUS: f32 = 26.;

/// How wide the strip on a pane's edge is that a drag takes hold of.
const GRIP: f32 = 5.;
/// The least the bottom pane grows to when it shows a terminal.
const TERMINAL_HEIGHT: f32 = 260.;

/// The height the bottom pane grows to when the traced calls show as a sequence diagram,
/// enough for two calls between two processes.
const SEQUENCE_HEIGHT: f32 = 340.;
/// The least width a chat with code in it reads well in.
const ASSISTANT_WIDTH: f32 = 380.;

/// The longest quit waits for the language servers to stop.
const QUIT_WAIT: Duration = Duration::from_secs(3);

/// How often the stall timer asks the main thread to run.
const STALL_TICK: Duration = Duration::from_millis(8);

/// The longest gap between two painted frames while the window redraws every frame, and the
/// longest a main-thread timer ran late. A covered window stops drawing, so only the timer
/// shows a stall then; the frame rate says whether the window drew.
#[derive(Debug, Clone, Copy)]
pub struct FrameStats {
    started: Instant,
    last: Option<Instant>,
    pub count: u64,
    pub max: Duration,
    pub ticks: u64,
    pub max_late: Duration,
}

impl FrameStats {
    fn new(now: Instant) -> FrameStats {
        FrameStats {
            started: now,
            last: None,
            count: 0,
            max: Duration::ZERO,
            ticks: 0,
            max_late: Duration::ZERO,
        }
    }

    fn tick(&mut self, now: Instant) {
        if let Some(last) = self.last {
            self.count += 1;
            self.max = self.max.max(now - last);
        }
        self.last = Some(now);
    }

    fn late(&mut self, by: Duration) {
        self.ticks += 1;
        self.max_late = self.max_late.max(by);
    }

    pub fn fps(&self, now: Instant) -> f64 {
        self.count as f64 / (now - self.started).as_secs_f64().max(1e-3)
    }
}

impl Workspace {
    /// Starts the frame timer and a main-thread timer every 8 ms that records how late it
    /// runs, which is the main thread's stall whether or not the window draws.
    pub fn start_frames(&mut self, cx: &mut Context<Self>) {
        self.frames = Some(FrameStats::new(Instant::now()));
        self.frames_generation += 1;
        let generation = self.frames_generation;
        cx.spawn(async move |this, cx| {
            loop {
                let asked = Instant::now();
                cx.background_executor().timer(STALL_TICK).await;
                let late = asked.elapsed().saturating_sub(STALL_TICK);
                let running = this.update(cx, |ws, _| match &mut ws.frames {
                    Some(frames) if ws.frames_generation == generation => {
                        frames.late(late);
                        true
                    }
                    _ => false,
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }
}

impl Workspace {
    pub fn notice(&self) -> Option<&'static str> {
        match &self.projects {
            Some(projects) if projects.is_empty() => Some("No Mix or rebar3 project found"),
            _ => None,
        }
    }

    /// Expands the macro call under the cursor on the project's node, and shows what it
    /// becomes in the Docs panel.
    pub fn expand_macro(&mut self, cx: &mut Context<Self>) {
        if self.docs_window.is_none() {
            self.show_right(RightPane::Docs, cx);
        }
        let place = self.editor.read(cx).cursor_place(cx);
        let target = {
            let model = &self.runtime.read(cx).model;
            model
                .project
                .clone()
                .zip(model.up_node().map(str::to_string))
        };
        let language = place
            .as_ref()
            .map(|place| editor::languages::for_path(&place.path));
        if let (Some(place), Some("erlang")) = (place.as_ref(), language) {
            let place = editor::Place {
                path: place.path.clone(),
                version: place.version,
                offset: place.offset,
                text: place.text.clone(),
            };
            return self
                .docs
                .update(cx, |docs, cx| docs.expand_erlang(place, cx));
        }
        let asked = match (place, target) {
            (None, _) => Err("Open a file to expand a macro in."),
            (Some(_), _) if language != Some("elixir") => {
                Err("Macros expand in Elixir and Erlang files.")
            }
            (_, None) => {
                Err("No node is up. A macro expands on the project's node, which has its code.")
            }
            (Some(place), Some((project, node))) => {
                let at = gpui_component::RopeExt::offset_to_position(&place.text, place.offset);
                Ok(self.core.request(|id| beamarium_protocol::ToCore::Expand {
                    id,
                    project,
                    node,
                    text: place.text.to_string(),
                    line: at.line + 1,
                    column: at.character + 1,
                }))
            }
        };
        self.docs.update(cx, |docs, cx| docs.expanding(asked, cx));
    }

    /// Goes to the project in `folder`, or to none, and shows `open` there. It asks first
    /// when a file of this project has changes that are not saved.
    pub fn leave(
        &mut self,
        folder: Option<PathBuf>,
        open: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = folder.map(|folder| folder.canonicalize().unwrap_or(folder));
        if folder.as_deref() == Some(self.root.as_path()) {
            return;
        }
        let Some(unsaved) = self.editor.read(cx).unsaved_under(&self.root) else {
            return self.ending_terminals(window, cx, move |cx| {
                projects::relaunch(folder.as_deref(), open.as_deref(), cx)
            });
        };
        let name = unsaved.file_name().unwrap_or_default().to_string_lossy();
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("{name} has changes that are not saved."),
            Some("Closing the project loses them. Cancel to go back and save."),
            &["Close Without Saving", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |ws, cx| {
            if let Ok(0) = answer.await {
                let _ = ws.update_in(cx, |ws, window, cx| {
                    ws.ending_terminals(window, cx, move |cx| {
                        projects::relaunch(folder.as_deref(), open.as_deref(), cx)
                    })
                });
            }
        })
        .detach();
    }

    fn apply(&mut self, update: CoreUpdate, cx: &mut Context<Self>) {
        match update {
            CoreUpdate::Status(status) => {
                if matches!(status, CoreStatus::Connected { .. }) {
                    log_milestone("core_connected");
                }
                let connected = matches!(status, CoreStatus::Connected { .. });
                self.runtime
                    .update(cx, |panel, cx| panel.core_status(connected, cx));
                self.diagrams
                    .update(cx, |d, cx| d.core_status(connected, cx));
                if !connected {
                    self.console
                        .update(cx, |c, cx| c.lost("The core stopped", cx));
                }
                self.status = status;
            }
            CoreUpdate::Workspace(projects) => {
                for project in &projects {
                    if matches!(project.kind, ProjectKind::Mix | ProjectKind::Umbrella) {
                        self.servers.need(ServerKind::Expert, None);
                    }
                    self.core.toolchain_env(project.path.clone());
                }
                self.tree
                    .update(cx, |tree, cx| tree.set_projects(projects.clone(), cx));
                if let Some(project) = projects.first() {
                    let lang = match project.kind {
                        ProjectKind::Rebar3 => beamarium_protocol::Lang::Erlang,
                        ProjectKind::Mix | ProjectKind::Umbrella => {
                            beamarium_protocol::Lang::Elixir
                        }
                    };
                    self.console.update(cx, |c, cx| c.project_lang(lang, cx));
                }
                // The panel shows the first project's node until the window can pick one.
                let first = projects.first().map(|p| p.path.clone());
                self.runtime
                    .update(cx, |panel, cx| panel.set_project(first.clone(), cx));
                self.diagrams.update(cx, |d, cx| d.set_project(first, cx));
                if projects.is_empty() {
                    self.terminals
                        .update(cx, |t, cx| t.set_env(BTreeMap::new(), cx));
                }
                self.projects = Some(projects);
            }
            CoreUpdate::Toolchain(toolchain) => {
                let rebar3 = self
                    .projects
                    .iter()
                    .flatten()
                    .any(|p| p.kind == ProjectKind::Rebar3 && p.path == toolchain.project);
                if rebar3 {
                    self.servers.need(ServerKind::Elp, toolchain.otp_major);
                }
                self.assistant.update(cx, |assistant, _| {
                    if assistant.env.is_empty() {
                        assistant.env = toolchain.env.clone();
                    }
                });
                self.terminals
                    .update(cx, |t, cx| t.set_env(toolchain.env.clone(), cx));
                self.envs.insert(toolchain.project, toolchain.env);
            }
            CoreUpdate::Runtime(ToShell::Build {
                project,
                saved,
                build,
            }) => {
                if let BuildState::Ok { diagnostics, .. } | BuildState::Failed { diagnostics, .. } =
                    &build
                {
                    self.editor.update(cx, |pane, cx| {
                        pane.build_diagnostics(&project, saved.as_ref(), diagnostics, cx)
                    });
                }
                match build {
                    BuildState::Running => {}
                    BuildState::Failed { .. } if self.asked_build => {
                        self.asked_build = false;
                        self.show_bottom(BottomTab::Problems, cx);
                    }
                    _ => self.asked_build = false,
                }
                self.hotload.build(project, &build);
                return;
            }
            CoreUpdate::Runtime(ToShell::Reload {
                project,
                node,
                saved,
                ms,
                modules,
                error,
            }) => {
                let now = Instant::now();
                let (saved, error) = (saved.as_ref(), error.as_deref());
                self.hotload
                    .reload(project, node, saved, ms, &modules, error, now);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(hotload::TOAST_FOR).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
                return;
            }
            CoreUpdate::Runtime(
                msg @ (ToShell::Snapshot { .. } | ToShell::Diff { .. } | ToShell::Ended { .. }),
            ) => {
                self.diagrams.update(cx, |d, cx| d.message(&msg, cx));
                return;
            }
            CoreUpdate::Runtime(ToShell::Evaluated {
                id,
                output,
                value,
                error,
                ..
            }) => {
                self.console.update(cx, |c, cx| {
                    c.answer(id, &output, value.as_deref(), error.as_deref(), cx)
                });
                return;
            }
            CoreUpdate::Runtime(ToShell::Completed {
                id, size, items, ..
            }) => {
                self.console.update(cx, |c, _| c.suggested(id, size, items));
                return;
            }
            CoreUpdate::Runtime(ToShell::Expanded {
                id,
                name,
                once,
                full,
                error,
                ..
            }) => {
                self.docs.update(cx, |docs, cx| {
                    docs.expanded(id, &name, &once, &full, error.as_deref(), cx)
                });
                return;
            }
            CoreUpdate::Runtime(ToShell::Traced {
                project,
                node,
                points,
                error,
                ..
            }) => {
                match error {
                    Some(error) => self.say(&error, cx),
                    None => {
                        let first = self.traces.read(cx).points().is_empty() && !points.is_empty();
                        self.traces
                            .update(cx, |t, cx| t.set_points((project, node), points, cx));
                        if first {
                            self.show_bottom(BottomTab::Trace, cx);
                        }
                    }
                }
                cx.notify();
                return;
            }
            CoreUpdate::Runtime(ToShell::TraceEvents {
                project,
                node,
                points,
                events,
                dropped,
                notice,
            }) => {
                self.traces.update(cx, |t, cx| {
                    t.took((project, node), points, events, dropped, notice, cx)
                });
                cx.notify();
                return;
            }
            CoreUpdate::Runtime(ToShell::TestOutput { id, text }) => {
                self.tests
                    .update(cx, |tests, cx| tests.output(id, &text, cx));
                return;
            }
            CoreUpdate::Runtime(ToShell::Tested {
                id,
                status,
                ms,
                error,
                results,
                ..
            }) => {
                self.tests.update(cx, |tests, cx| {
                    tests.ended(id, status, ms, error, results, cx)
                });
                cx.notify();
                return;
            }
            CoreUpdate::Runtime(msg) => {
                let node = matches!(msg, ToShell::Node { .. });
                self.runtime.update(cx, |panel, cx| panel.message(msg, cx));
                if node {
                    let up = self.runtime.read(cx).model.up_node().map(str::to_string);
                    self.diagrams.update(cx, |d, cx| d.node(up, cx));
                }
                return;
            }
        }
        self.sync_clients(cx);
    }

    /// Starts a client for each project server whose binary is in place and whose toolchain
    /// is known, and restarts a stopped client once a rollback or a new path put a different
    /// binary in place. Reads only the items in memory. Safe to call after any change.
    pub fn sync_clients(&mut self, cx: &mut Context<Self>) {
        let items = self.servers.items();
        for project in self.projects.iter().flatten() {
            let Some(env) = self.envs.get(&project.path) else {
                continue;
            };
            for server in beamarium_lsp::servers::for_project(project.kind) {
                let kind = server.kind;
                let Some(item) = items.iter().find(|i| i.kind == kind && i.usable()) else {
                    continue;
                };
                let key = (kind, project.path.clone());
                match self.clients.get(&key) {
                    None => {
                        let config = Config::new(server, project.path.clone(), env.clone());
                        let changed = self.changed.clone();
                        let host = ClientHost {
                            server: ServerHost {
                                kind,
                                servers: self.servers.clone(),
                                changed: Box::new(move || {
                                    let _ = changed.unbounded_send(());
                                }),
                            },
                            source: format!("{}:{}", kind.key(), project.path.display()),
                            diagnostics: self.diagnostics.clone(),
                        };
                        let client = LspClient::start(config, host);
                        let route = editor::Route {
                            kind,
                            root: project.path.clone(),
                            languages: server.languages,
                            handle: client.handle(),
                        };
                        self.editor.update(cx, |pane, _| pane.attach(route));
                        self.clients.insert(key, client);
                    }
                    Some(client)
                        if matches!(client.status(), LspStatus::Failed { .. })
                            && client.binary().is_some_and(|b| item.replaces(&b)) =>
                    {
                        client.restart();
                    }
                    Some(_) => {}
                }
            }
        }
    }

    /// The first client of `kind`, which the status item reports.
    pub fn client(&self, kind: ServerKind) -> Option<&LspClient> {
        self.clients
            .iter()
            .find_map(|((k, _), client)| (*k == kind).then_some(client))
    }

    /// Each status item's text and buttons, with its running server folded in.
    pub fn shown_items(&self) -> Vec<(ServerKind, String, &'static [ItemButton])> {
        self.servers
            .items()
            .iter()
            .map(|item| {
                let lsp = self.client(item.kind).map(|c| c.status());
                let (text, buttons) = item.shown(lsp.as_ref());
                (item.kind, text, buttons)
            })
            .collect()
    }

    /// The status bar's item for Beamarium's own update, when there is one to show.
    fn app_update_item(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        use beamarium_app::app_updates::{Button as UpdateButton, RELEASE_PAGE};
        let (text, button) = self.app_updates.as_ref()?.status().shown()?;
        let button = button.map(|b| {
            Button::new("app-update")
                .label(b.label())
                .xsmall()
                .outline()
                .on_click(cx.listener(move |ws, _, window, cx| match b {
                    UpdateButton::RestartToUpdate => {
                        let updates = ws.app_updates.clone();
                        ws.ending_terminals(window, cx, move |cx| {
                            if updates.is_some_and(|u| u.apply()) {
                                cx.quit();
                            }
                        });
                        cx.notify();
                    }
                    UpdateButton::ShowRelease => {
                        let _ = std::process::Command::new("open").arg(RELEASE_PAGE).spawn();
                    }
                }))
        });
        Some(
            self.region("app_update")
                .flex()
                .items_center()
                .gap_1()
                .pl_2()
                .border_l_1()
                .border_color(cx.theme().border)
                .child(text)
                .children(button),
        )
    }

    /// The status bar's build item, counted from the rows of the Problems tab.
    pub fn build_status(&self, problems: &[editor::Problem]) -> Option<String> {
        let (project, build) = self.hotload.last_build.as_ref()?;
        let (errors, warnings) = problems::count(problems, project);
        Some(build.text(errors, warnings))
    }

    /// Saves the active file, the one the editor shows or shows again when a diagram covers it.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hotload.perf.pressed(Instant::now());
        self.editor.update(cx, |pane, cx| pane.save(window, cx))
    }

    /// The project that `path` is in, the innermost when projects nest.
    fn project_of(&self, path: &Path) -> Option<PathBuf> {
        self.projects
            .iter()
            .flatten()
            .filter(|p| path.starts_with(&p.path))
            .max_by_key(|p| p.path.components().count())
            .map(|p| p.path.clone())
    }

    /// The project a command acts on: the one of the file in the editor, or else the first.
    fn command_project(&self, cx: &App) -> Option<PathBuf> {
        let active = self.editor.read(cx).active_path().map(Path::to_path_buf);
        active
            .and_then(|path| self.project_of(&path))
            .or_else(|| Some(self.projects.iter().flatten().next()?.path.clone()))
    }

    fn say(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |pane, cx| pane.show_notice(text.to_string(), cx));
    }

    /// Evaluates code of the file in the editor on the node, with the answer in the
    /// Console: the selection, or the cursor's line when nothing is selected, or all of
    /// the file. An Erlang file is a module, so all of it compiles instead. With the
    /// keyboard in the Console, this evaluates what is typed there.
    pub fn evaluate(&mut self, file: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !file && self.console.read(cx).focused(window, cx) {
            return self.console.update(cx, |c, cx| c.submit(window, cx));
        }
        let pane = self.editor.read(cx);
        let Some((path, state)) = pane.active_path().zip(pane.active_state()) else {
            return self.say("Open a file to evaluate code from.", cx);
        };
        let lang = match editor::languages::for_path(path) {
            "elixir" => beamarium_protocol::Lang::Elixir,
            "erlang" if file => return self.compile_file(window, cx),
            "erlang" => beamarium_protocol::Lang::Erlang,
            _ => return self.say("Code evaluates from Elixir and Erlang files.", cx),
        };
        let state = state.read(cx);
        let text = state.text();
        let selected = state.selected_range();
        let code = if file {
            text.to_string()
        } else if !selected.is_empty() {
            text.slice(selected).to_string()
        } else {
            let at = gpui_component::RopeExt::offset_to_position(text, state.cursor());
            text.to_string()
                .lines()
                .nth(at.line as usize)
                .unwrap_or_default()
                .to_string()
        };
        // A line of an Erlang function body ends in the comma or semicolon that joins it to
        // the next, which is no part of the expression.
        let code = match lang {
            beamarium_protocol::Lang::Erlang => code.trim().trim_end_matches([',', ';']),
            _ => code.trim(),
        };
        if code.is_empty() {
            return self.say("There is no code here to evaluate.", cx);
        }
        self.show_bottom(BottomTab::Console, cx);
        let sent = self
            .console
            .update(cx, |c, cx| c.evaluate(code, lang, window, cx));
        if !sent {
            self.say(
                "An evaluation is running. Interrupt it in the Console first.",
                cx,
            );
        }
    }

    /// Saves the file in the editor, which builds its project and loads the change into
    /// the node. Errors bring up the Problems tab.
    pub fn compile_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.read(cx).active_path().is_none() {
            return self.say("Open a file to compile.", cx);
        }
        self.asked_build = true;
        self.save(window, cx);
    }

    /// Builds the project now. Errors bring up the Problems tab.
    pub fn build_project(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.command_project(cx) else {
            return self.say("This folder has no Mix or rebar3 project to build.", cx);
        };
        self.asked_build = true;
        self.core.send(ToCore::BuildProject { project });
    }

    /// Traces the function that `line` of `path`, counted from 1, is in, on the project's
    /// node, or ends its trace. The node finds the function in the code it runs, so the
    /// file must be saved.
    pub fn toggle_trace(&mut self, path: PathBuf, line: u32, cx: &mut Context<Self>) {
        let Some(project) = self.project_of(&path) else {
            return self.say("Only code in the project can be traced.", cx);
        };
        let Some(node) = self.runtime.read(cx).model.up_node().map(str::to_string) else {
            return self.say(
                "Start the node in the Runtime panel to trace calls on it.",
                cx,
            );
        };
        if self.editor.read(cx).unsaved_under(&path).is_some() {
            return self.say(
                "Save the file first, so the node runs the code you see.",
                cx,
            );
        }
        self.core.request(|id| ToCore::TraceToggle {
            id,
            project,
            node,
            file: path,
            line,
        });
    }

    /// Traces the function the cursor is in, or ends its trace.
    pub fn toggle_trace_at_cursor(&mut self, cx: &mut Context<Self>) {
        let Some(place) = self.editor.read(cx).cursor_place(cx) else {
            return self.say("Open a file to trace a function in it.", cx);
        };
        let at = gpui_component::RopeExt::offset_to_position(&place.text, place.offset);
        self.toggle_trace(place.path, at.line + 1, cx);
    }

    /// Runs unit tests and shows the Tests tab.
    pub fn run_tests(&mut self, run: TestRun, cx: &mut Context<Self>) {
        let Some(project) = self.command_project(cx) else {
            return self.say("This folder has no Mix or rebar3 project to test.", cx);
        };
        let place = self.editor.read(cx).cursor_place(cx);
        let scope = match (run, place) {
            (TestRun::All | TestRun::Failed, _) => test_runs::Scope {
                project,
                file: None,
                line: None,
                failed: run == TestRun::Failed,
            },
            (_, None) => return self.say("Open a file to run its tests.", cx),
            (run, Some(place)) => {
                let at = gpui_component::RopeExt::offset_to_position(&place.text, place.offset);
                test_runs::Scope {
                    project,
                    file: Some(place.path),
                    line: (run == TestRun::Cursor).then_some(at.line + 1),
                    failed: false,
                }
            }
        };
        self.show_bottom(BottomTab::Tests, cx);
        self.tests.update(cx, |tests, cx| tests.start(scope, cx));
    }

    /// Tells the core about a save, so it builds the file's project. A file outside every
    /// project builds nothing.
    fn saved(&mut self, saved: &editor::Saved) {
        self.hotload.perf.wrote(SavedFile {
            path: saved.path.clone(),
            version: saved.version,
        });
        let project = self
            .projects
            .iter()
            .flatten()
            .filter(|p| saved.path.starts_with(&p.path))
            .max_by_key(|p| p.path.components().count());
        if let Some(project) = project {
            let (project, path, version) =
                (project.path.clone(), saved.path.clone(), saved.version);
            self.core.request(|_| ToCore::Saved {
                project,
                path,
                version,
            });
        }
    }

    /// Answers the old-code prompt. Only a kill sends anything.
    pub fn answer_prompt(&mut self, kill: bool, cx: &mut Context<Self>) {
        if !kill {
            self.hotload.keep();
        } else if let Some(prompt) = self.hotload.kill() {
            self.core.request(|_| ToCore::KillOldCode {
                project: prompt.project,
                node: prompt.node,
                module: prompt.module,
                pids: prompt.procs.into_iter().map(|p| p.pid).collect(),
            });
        }
        cx.notify();
    }

    /// Rechecks each open buffer whose file changed and walks the folder again.
    fn files_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = self.watch.as_deref().map(Watch::take) else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        self.editor.update(cx, |pane, cx| {
            // A changed folder (FSEvents asks for a rescan that way) covers every open file
            // under it.
            let open: Vec<PathBuf> = pane
                .store
                .paths()
                .filter(|open| paths.iter().any(|changed| open.starts_with(changed)))
                .cloned()
                .collect();
            for path in open {
                pane.check_disk(path, window, cx);
            }
        });
        self.tree.update(cx, |tree, cx| tree.rewalk(cx));
    }

    pub fn restart_clients(&self, kind: ServerKind) {
        for ((k, _), client) in &self.clients {
            if *k == kind {
                client.restart();
            }
        }
    }

    /// A region that records its painted bounds under `name`.
    pub fn region(&self, name: &'static str) -> Div {
        let regions = self.regions.clone();
        div().relative().overflow_hidden().child(
            canvas(
                move |bounds, _, _| {
                    regions.borrow_mut().insert(name, bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightPane {
    Runtime,
    Docs,
    Assistant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    Console,
    Terminal,
    Problems,
    Tests,
    Trace,
}

/// Which tests a command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestRun {
    /// All of the project's.
    All,
    /// Those of the file in the editor.
    File,
    /// The one the cursor is in.
    Cursor,
    /// Those that failed when they last ran.
    Failed,
}

impl Workspace {
    pub fn show_bottom(&mut self, tab: BottomTab, cx: &mut Context<Self>) {
        self.bottom = tab;
        cx.notify();
    }

    /// Shows the Terminal panel with the keyboard in it, and opens a terminal in it when
    /// there is none or `another` is wanted.
    pub fn show_terminal(&mut self, another: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.sizes.grow(Pane::Bottom, TERMINAL_HEIGHT);
        self.show_bottom(BottomTab::Terminal, cx);
        self.terminals.update(cx, |t, cx| match another {
            true => t.open(window, cx),
            false => t.focus(window, cx),
        });
    }

    /// Does `go`, which ends the terminals. While commands run in them, it asks first.
    fn ending_terminals(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        go: impl FnOnce(&mut App) + 'static,
    ) {
        let running = self.terminals.read(cx).running(cx);
        if running.is_empty() {
            return go(cx);
        }
        if std::mem::replace(&mut self.asking_terminals, true) {
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &terminal::still_running(&running),
            Some("Going on closes the terminals and stops what runs in them."),
            &["Stop and Continue", "Cancel"],
            cx,
        );
        cx.spawn(async move |ws, cx| {
            let answer = answer.await;
            let _ = ws.update(cx, |ws, _| ws.asking_terminals = false);
            if let Ok(0) = answer {
                cx.update(go);
            }
        })
        .detach();
    }

    /// Shows `pane` on the right. Choosing Docs brings the panel back from its window.
    pub fn show_right(&mut self, pane: RightPane, cx: &mut Context<Self>) {
        if pane == RightPane::Docs
            && let Some((window, view)) = self.docs_window.take()
        {
            self.keep_docs_width(&view, cx);
            let _ = window.update(cx, |_, window, _| {
                docs_window::DocsWindow::let_go(window);
                window.remove_window()
            });
        }
        if pane == RightPane::Assistant {
            self.sizes.grow(Pane::Right, ASSISTANT_WIDTH);
        }
        self.right = pane;
        self.sync_docs(cx);
    }

    /// The assistant changed a file, which counts as a save of it.
    fn assistant_changed(&mut self, path: PathBuf) {
        if let Some(project) = self.project_of(&path) {
            self.core.request(|_| ToCore::Saved {
                project,
                path,
                version: 0,
            });
        }
    }

    /// Tells the Docs panel whether it is on screen and where.
    fn sync_docs(&mut self, cx: &mut Context<Self>) {
        let in_window = self.docs_window.is_some();
        let visible = in_window || self.right == RightPane::Docs;
        self.docs.update(cx, |docs, cx| {
            (docs.visible, docs.in_window) = (visible, in_window);
            cx.notify();
        });
        cx.notify();
    }

    /// Moves the Docs panel to a window of its own, or back into the right-hand pane.
    pub fn toggle_docs_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.docs_window.is_some() {
            return self.show_right(RightPane::Docs, cx);
        }
        let opened = docs_window::DocsWindow::open(
            self.docs.clone(),
            cx.entity(),
            self.docs_width,
            window,
            cx,
        );
        if opened.is_some() {
            self.docs_window = opened;
            self.right = RightPane::Runtime;
        }
        self.sync_docs(cx);
    }

    /// The user closed the docs window: the panel is off screen until it is asked for.
    pub fn docs_window_closed(&mut self, cx: &mut Context<Self>) {
        if let Some((_, view)) = self.docs_window.take() {
            self.keep_docs_width(&view, cx);
        }
        self.sync_docs(cx);
    }

    fn keep_docs_width(&mut self, view: &Entity<docs_window::DocsWindow>, cx: &App) {
        if let Some(frame) = view.read(cx).last {
            self.docs_width = frame.width as f32;
        }
    }

    /// What the next launch needs to open as this one closed.
    pub fn window_state(&self, cx: &App) -> window_state::WindowState {
        let (mode, frame) = match self.bounds {
            WindowBounds::Windowed(b) => (window_state::Mode::Windowed, b),
            WindowBounds::Maximized(b) => (window_state::Mode::Maximized, b),
            WindowBounds::Fullscreen(b) => (window_state::Mode::Fullscreen, b),
        };
        let docs_width = match &self.docs_window {
            Some((_, view)) => view.read(cx).last.map(|f| f.width as f32),
            None => None,
        };
        window_state::WindowState {
            main: Some(window_state::Rect {
                x: frame.origin.x.into(),
                y: frame.origin.y.into(),
                width: frame.size.width.into(),
                height: (frame.size.height - self.chrome).into(),
            }),
            mode,
            panes: self.sizes,
            console_tab: self.bottom == BottomTab::Console,
            docs_tab: self.right == RightPane::Docs,
            docs_window: self.docs_window.is_some(),
            docs_width: Some(docs_width.unwrap_or(self.docs_width)),
        }
    }

    /// The main window moved or changed size, so a stuck docs window goes with it.
    fn main_bounds_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bounds = window.window_bounds();
        if !window.is_fullscreen() {
            self.chrome = chrome_of(window);
        }
        let (Some((handle, view)), Some(frame)) = (
            self.docs_window.clone(),
            docs_window::DocsWindow::frame(window),
        ) else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            view.update(cx, |view, cx| view.main_changed(frame, window, cx))
        });
    }
}

/// How much taller `window`'s frame is than its content.
fn chrome_of(window: &Window) -> Pixels {
    window.bounds().size.height - window.viewport_size().height
}

/// A client's host: the server item's, plus a way for diagnostics to reach the UI.
struct ClientHost {
    server: ServerHost,
    source: String,
    diagnostics: UnboundedSender<(String, Published)>,
}

impl Host for ClientHost {
    fn binary(&self) -> Result<Binary, String> {
        self.server.binary()
    }

    fn status(&self, status: &LspStatus) {
        self.server.status(status);
    }

    fn diagnostics(&self, published: Published) {
        let _ = self
            .diagnostics
            .unbounded_send((self.source.clone(), published));
    }

    fn report_failed(&self, binary: &Binary) {
        self.server.report_failed(binary);
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.regions.borrow_mut().clear();
        if self.settings_open && self.settings_shortcuts.is_none() {
            self.settings_shortcuts = Some(cx.new(|cx| ShortcutsList::new(window, cx)));
        }
        let settings = self
            .settings_open
            .then(|| settings_view::dialog(self, window, cx));
        let prompt = self
            .prompt()
            .map(|(kind, text)| servers_view::prompt_banner(kind, text, cx));
        let old_code = self
            .hotload
            .prompt
            .as_ref()
            .map(|p| old_code_banner(p.text(), cx));
        let toast = self.hotload.toast(Instant::now()).map(|text| {
            let theme = cx.theme();
            self.region("toast")
                .absolute()
                .bottom_3()
                .right_3()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .text_sm()
                .shadow_md()
                .child(text.to_string())
        });
        let editor_content = if let Some(kind) = self.log_open {
            let lines = self
                .client(kind)
                .map(|c| match c.status() {
                    LspStatus::Failed { reason, .. } => {
                        let mut lines = vec![reason];
                        lines.extend(c.log());
                        lines
                    }
                    _ => c.log(),
                })
                .unwrap_or_default();
            Some(servers_view::log_panel(kind, lines, cx))
        } else {
            None
        };
        let problems = self.editor.update(cx, |pane, _| pane.problems());
        let last_build = self.build_status(&problems);
        let problems_heading = problems::heading(problems.len(), cx);
        let problems_list = problems::list(&self.root, problems, self.editor.clone(), cx);
        let server_items = servers_view::status_items(self.shown_items(), cx);
        let app_update = self.app_update_item(cx);
        let theme = cx.theme();
        let tests_heading: SharedString = match self.tests.read(cx).failed() {
            0 => "Tests".into(),
            failed => format!("Tests ({failed})").into(),
        };
        let trace_heading: SharedString = match self.traces.read(cx).points().len() {
            0 => "Trace".into(),
            traced => format!("Trace ({traced})").into(),
        };
        let heading = |text: SharedString| {
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let entity = cx.entity();
        let all = window.viewport_size();
        let sizes = self
            .sizes
            .fitted(all.width.into(), f32::from(all.height) - STATUS);
        // A strip on a pane's inner edge. A drag on it changes the pane's size.
        let grip = |pane: Pane| {
            let strip = div().id(("pane-grip", pane as usize)).absolute().occlude();
            match pane {
                Pane::Tree => strip.top_0().bottom_0().right_0().w(px(GRIP)),
                Pane::Right => strip.top_0().bottom_0().left_0().w(px(GRIP)),
                Pane::Bottom => strip.top_0().left_0().right_0().h(px(GRIP)),
            }
            .map(|d| match pane {
                Pane::Bottom => d.cursor_row_resize(),
                _ => d.cursor_col_resize(),
            })
            .hover(|s| s.bg(theme.drag_border))
            .when(self.resizing.is_some_and(|r| r.pane == pane), |d| {
                d.bg(theme.drag_border)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |ws, down: &MouseDownEvent, _, cx| {
                    let at = down.position;
                    // A drag starts from the size on screen, which a small window may
                    // have made less than the size kept.
                    ws.sizes = sizes;
                    ws.resizing = Some(ws.sizes.grab(pane, at.x.into(), at.y.into()));
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
        };

        let tree = self
            .region("tree")
            .w(px(sizes.tree))
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .children(
                self.notice()
                    .map(|notice| div().px_2().text_sm().child(notice)),
            )
            .child(self.tree.clone())
            .child(grip(Pane::Tree));
        let pane = editor_content.is_none().then(|| {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.editor.clone())
        });
        let editor = self
            .region("editor")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .children(prompt)
            .children(old_code)
            .children(editor_content)
            .children(pane)
            .children(toast);
        let assistant_heading = match self.assistant.read(cx).asking() {
            0 => "Assistant".to_string(),
            asking => format!("Assistant ({asking})"),
        };
        let runtime = self
            .region("runtime")
            .w(px(sizes.right))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .border_l_1()
            .border_color(theme.border)
            .child(
                div().flex().children(
                    [
                        ("Runtime".to_string(), RightPane::Runtime),
                        ("Docs".to_string(), RightPane::Docs),
                        (assistant_heading, RightPane::Assistant),
                    ]
                    .map(|(name, pane)| {
                        heading(name.into())
                            .id(("right-tab", pane as usize))
                            .when(self.right == pane, |d| d.text_color(theme.foreground))
                            .on_click(cx.listener(move |ws, _, _, cx| ws.show_right(pane, cx)))
                    }),
                ),
            )
            .child(div().flex_1().min_h_0().map(|d| match self.right {
                RightPane::Runtime => d.child(self.runtime.clone()),
                RightPane::Docs => d.child(self.docs.clone()),
                RightPane::Assistant => d.child(self.assistant.clone()),
            }))
            .child(grip(Pane::Right));
        let bottom = self
            .region("bottom")
            .h(px(sizes.bottom))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        heading("Console".into())
                            .id("bottom-console")
                            .when(self.bottom == BottomTab::Console, |d| {
                                d.text_color(theme.foreground)
                            })
                            .on_click(cx.listener(|ws, _, window, cx| {
                                ws.show_bottom(BottomTab::Console, cx);
                                ws.console.update(cx, |c, cx| c.focus(window, cx));
                            })),
                    )
                    .child(
                        heading("Terminal".into())
                            .id("bottom-terminal")
                            .when(self.bottom == BottomTab::Terminal, |d| {
                                d.text_color(theme.foreground)
                            })
                            .on_click(
                                cx.listener(|ws, _, window, cx| {
                                    ws.show_terminal(false, window, cx)
                                }),
                            ),
                    )
                    .child(
                        div()
                            .id("bottom-problems")
                            .when(self.bottom != BottomTab::Problems, |d| d.opacity(0.6))
                            .on_click(
                                cx.listener(|ws, _, _, cx| ws.show_bottom(BottomTab::Problems, cx)),
                            )
                            .child(problems_heading),
                    )
                    .child(
                        heading(tests_heading)
                            .id("bottom-tests")
                            .when(self.bottom == BottomTab::Tests, |d| {
                                d.text_color(theme.foreground)
                            })
                            .on_click(
                                cx.listener(|ws, _, _, cx| ws.show_bottom(BottomTab::Tests, cx)),
                            ),
                    )
                    .child(
                        heading(trace_heading)
                            .id("bottom-trace")
                            .when(self.bottom == BottomTab::Trace, |d| {
                                d.text_color(theme.foreground)
                            })
                            .on_click(
                                cx.listener(|ws, _, _, cx| ws.show_bottom(BottomTab::Trace, cx)),
                            ),
                    ),
            )
            .map(|d| match self.bottom {
                BottomTab::Console => d.child(div().flex_1().min_h_0().child(self.console.clone())),
                BottomTab::Terminal => {
                    d.child(div().flex_1().min_h_0().child(self.terminals.clone()))
                }
                BottomTab::Problems => d.child(problems_list),
                BottomTab::Tests => d.child(div().flex_1().min_h_0().child(self.tests.clone())),
                BottomTab::Trace => d.child(div().flex_1().min_h_0().child(self.traces.clone())),
            })
            .child(grip(Pane::Bottom));
        let restart = (self.status == CoreStatus::Stopped).then(|| {
            self.region("restart_button").child(
                Button::new("restart-core")
                    .label("Restart")
                    .xsmall()
                    .primary()
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(RestartCore), cx)),
            )
        });
        let status = self
            .region("status")
            .h(px(STATUS))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .bg(theme.status_bar)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .child(self.status.label())
            .children(restart)
            .children(last_build.map(|text| self.region("build_status").child(text)))
            .children(server_items)
            .children(app_update);

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|ws, _: &Save, window, cx| ws.save(window, cx)))
            .on_mouse_move(cx.listener(|ws, moved: &MouseMoveEvent, window, cx| {
                let Some(drag) = ws.resizing else { return };
                if moved.pressed_button != Some(MouseButton::Left) {
                    ws.resizing = None;
                } else {
                    let (at, all) = (moved.position, window.viewport_size());
                    ws.sizes.drag(
                        drag,
                        at.x.into(),
                        at.y.into(),
                        all.width.into(),
                        f32::from(all.height) - STATUS,
                    );
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|ws, _, _, cx| {
                    if ws.resizing.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(tree)
                    .child(editor)
                    .child(runtime),
            )
            .child(bottom)
            .child(status)
            .children(settings)
            .children(
                self.shortcuts
                    .clone()
                    .map(|view| self.region("shortcuts").absolute().inset_0().child(view)),
            )
            .children(
                self.palette
                    .clone()
                    .map(|view| self.region("palette").absolute().inset_0().child(view)),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, cx| {
                        entity.update(cx, |ws, _| {
                            ws.paints += 1;
                            ws.hotload.painted(Instant::now());
                            if !ws.first_frame_logged {
                                ws.first_frame_logged = true;
                                log_milestone("first_frame");
                            }
                            if let Some(frames) = &mut ws.frames {
                                frames.tick(Instant::now());
                                window.request_animation_frame();
                            }
                        })
                    },
                )
                .absolute()
                .size_0(),
            )
    }
}

/// What a launch on a project has.
struct WorkspaceArgs {
    folder: PathBuf,
    open: Option<PathBuf>,
    core_dev: Option<PathBuf>,
    #[cfg(debug_assertions)]
    automation: Option<PathBuf>,
}

/// The File menu's project commands and About, which every window of the app answers.
fn project_actions(cx: &mut App) {
    cx.on_action(|_: &shortcuts::OpenProject, cx| projects::open_project(cx));
    cx.on_action(|_: &shortcuts::NewProject, cx| projects::new_project(cx));
    cx.on_action(|_: &shortcuts::CloseProject, cx| projects::go(None, None, cx));
    cx.on_action(|_: &ShowAbout, _| appearance::show_about());
}

/// Runs the app with no project: the Welcome window, which opens or makes one.
fn welcome(args: Args, flags: Vec<std::ffi::OsString>, data_dir: PathBuf) {
    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            name_fonts_before_init(cx);
            gpui_component::init(cx);
            appearance::init(&data_dir, cx);
            cx.bind_keys(shortcuts::bindings(cx));
            cx.set_menus(shortcuts::menus());
            set_dock_icon();
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.set_global(projects::Launch {
                flags,
                data_dir: data_dir.clone(),
                // With no project open there is nothing to close.
                go: Rc::new(|folder, open, cx| {
                    if folder.is_some() {
                        projects::relaunch(folder.as_deref(), open.as_deref(), cx)
                    }
                }),
                new_project: None,
            });
            project_actions(cx);
            let mut view = None;
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                            None,
                            size(px(720.), px(540.)),
                            cx,
                        ))),
                        window_min_size: Some(size(px(520.), px(400.))),
                        titlebar: Some(TitlebarOptions {
                            title: Some("Beamarium".into()),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    |window, cx| {
                        window
                            .observe_window_appearance(|_, cx| appearance::appearance_changed(cx))
                            .detach();
                        appearance::sync_window(window, cx);
                        let welcome = cx.new(projects::Welcome::new);
                        view = Some(welcome.clone());
                        cx.new(|cx| Root::new(welcome, window, cx))
                    },
                )
                .expect("open the Welcome window");
            let welcome_id = window.window_id();
            cx.on_window_closed(move |cx, closed| {
                if closed == welcome_id {
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
            let _ = (&args, &view);
            #[cfg(debug_assertions)]
            if let (Some(path), Some(view)) = (args.automation, view)
                && let Err(e) = automation::serve_welcome(path, window.into(), view, cx)
            {
                eprintln!("beamarium: automation socket: {e}");
                cx.quit();
            }
        });
}

/// The core's release inside the app bundle this binary runs from, when it runs from one.
fn bundled_core() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let core = exe.parent()?.parent()?.join("Resources/core");
    core.join("bin/beamarium_core").is_file().then_some(core)
}

/// The account's login shell, as the user database has it.
fn login_shell() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    // SAFETY: `getpwuid` returns null or a record that stays valid until the next call, and
    // only the main thread calls it.
    let shell = unsafe {
        let record = libc::getpwuid(libc::getuid());
        if record.is_null() || (*record).pw_shell.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr((*record).pw_shell)
            .to_bytes()
            .to_vec()
    };
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&shell)))
}

/// An app started from the Finder or the Dock gets the system's bare PATH, which has no
/// Erlang, so a project could not build, test, or start its node. The login shell knows the
/// PATH the user works with.
fn adopt_login_path() {
    let has_erlang =
        |path: &std::ffi::OsStr| std::env::split_paths(path).any(|dir| dir.join("erl").is_file());
    if std::env::var_os("PATH").is_some_and(|path| has_erlang(&path)) {
        return;
    }
    let Some(shell) = login_shell() else { return };
    let asked = std::process::Command::new(shell)
        .args(["-l", "-c", "printf %s \"$PATH\""])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    if let Ok(out) = asked
        && let Ok(path) = String::from_utf8(out.stdout)
        && has_erlang(path.as_ref())
    {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("PATH", path) };
    }
}

fn main() {
    // Claude Code runs this form of the program to reach the core's tools.
    let mut args = std::env::args_os().skip(1);
    let done = match (args.next().as_deref().and_then(|a| a.to_str()), args.next()) {
        (Some("--tools"), Some(socket)) => {
            Some(assistant::bridge::run(Path::new(&socket)).map_err(|e| e.to_string()))
        }
        // The assistant runs this one to work with a local model.
        (Some(assistant::local::ARG), _) => {
            Some(assistant::local::main().map_err(|e| e.to_string()))
        }
        // Codex runs this one for the user's ChatGPT token.
        (Some("--chatgpt-token"), Some(file)) => {
            Some(assistant::chatgpt::print_token(Path::new(&file)).map_err(|e| e.to_string()))
        }
        _ => None,
    };
    if let Some(done) = done {
        if let Err(e) = done {
            eprintln!("beamarium: {e}");
            std::process::exit(1);
        }
        return;
    }
    adopt_login_path();
    log_milestone("launched");
    let args = match parse_args() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let data_dir = beamarium_servers::data_dir();
    let mut flags: Vec<std::ffi::OsString> = Vec::new();
    if let Some(core_dev) = &args.core_dev {
        flags.extend(["--core-dev".into(), core_dev.clone().into_os_string()]);
    }
    #[cfg(debug_assertions)]
    if let Some(automation) = &args.automation {
        flags.extend(["--automation".into(), automation.clone().into_os_string()]);
    }
    let Some(project) = args.folder.clone() else {
        return welcome(args, flags, data_dir);
    };
    let args = WorkspaceArgs {
        folder: project,
        open: args.open,
        core_dev: args.core_dev,
        #[cfg(debug_assertions)]
        automation: args.automation,
    };
    recent::opened(&data_dir, &args.folder);
    let mut holder = match workspace_lock::claim(&data_dir.join("windows"), &args.folder) {
        Ok(Claim::Holder(holder)) => holder,
        Ok(Claim::Forwarded) => {
            eprintln!(
                "beamarium: {} is open in another window, brought it forward",
                args.folder.display()
            );
            return;
        }
        Err(e) => {
            eprintln!(
                "beamarium: cannot take the one-window lock for {}: {e}",
                args.folder.display()
            );
            std::process::exit(1);
        }
    };
    eprintln!("beamarium: window_socket {}", holder.socket().display());
    let title: SharedString = args
        .folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| args.folder.display().to_string())
        .into();
    let core_dir = args
        .core_dev
        .clone()
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../../../core").into());
    let core_command = match bundled_core().filter(|_| args.core_dev.is_none()) {
        Some(core) => {
            let tmp = data_dir.join("core-tmp");
            let _ = std::fs::create_dir_all(&tmp);
            CoreCommand::release(core, tmp)
        }
        None => CoreCommand::dev(core_dir),
    };

    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            name_fonts_before_init(cx);
            gpui_component::init(cx);
            editor::languages::register();
            appearance::init(&data_dir, cx);
            cx.bind_keys(shortcuts::bindings(cx));
            cx.set_menus(shortcuts::menus());
            set_dock_icon();
            cx.on_action(|_: &Quit, cx| cx.quit());
            // Until the window is up, going elsewhere has nothing to ask about.
            cx.set_global(projects::Launch {
                flags,
                data_dir: data_dir.clone(),
                go: Rc::new(|folder, open, cx| {
                    projects::relaunch(folder.as_deref(), open.as_deref(), cx)
                }),
                new_project: None,
            });
            project_actions(cx);

            let (tx, mut updates) = futures::channel::mpsc::unbounded();
            let core = CoreClient::start(
                core_command,
                args.folder.clone(),
                Backoff::default(),
                move |update| {
                    let _ = tx.unbounded_send(update);
                },
            )
            .unwrap_or_else(|e| {
                eprintln!("beamarium: cannot open the core socket: {e}");
                std::process::exit(1);
            });
            let core = Arc::new(core);
            eprintln!("beamarium: socket_dir {}", core.socket_dir().display());

            let core_for_quit = core.clone();
            let restart_core = core.clone();
            cx.on_action(move |_: &RestartCore, _| restart_core.restart());

            eprintln!("beamarium: data_dir {}", data_dir.display());
            let (servers_tx, mut servers_changed) = futures::channel::mpsc::unbounded();
            let (diagnostics, mut published) = futures::channel::mpsc::unbounded();
            let changed = servers_tx.clone();
            let app_updates = beamarium_servers::app_update::running_bundle().map(|running| {
                let current =
                    beamarium_servers::app_update::AppVersion::parse(env!("CARGO_PKG_VERSION"))
                        .expect("the crate version is major.minor.patch");
                let tx = servers_tx.clone();
                Arc::new(beamarium_app::app_updates::AppUpdates::start(
                    beamarium_servers::app_updates(),
                    running,
                    current,
                    move || {
                        let _ = tx.unbounded_send(());
                    },
                ))
            });
            let checks = app_updates.clone();
            cx.on_action(move |_: &CheckForUpdates, _| {
                if let Some(updates) = &checks {
                    updates.check_now();
                }
            });
            let servers = Servers::new(
                beamarium_servers::default_store,
                Settings::load(data_dir.join("settings.json")),
                move || {
                    let _ = servers_tx.unbounded_send(());
                },
            );

            let (files_tx, mut files_changed) = futures::channel::mpsc::unbounded();
            let watch = Watch::start(&args.folder, move || {
                let _ = files_tx.unbounded_send(());
            })
            .map_err(|e| eprintln!("beamarium: cannot watch {}: {e}", args.folder.display()))
            .ok()
            .map(Rc::new);
            let folder = args.folder.clone();

            let state_path = data_dir.join("window.json");
            let saved = window_state::WindowState::load(&state_path);
            let displays: Vec<_> = cx
                .displays()
                .iter()
                .map(|d| {
                    let b = d.bounds();
                    window_state::Rect {
                        x: b.origin.x.into(),
                        y: b.origin.y.into(),
                        width: b.size.width.into(),
                        height: b.size.height.into(),
                    }
                })
                .collect();
            let bounds = match saved.frame_on(&displays) {
                Some(f) => {
                    let frame = Bounds::new(
                        gpui::point(px(f.x), px(f.y)),
                        size(px(f.width), px(f.height)),
                    );
                    match saved.mode {
                        window_state::Mode::Windowed => WindowBounds::Windowed(frame),
                        window_state::Mode::Maximized => WindowBounds::Maximized(frame),
                        window_state::Mode::Fullscreen => WindowBounds::Fullscreen(frame),
                    }
                }
                None => {
                    WindowBounds::Windowed(Bounds::centered(None, size(px(1200.), px(800.)), cx))
                }
            };
            let mut workspace = None;
            let window = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(bounds),
                        window_min_size: Some(size(px(720.), px(480.))),
                        titlebar: Some(TitlebarOptions {
                            title: Some(title),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    |window, cx| {
                        window
                            .observe_window_appearance(|_, cx| appearance::appearance_changed(cx))
                            .detach();
                        let regions: Rc<RefCell<BTreeMap<&'static str, Bounds<Pixels>>>> =
                            Default::default();
                        let editor = cx.new(|_| {
                            let mut pane = EditorPane::new(regions.clone());
                            pane.watch = watch.clone();
                            pane.root = Some(
                                std::fs::canonicalize(&args.folder)
                                    .unwrap_or_else(|_| args.folder.clone()),
                            );
                            pane
                        });
                        let runtime = cx.new(|cx| RuntimePanel::new(core.clone(), cx));
                        let console = cx.new(|cx| {
                            console::Console::new(core.clone(), runtime.clone(), window, cx)
                        });
                        let docs = cx.new(|cx| docs::DocsPanel::new(editor.downgrade(), cx));
                        editor.update(cx, |pane, _| pane.docs = Some(docs.downgrade()));
                        let diagrams =
                            cx.new(|_| DiagramTabs::new(core.clone(), runtime.downgrade()));
                        runtime.update(cx, |panel, _| panel.diagrams = Some(diagrams.clone()));
                        editor.update(cx, |pane, cx| pane.set_diagrams(diagrams.clone(), cx));
                        let open: tree::OpenFile = Rc::new({
                            let editor = editor.clone();
                            move |path, focus, window, cx| {
                                editor
                                    .update(cx, |pane, cx| pane.open_with(path, focus, window, cx))
                            }
                        });
                        let hooks = tree::Hooks {
                            open,
                            unsaved_under: Rc::new({
                                let editor = editor.clone();
                                move |path, cx| editor.read(cx).unsaved_under(path)
                            }),
                            moved: Rc::new({
                                let editor = editor.clone();
                                move |old, new, window, cx| {
                                    editor.update(cx, |pane, cx| {
                                        pane.path_moved(old, new, window, cx)
                                    })
                                }
                            }),
                        };
                        let assistant = cx.new(|cx| {
                            assistant::Assistant::new(
                                folder.clone(),
                                &data_dir,
                                core.clone(),
                                editor.downgrade(),
                                window,
                                cx,
                            )
                        });
                        let tree = cx.new(|cx| FileTree::new(folder, hooks, cx));
                        let ws = cx.new(|cx| {
                            let traces = cx.new(|cx| {
                                let marks = editor.read(cx).trace_marks.clone();
                                trace_view::TracePanel::new(core.clone(), editor.downgrade(), marks)
                            });
                            Workspace {
                                _sequence_shown: cx.subscribe(
                                    &traces,
                                    |ws: &mut Workspace, _, _: &trace_view::SequenceShown, cx| {
                                        ws.sizes.grow(Pane::Bottom, SEQUENCE_HEIGHT);
                                        cx.notify();
                                    },
                                ),
                                _assistant_changed: cx.subscribe(
                                    &assistant,
                                    |ws: &mut Workspace, _, changed: &assistant::Changed, _| {
                                        ws.assistant_changed(changed.0.clone())
                                    },
                                ),
                                // The tab's heading counts the questions.
                                _assistant_asks: cx.observe(&assistant, |_, _, cx| cx.notify()),
                                assistant,
                                _saved: cx.subscribe(&editor, |ws: &mut Workspace, _, saved, _| {
                                    ws.saved(saved)
                                }),
                                _active_file: cx.observe(
                                    &editor,
                                    |ws: &mut Workspace, editor, cx| {
                                        let active =
                                            editor.read(cx).active_path().map(Path::to_path_buf);
                                        ws.tree.update(cx, |tree, cx| {
                                            tree.follow(active.as_deref(), cx)
                                        });
                                    },
                                ),
                                hotload: HotLoad::default(),
                                status: CoreStatus::Starting,
                                projects: None,
                                tests: cx.new(|_| {
                                    test_runs::TestsPanel::new(core.clone(), editor.downgrade())
                                }),
                                traces: traces.clone(),
                                core,
                                servers,
                                app_updates: app_updates.clone(),
                                clients: BTreeMap::new(),
                                envs: BTreeMap::new(),
                                changed,
                                diagnostics,
                                settings_open: false,
                                shortcuts: None,
                                palette: None,
                                docs,
                                asked_build: false,
                                console,
                                terminals: cx.new(|_| {
                                    terminal::Terminals::new(
                                        terminal::shell(login_shell()),
                                        args.folder.clone(),
                                        &data_dir,
                                    )
                                }),
                                asking_terminals: false,
                                bottom: match saved.console_tab {
                                    true => BottomTab::Console,
                                    false => BottomTab::Problems,
                                },
                                right: RightPane::Runtime,
                                sizes: saved.panes,
                                bounds: window.window_bounds(),
                                chrome: chrome_of(window),
                                docs_width: saved.docs_width.unwrap_or(docs_window::WIDTH),
                                resizing: None,
                                docs_window: None,
                                settings_shortcuts: None,
                                settings_page: Default::default(),
                                settings_focus: cx.focus_handle(),
                                settings_previous: None,
                                settings_focus_pending: false,
                                log_open: None,
                                frames: None,
                                frames_generation: 0,
                                paints: 0,
                                regions,
                                first_frame_logged: false,
                                root: args.folder.clone(),
                                editor,
                                tree,
                                runtime,
                                diagrams,
                                watch,
                            }
                        });
                        ws.update(cx, |_, cx| {
                            cx.observe_window_bounds(window, Workspace::main_bounds_changed)
                                .detach()
                        });
                        let weak = ws.downgrade();
                        ws.read(cx).editor.clone().update(cx, |pane, _| {
                            pane.on_gutter = Some(Rc::new(move |path, line, _, cx| {
                                let _ = weak.update(cx, |ws, cx| ws.toggle_trace(path, line, cx));
                            }));
                        });
                        workspace = Some(ws.clone());
                        cx.new(|cx| Root::new(ws, window, cx))
                    },
                )
                .expect("open the workspace window");
            let workspace = workspace.expect("the window builder ran");
            cx.global_mut::<projects::Launch>().go = Rc::new({
                let workspace = workspace.clone();
                // Deferred, since the call can come from inside this window's own update.
                move |folder, open, cx| {
                    let workspace = workspace.clone();
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| {
                            workspace.update(cx, |ws, cx| ws.leave(folder, open, window, cx))
                        });
                    });
                }
            });
            if let Some(file) = args.open.clone().filter(|file| file.is_file()) {
                let editor = workspace.read(cx).editor.clone();
                let _ = window.update(cx, |_, window, cx| {
                    editor.update(cx, |pane, cx| {
                        pane.open_with(file, editor::OpenFocus::Editor, window, cx)
                    })
                });
            }
            let ws = workspace.clone();
            cx.on_action(move |_: &Quit, cx| {
                let ws = ws.clone();
                cx.defer(move |cx| {
                    let asked = window.update(cx, |_, window, cx| {
                        ws.update(cx, |ws, cx| ws.ending_terminals(window, cx, |cx| cx.quit()))
                    });
                    if asked.is_err() {
                        cx.quit();
                    }
                });
            });
            let ws = workspace.clone();
            let _ = window.update(cx, |_, window, cx| {
                window.on_window_should_close(cx, move |window, cx| {
                    let free = ws.read(cx).terminals.read(cx).running(cx).is_empty();
                    if !free {
                        ws.update(cx, |ws, cx| ws.ending_terminals(window, cx, |cx| cx.quit()));
                    }
                    free
                })
            });
            // Closing the docs window leaves the app running. Closing the main one quits.
            let main_id = window.window_id();
            cx.on_window_closed(move |cx, closed| {
                if closed == main_id {
                    cx.quit();
                }
            })
            .detach();
            let (docs_tab, docs_floats) = (saved.docs_tab, saved.docs_window);
            let _ = window.update(cx, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    if docs_floats {
                        ws.toggle_docs_window(window, cx);
                    } else if docs_tab {
                        ws.show_right(RightPane::Docs, cx);
                    }
                })
            });
            let editor = workspace.read(cx).editor.clone();
            let _ = window.update(cx, |_, window, cx| {
                appearance::sync_window(window, cx);
                editor.update(cx, |pane, cx| pane.prefs_changed(window, cx));
            });
            let vim_editor = editor.clone();
            cx.intercept_keystrokes(move |event, window, cx| {
                let took = vim_editor.update(cx, |pane, cx| {
                    pane.vim_keystroke(&event.keystroke, window, cx)
                });
                if took {
                    cx.stop_propagation();
                }
            })
            .detach();
            cx.observe_global::<appearance::Prefs>(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    appearance::sync_window(window, cx);
                    editor.update(cx, |pane, cx| pane.prefs_changed(window, cx))
                });
            })
            .detach();
            cx.activate(true);

            let (activate, mut activations) = futures::channel::mpsc::unbounded();
            holder.serve(move |activation| {
                let _ = activate.unbounded_send(activation);
            });
            cx.spawn(async move |cx| {
                while let Some(activation) = activations.next().await {
                    eprintln!(
                        "beamarium: another launch on this folder, bringing the window forward"
                    );
                    let shown = window.update(cx, |_, window, cx| {
                        cx.activate(true);
                        window.activate_window();
                    });
                    if shown.is_err() {
                        break;
                    }
                    activation.shown();
                }
            })
            .detach();

            let quit_core = core_for_quit;
            let ws = workspace.clone();
            let mut holder = Some(holder);
            cx.on_app_quit(move |cx| {
                if let Err(e) = ws.read(cx).window_state(cx).save(&state_path) {
                    eprintln!("beamarium: could not save the window state: {e}");
                }
                // A launch from here on opens its own window.
                drop(holder.take());
                quit_core.shutdown();
                ws.update(cx, |ws, cx| {
                    ws.terminals.update(cx, |t, cx| t.close_all(cx))
                });
                let clients = ws.update(cx, |ws, _| std::mem::take(&mut ws.clients));
                // Each drop stops its server within about a second, so stop them together, and
                // quit after QUIT_WAIT whatever is left.
                let (stopped, stops) = std::sync::mpsc::channel();
                let n = clients.len();
                for client in clients.into_values() {
                    let stopped = stopped.clone();
                    std::thread::spawn(move || {
                        drop(client);
                        let _ = stopped.send(());
                    });
                }
                let deadline = Instant::now() + QUIT_WAIT;
                for _ in 0..n {
                    if stops
                        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                        .is_err()
                    {
                        eprintln!("beamarium: a language server did not stop in time");
                        break;
                    }
                }
                async {}
            })
            .detach();

            let ws = workspace.clone();
            cx.spawn(async move |cx| {
                while let Some(update) = updates.next().await {
                    let applied = window.update(cx, |_, window, cx| {
                        ws.update(cx, |ws, cx| {
                            ws.apply(update, cx);
                            cx.notify();
                        });
                        window.refresh();
                    });
                    if applied.is_err() {
                        break;
                    }
                }
            })
            .detach();

            let ws = workspace.clone();
            cx.spawn(async move |cx| {
                while servers_changed.next().await.is_some() {
                    let applied = window.update(cx, |_, window, cx| {
                        ws.update(cx, |ws, cx| {
                            ws.sync_clients(cx);
                            cx.notify();
                        });
                        window.refresh();
                    });
                    if applied.is_err() {
                        break;
                    }
                }
            })
            .detach();

            let ws = workspace.clone();
            cx.spawn(async move |cx| {
                while let Some((source, diagnostics)) = published.next().await {
                    let applied = window.update(cx, |_, _, cx| {
                        ws.update(cx, |ws, cx| {
                            ws.editor
                                .update(cx, |pane, cx| pane.published(&source, diagnostics, cx));
                            cx.notify();
                        })
                    });
                    if applied.is_err() {
                        break;
                    }
                }
            })
            .detach();

            let ws = workspace.clone();
            cx.spawn(async move |cx| {
                while files_changed.next().await.is_some() {
                    let applied = window.update(cx, |_, window, cx| {
                        ws.update(cx, |ws, cx| ws.files_changed(window, cx));
                    });
                    if applied.is_err() {
                        break;
                    }
                }
            })
            .detach();

            // A diagram in the editor's place holds no focus, so Cmd-S reaches no element there.
            // The window is busy dispatching, so the save waits until the dispatch ends.
            let ws = workspace.clone();
            cx.on_action(move |_: &Save, cx| {
                let ws = ws.clone();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        ws.update(cx, |ws, cx| ws.save(window, cx))
                    });
                });
            });

            let ws = workspace.clone();
            cx.on_action(move |_: &CloseTab, cx| {
                let ws = ws.clone();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        ws.update(cx, |ws, cx| {
                            if ws.terminals.read(cx).focused(window, cx) {
                                return ws.terminals.update(cx, |t, cx| t.close_active(window, cx));
                            }
                            ws.editor
                                .update(cx, |pane, cx| pane.close_active(window, cx))
                        })
                    });
                });
            });

            let ws = workspace.clone();
            cx.on_action(move |_: &OpenSettings, cx| {
                ws.update(cx, |ws, cx| ws.open_settings(None, cx))
            });

            let ws = workspace.clone();
            cx.on_action(move |_: &ShowShortcuts, cx| {
                let ws = ws.clone();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        if let Some(open) = ws.read(cx).shortcuts.clone() {
                            open.update(cx, |view, cx| view.close(window, cx));
                            return;
                        }
                        let weak = ws.downgrade();
                        let view = cx.new(|cx| ShortcutsView::new(weak, window, cx));
                        ws.update(cx, |ws, cx| {
                            ws.shortcuts = Some(view);
                            cx.notify();
                        });
                    });
                });
            });

            panel_commands::register(window.into(), &workspace, cx);

            // The key for the mode the palette already shows closes it. The other key
            // switches its mode.
            let ws = workspace.clone();
            let open_palette = move |mode: palette::Mode, cx: &mut App| {
                let ws = ws.clone();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        if let Some(open) = ws.read(cx).palette.clone() {
                            open.update(cx, |palette, cx| {
                                if palette.mode(cx) == mode {
                                    palette.close(window, cx);
                                } else {
                                    palette.set_mode(mode, window, cx);
                                }
                            });
                            return;
                        }
                        let weak = ws.downgrade();
                        let view = cx.new(|cx| palette::Palette::new(mode, weak, window, cx));
                        ws.update(cx, |ws, cx| {
                            ws.palette = Some(view);
                            cx.notify();
                        });
                    });
                });
            };
            let open = open_palette.clone();
            cx.on_action(move |_: &GoToFile, cx| open(palette::Mode::Files, cx));
            let open = open_palette.clone();
            cx.on_action(move |_: &CommandPalette, cx| open(palette::Mode::Commands, cx));
            let open = open_palette.clone();
            cx.on_action(move |_: &SelectTheme, cx| open(palette::Mode::Themes, cx));

            #[cfg(debug_assertions)]
            if let Some(path) = args.automation
                && let Err(e) = automation::serve(path, window.into(), workspace, cx)
            {
                eprintln!("beamarium: automation socket: {e}");
                cx.quit();
            }
        });
}

/// Asks before killing processes that still run old code. Nothing is killed without Kill.
fn old_code_banner(text: String, cx: &mut Context<Workspace>) -> Div {
    let theme = cx.theme();
    let button =
        |id: &'static str, label: &'static str, kill: bool, cx: &mut Context<Workspace>| {
            Button::new(id)
                .label(label)
                .small()
                .on_click(cx.listener(move |ws, _, _, cx| ws.answer_prompt(kill, cx)))
        };
    div()
        .m_2()
        .p_2()
        .flex()
        .flex_col()
        .gap_2()
        .border_1()
        .border_color(theme.border)
        .rounded_md()
        .bg(theme.secondary)
        .text_sm()
        .child(text)
        .child(
            div()
                .flex()
                .gap_2()
                .child(button("old-code-kill", "Kill and reload", true, cx).danger())
                .child(button("old-code-keep", "Keep running", false, cx).outline()),
        )
}

// gpui-component lists every installed font (about 290 ms on macOS) to check
// that its default families exist, unless the theme already names other ones.
// `.AppleSystemUIFont` and `menlo` load the same faces as the defaults
// `.SystemUIFont` and `Menlo`, and both always exist on macOS.
#[cfg(target_os = "macos")]
fn name_fonts_before_init(cx: &mut App) {
    let mut theme = Theme::default();
    theme.font_family = ".AppleSystemUIFont".into();
    theme.mono_font_family = "menlo".into();
    cx.set_global(theme);
}

#[cfg(not(target_os = "macos"))]
fn name_fonts_before_init(_cx: &mut App) {}

/// Shows the app icon in the Dock. A bare binary has no bundle to take one from, so the
/// icon is built in.
fn set_dock_icon() {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    static ICON: &[u8] = include_bytes!("../assets/AppIcon.icns");
    // SAFETY: plain AppKit calls on the main thread. `NSData` copies the static bytes,
    // and the application retains the image it is given.
    unsafe {
        let data: *mut AnyObject = msg_send![
            class!(NSData),
            dataWithBytes: ICON.as_ptr().cast::<std::ffi::c_void>(),
            length: ICON.len(),
        ];
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithData: data];
        if image.is_null() {
            return;
        }
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setApplicationIconImage: image];
        let _: () = msg_send![image, release];
    }
}
