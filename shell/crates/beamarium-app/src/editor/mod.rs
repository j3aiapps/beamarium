//! Editor tabs over one [`BufferStore`].
//!
//! The pane owns the store and one gpui-component `EditorState` per open file. Typing goes
//! from the editor to the store through `InputEditsEvent`. Every other edit is accepted by
//! the store first and then carried into the editor by `lsp_edits::apply`. Reading, writing,
//! and diffing files run on the background executor, never on the UI thread.
//!
//! Each file's language server sees every edit the editor reports, as one `didChange` at the
//! store's version. Requests ask at the version whose text the editor showed, and the
//! diagnostic store maps what servers publish forward to the text on screen.

pub mod completion;
pub mod expand;
pub mod goto;
pub mod hover;
pub mod languages;
pub mod vim;
pub mod watch;

use beamarium_app::preferences::EditorPrefs;
use beamarium_app::{format, read_only};

use crate::appearance::Prefs;
use crate::runtime::diagram_tabs::DiagramTabs;
use beamarium_diagrams::DiagramView;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use beamarium_app::diagnostics::{DiagnosticStore, Item};
use beamarium_app::outbox::{Outbox, Reported};
use beamarium_buffers::disk::{self, LoadError};
use beamarium_buffers::save::FORMAT_LIMIT;
use beamarium_buffers::{
    Applied, BufferStore, Change, DiskOutcome, Edit, EditError, Observed, Origin, Rope, Version,
    lsp_edits,
};
use beamarium_lsp::lsp_types::request::{Formatting, Request as _};
use beamarium_lsp::lsp_types::{
    self, DocumentFormattingParams, FormattingOptions, OneOf, TextDocumentIdentifier,
    TextDocumentPositionParams, Uri,
};
use beamarium_lsp::{Handle, Published, RequestError, file_path, file_uri, position};
use beamarium_servers::ServerKind;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, AsyncApp, Bounds, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, WeakEntity, Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{
    Editor, EditorState, GoToDefinition, InputEditsEvent, RopeExt as _, TabSize,
};
use gpui_component::{ActiveTheme as _, Sizable as _};

/// A language server and the files it serves: those under `root` in one of `languages`.
pub struct Route {
    pub kind: ServerKind,
    pub root: PathBuf,
    pub languages: &'static [&'static str],
    pub handle: Handle,
}

/// A request about one file, at the version whose text the editor showed.
pub struct Ask {
    pub handle: Handle,
    pub uri: Uri,
    pub version: i32,
}

impl Ask {
    pub fn position(&self, text: &Rope, offset: usize) -> TextDocumentPositionParams {
        TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: self.uri.clone(),
            },
            position: position::to_lsp(text, offset),
        }
    }

    pub fn request<R: lsp_types::request::Request>(
        self,
        params: R::Params,
    ) -> futures::channel::oneshot::Receiver<Result<R::Result, RequestError>> {
        self.handle
            .request::<R>(Some((self.uri, self.version)), params)
    }

    pub fn request_timed<R: lsp_types::request::Request>(
        self,
        params: R::Params,
    ) -> futures::channel::oneshot::Receiver<beamarium_lsp::Answered<R::Result>> {
        self.handle
            .request_timed::<R>(Some((self.uri, self.version)), params)
    }
}

/// A cursor position in a file, with the text it is in.
pub struct Place {
    pub path: PathBuf,
    pub version: i32,
    pub offset: usize,
    pub text: Rope,
}

impl Place {
    /// What tells two positions apart.
    pub fn spot(&self) -> (PathBuf, i32, usize) {
        (self.path.clone(), self.version, self.offset)
    }
}

/// The server's version for a buffer version.
fn lsp_version(version: Version) -> i32 {
    i32::try_from(version).unwrap_or(i32::MAX)
}

/// A server's range in the editor's columns, which count characters, not UTF-16 units.
pub fn to_editor(text: &Rope, range: lsp_types::Range) -> lsp_types::Range {
    let start = position::from_lsp(text, range.start);
    let end = position::from_lsp(text, range.end);
    lsp_types::Range {
        start: text.offset_to_position(start),
        end: text.offset_to_position(end),
    }
}

pub use beamarium_app::diagnostics::Problem;

/// How many keystroke latencies the pane keeps for `query editor`.
const KEY_SAMPLES: usize = 10_000;
/// The format a save waits for: the edits, or why there are none.
type FormatTask = Task<Result<Vec<Edit>, format::Skipped>>;

/// How long a save's notice shows.
const NOTICE_FOR: std::time::Duration = std::time::Duration::from_secs(5);

/// Called with a file and a line, counted from 1, when the gutter beside it is clicked.
pub type OnGutter = Rc<dyn Fn(PathBuf, u32, &mut Window, &mut gpui::App)>;

struct Tab {
    path: PathBuf,
    title: SharedString,
    state: Entity<EditorState>,
    _edits: Subscription,
    _trace_marks: Option<gpui_component::input::LineDecorationCollection>,
}

/// Timings for the perf probe: file click to first paint, and keystroke to painted frame.
#[derive(Default)]
pub struct Perf {
    open_started: Option<(PathBuf, Instant)>,
    pub open_ms: Option<f64>,
    /// When a keystroke was queued for AppKit to deliver, until gpui starts handling it.
    pub key_posted: Option<Instant>,
    /// When the keystroke being timed was queued, and when gpui started handling it.
    pub key_sent: Option<(Instant, Instant)>,
    /// Keystroke queued to painted frame.
    pub key_ms: VecDeque<f64>,
    /// When the latest diagnostics arrived from a server, and the shell's time from the
    /// keystroke to sending the text they describe, until they are painted.
    pub diagnostics_received: Option<(Instant, f64)>,
    /// The shell's part of keystroke to painted diagnostics: keystroke to the server getting
    /// the text, plus arrival to painted. The server's part is getting the text to arrival.
    pub diagnostics_ms: VecDeque<f64>,
    pub diagnostics_server_ms: VecDeque<f64>,
    /// Recent typed versions and their keystrokes, to time the diagnostics for each.
    pub typed: VecDeque<(Version, Instant)>,
    /// When the editor asked for completions, and the server's time for that request, until
    /// the menu shows.
    pub completion: Option<(Instant, Option<std::time::Duration>)>,
    /// Completion asked to menu painted, the server's share of it, and the rest.
    pub completion_ms: VecDeque<f64>,
    pub completion_server_ms: VecDeque<f64>,
    pub completion_added_ms: VecDeque<f64>,
    /// gpui starting to handle the keystroke to the painted frame: the main thread's own
    /// work, plus any wait for the display's next refresh when gpui does not draw at once.
    pub key_cpu_ms: VecDeque<f64>,
}

impl Perf {
    fn record_key(&mut self, ms: f64, cpu_ms: f64) {
        for (samples, value) in [(&mut self.key_ms, ms), (&mut self.key_cpu_ms, cpu_ms)] {
            if samples.len() == KEY_SAMPLES {
                samples.pop_front();
            }
            samples.push_back(value);
        }
    }

    pub fn clear_keys(&mut self) {
        self.key_ms.clear();
        self.key_cpu_ms.clear();
    }

    fn sample(samples: &mut VecDeque<f64>, value: f64) {
        if samples.len() == KEY_SAMPLES {
            samples.pop_front();
        }
        samples.push_back(value);
    }

    pub fn clear_language(&mut self) {
        self.typed.clear();
        self.diagnostics_received = None;
        self.completion = None;
        self.diagnostics_ms.clear();
        self.diagnostics_server_ms.clear();
        self.completion_ms.clear();
        self.completion_server_ms.clear();
        self.completion_added_ms.clear();
    }
}

/// A file the pane wrote, at the buffer version it wrote.
pub struct Saved {
    pub path: PathBuf,
    pub version: Version,
}

impl gpui::EventEmitter<Saved> for EditorPane {}

/// A place in a file that may not be open yet.
#[derive(Clone, Copy)]
enum Spot {
    Lsp(lsp_types::Position),
    /// A byte offset into a line, or its first non-blank when `None`.
    Line {
        line: usize,
        off: Option<usize>,
    },
}

/// Where the keyboard goes when a file opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFocus {
    Editor,
    /// It stays where it is, so the file tree keeps its arrow keys after a click.
    Stay,
}

/// What a tab's close button does.
type OnClose = dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App);

pub struct EditorPane {
    pub store: BufferStore,
    tabs: Vec<Tab>,
    active: Option<usize>,
    /// Files being read for a first open, so a second click does not open a second buffer.
    opening: Vec<PathBuf>,
    /// The file asked to open with `OpenFocus::Stay`, until it is shown.
    behind: Option<PathBuf>,
    /// Paths with a disk check running, and whether another was asked for meanwhile.
    checking: BTreeMap<PathBuf, bool>,
    /// The running language servers.
    routes: Vec<Route>,
    /// Edits the editor reported that the file's server has yet to get.
    outbox: Outbox,
    pub diagnostics: DiagnosticStore,
    /// Files each project's last build reported problems in, so its next build clears them.
    build_files: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    /// Where to put the cursor once a file being opened for a definition or a vim jump
    /// shows.
    reveal: Option<(PathBuf, Spot)>,
    /// Why the last open failed. It has no buffer to belong to, so it shows until the next
    /// tab change. Save and reload errors belong to their buffer.
    open_error: Option<SharedString>,
    /// Watches the folders of open files that live outside the workspace folder.
    pub watch: Option<Rc<watch::Watch>>,
    /// The Docs panel. While it follows, it shows what the pointer rests on, in place of
    /// the popup over the code.
    pub docs: Option<WeakEntity<crate::docs::DocsPanel>>,
    /// Where traced functions start, which the gutter marks.
    pub trace_marks: crate::trace_view::Marks,
    /// What a click in the gutter's marker column does: traces the function at the line,
    /// counted from 1, or ends its trace.
    pub on_gutter: Option<OnGutter>,
    /// The workspace folder. Files outside it, or in its dependencies and build output, open
    /// read-only, so a definition in the toolchain or a dependency is never saved over.
    pub root: Option<PathBuf>,
    /// Paths that opened read-only for living outside the workspace.
    locked: BTreeSet<PathBuf>,
    /// The version and byte ranges the open completion menu's items were made for.
    completion: Option<beamarium_app::diagnostics::Anchor>,
    /// A short message about the last save, and when it was shown.
    notice: Option<(SharedString, Instant)>,
    pub perf: Perf,
    /// Painted bounds of the conflict banner's buttons, for automation.
    regions: Rc<RefCell<BTreeMap<&'static str, Bounds<Pixels>>>>,
    /// Vim mode, while the preferences turn it on.
    pub vim: Option<vim::VimLayer>,
    /// The diagram tabs, which share the tab bar with the files. The one that is shown
    /// takes the place of the active file.
    diagrams: Option<(Entity<DiagramTabs>, Subscription)>,
    /// Tabs to close once their save lands, for `:wq`.
    closing: BTreeSet<PathBuf>,
}

/// Sets the options an editor takes from the preferences. Fonts come from the theme.
fn apply_prefs(
    state: &mut EditorState,
    prefs: &EditorPrefs,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    state.set_tab_size(
        TabSize {
            tab_size: prefs.tab_size,
            hard_tabs: !prefs.insert_spaces,
        },
        cx,
    );
    state.set_soft_wrap(prefs.soft_wrap, window, cx);
    state.set_line_number(prefs.line_numbers, window, cx);
    state.set_show_whitespaces(prefs.show_whitespace, window, cx);
}

impl EditorPane {
    /// Carries changed preferences into every open editor.
    pub fn prefs_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.vim_prefs_changed(cx);
        let prefs = Prefs::get(cx).editor.clone();
        for tab in &self.tabs {
            tab.state
                .update(cx, |state, cx| apply_prefs(state, &prefs, window, cx));
        }
        cx.notify();
    }

    pub fn new(regions: Rc<RefCell<BTreeMap<&'static str, Bounds<Pixels>>>>) -> EditorPane {
        EditorPane {
            store: BufferStore::new(),
            tabs: Vec::new(),
            active: None,
            opening: Vec::new(),
            behind: None,
            checking: BTreeMap::new(),
            routes: Vec::new(),
            outbox: Outbox::default(),
            diagnostics: DiagnosticStore::default(),
            build_files: BTreeMap::new(),
            reveal: None,
            open_error: None,
            watch: None,
            docs: None,
            trace_marks: Default::default(),
            on_gutter: None,
            root: None,
            locked: BTreeSet::new(),
            completion: None,
            notice: None,
            perf: Perf::default(),
            regions,
            vim: None,
            diagrams: None,
            closing: BTreeSet::new(),
        }
    }

    /// Draws every open file's gutter again, after the traced functions changed.
    pub fn redraw_gutters(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.state.update(cx, |_, cx| cx.notify());
        }
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active.map(|i| self.tabs[i].path.as_path())
    }

    pub fn set_diagrams(&mut self, diagrams: Entity<DiagramTabs>, cx: &mut Context<Self>) {
        let changed = cx.observe(&diagrams, |_, _, cx| cx.notify());
        self.diagrams = Some((diagrams, changed));
    }

    /// The diagram shown in place of the active file, with its tab's index.
    fn diagram(&self, cx: &gpui::App) -> Option<(usize, Entity<DiagramView>)> {
        self.diagrams.as_ref()?.0.read(cx).shown()
    }

    pub fn tab_paths(&self) -> impl Iterator<Item = &Path> {
        self.tabs.iter().map(|t| t.path.as_path())
    }

    /// Where the cursor is in the active file, with the text it is in.
    pub fn cursor_place(&self, cx: &gpui::App) -> Option<Place> {
        let tab = &self.tabs[self.active?];
        let state = tab.state.read(cx);
        Some(Place {
            path: tab.path.clone(),
            version: lsp_version(self.store.get(&tab.path)?.version()),
            offset: state.cursor(),
            text: state.text().clone(),
        })
    }

    pub fn active_state(&self) -> Option<&Entity<EditorState>> {
        self.active.map(|i| &self.tabs[i].state)
    }

    /// The error shown above the editor: the active file's own, or a failed open.
    pub fn message(&self) -> Option<SharedString> {
        let buffer = self.active_path().and_then(|p| self.store.get(p));
        buffer
            .and_then(|b| b.error())
            .map(|e| SharedString::from(e.to_string()))
            .or_else(|| self.open_error.clone())
    }

    /// The server that serves `path`: the one with the deepest root above it that takes its
    /// language.
    fn route(&self, path: &Path) -> Option<&Route> {
        let language = languages::for_path(path);
        self.routes
            .iter()
            .filter(|r| path.starts_with(&r.root) && r.languages.contains(&language))
            .max_by_key(|r| r.root.components().count())
    }

    /// Adds a running server and opens to it every open file it serves.
    pub fn attach(&mut self, route: Route) {
        let (kind, root) = (route.kind, route.root.clone());
        self.routes.retain(|r| !(r.kind == kind && r.root == root));
        self.routes.push(route);
        let paths: Vec<PathBuf> = self.store.paths().cloned().collect();
        for path in paths {
            if self
                .route(&path)
                .is_some_and(|r| r.kind == kind && r.root == root)
            {
                self.open_to_server(&path);
            }
        }
    }

    fn open_to_server(&self, path: &Path) {
        if let (Some(route), Some(buffer)) = (self.route(path), self.store.get(path)) {
            route.handle.open(
                file_uri(path),
                languages::for_path(path),
                lsp_version(buffer.version()),
                buffer.text().clone(),
            );
        }
    }

    /// Who to ask about `path` while the editor shows `text`. `None` when no server serves
    /// the file or the buffer has moved on from `text`. Run from a task, after the edit that
    /// made `text` reached the store.
    pub fn ask(
        pane: &WeakEntity<EditorPane>,
        path: &Path,
        text: &Rope,
        cx: &mut AsyncApp,
    ) -> Option<Ask> {
        let ask = |pane: &EditorPane| {
            let buffer = pane.store.get(path)?;
            let current = !buffer.awaiting_echo()
                && buffer.text().len() == text.len()
                && buffer.text() == text;
            if !current {
                return None;
            }
            Some(Ask {
                handle: pane.route(path)?.handle.clone(),
                uri: file_uri(path),
                version: lsp_version(buffer.version()),
            })
        };
        pane.read_with(cx, |pane, _| ask(pane)).ok().flatten()
    }

    /// Whether the buffer for `path` is still at `version`, so an answer asked there still
    /// describes the text on screen.
    pub fn still_at(
        pane: &WeakEntity<EditorPane>,
        path: &Path,
        version: i32,
        cx: &mut AsyncApp,
    ) -> bool {
        pane.read_with(cx, |pane, _| {
            pane.store
                .get(path)
                .is_some_and(|b| lsp_version(b.version()) == version && !b.awaiting_echo())
        })
        .unwrap_or(false)
    }

    /// Sends the file's queued edits as one change, once the editor caught up with the store.
    fn flush(&mut self, path: &Path) {
        let Some(ready) = self.outbox.take(path, self.store.get(path)) else {
            return;
        };
        if let Some(route) = self.route(path) {
            route.handle.change(
                file_uri(path),
                lsp_version(ready.version),
                ready.changes,
                ready.text,
            );
        }
    }

    /// Takes a server's diagnostics for one file.
    pub fn published(&mut self, source: &str, published: Published, cx: &mut Context<Self>) {
        let Some(path) = file_path(&published.uri) else {
            return;
        };
        let items = published
            .diagnostics
            .into_iter()
            .map(|(range, diagnostic)| Item { range, diagnostic })
            .collect();
        let version = published.version.and_then(|v| u64::try_from(v).ok());
        self.diagnostics.publish(&path, source, version, items);
        if self.tabs.iter().any(|t| t.path == path)
            && let (Some(version), Some(sent)) = (version, published.sent)
            && let Some(ix) = self.perf.typed.iter().position(|(v, _)| *v == version)
        {
            let typed = self.perf.typed[ix].1;
            self.perf.typed.drain(..=ix);
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
            Perf::sample(
                &mut self.perf.diagnostics_server_ms,
                ms(published.received.saturating_duration_since(sent)),
            );
            self.perf.diagnostics_received = Some((
                published.received,
                ms(sent.saturating_duration_since(typed)),
            ));
        }
        self.show_diagnostics(&path, cx);
        cx.notify();
    }

    /// Puts the file's diagnostics, at the current version, into its editor. The editor
    /// clears its own on every edit.
    fn show_diagnostics(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.path == path) else {
            return;
        };
        let buffer = self.store.get(path);
        if buffer.is_some_and(|b| b.awaiting_echo()) {
            return;
        }
        let items: Vec<(std::ops::Range<usize>, lsp_types::Diagnostic)> = self
            .diagnostics
            .current(path, buffer)
            .into_iter()
            .filter_map(|item| Some((item.range.clone()?, item.diagnostic.clone())))
            .collect();
        tab.state.update(cx, |state, cx| {
            let text = state.text().clone();
            if let Some(set) = state.diagnostics_mut() {
                set.reset(&text);
                for (range, diagnostic) in items {
                    let mut diagnostic = gpui_component::highlighter::Diagnostic::from(diagnostic);
                    diagnostic.range =
                        text.offset_to_position(range.start)..text.offset_to_position(range.end);
                    set.push(diagnostic);
                }
            }
            cx.notify();
        });
    }

    /// Moves the open completion menu's items along with typing the server has not answered
    /// yet, so Enter replaces the word as it now reads. A menu whose items cannot follow
    /// closes.
    fn reanchor_completion(&mut self, path: &Path, cx: &mut Context<Self>) {
        let (Some(tab), Some(buffer)) = (
            self.tabs.iter().find(|t| t.path == path),
            self.store.get(path),
        ) else {
            return;
        };
        if buffer.awaiting_echo() {
            return;
        }
        let Some(anchor) = self
            .completion
            .as_mut()
            .filter(|a| a.path == path && a.version != buffer.version())
        else {
            return;
        };
        let menu = tab.state.read(cx).completion_menu_state();
        if !menu.open || !menu.items.iter().map(|i| &i.label).eq(anchor.labels.iter()) {
            self.completion = None;
            return;
        }
        if !anchor.follow(buffer) {
            self.completion = None;
            tab.state
                .update(cx, |state, cx| state.dismiss_completion_overlay(cx));
            return;
        }
        let mut items = menu.items.clone();
        let (start, query) = (menu.trigger_start_offset, menu.query.clone());
        for (item, ranges) in items.iter_mut().zip(&anchor.ranges) {
            completion::place(item, ranges, buffer.text());
        }
        tab.state.update(cx, |state, cx| {
            let start = start.unwrap_or_else(|| state.cursor());
            state.present_completion_items(start, query, items, cx);
        });
    }

    /// Every diagnostic, by file and line.
    /// Replaces `project`'s build diagnostics with `found`. A file's set is exact when its
    /// buffer still holds the version `saved` names, and read against the current text
    /// otherwise.
    pub fn build_diagnostics(
        &mut self,
        project: &Path,
        saved: Option<&beamarium_protocol::SavedFile>,
        found: &[beamarium_protocol::BuildDiagnostic],
        cx: &mut Context<Self>,
    ) {
        let mut files: BTreeMap<PathBuf, Vec<lsp_types::Diagnostic>> = BTreeMap::new();
        for d in found {
            files
                .entry(d.file.clone())
                .or_default()
                .push(build_diagnostic(d));
        }
        let before = self.build_files.remove(project).unwrap_or_default();
        for gone in before {
            if !files.contains_key(&gone) {
                self.diagnostics.publish(&gone, "build", None, vec![]);
                self.show_diagnostics(&gone, cx);
            }
        }
        for (path, diagnostics) in files {
            let exact = self
                .store
                .get(&path)
                .filter(|b| saved.is_some_and(|s| s.path == path && s.version == b.version()));
            let version = exact.map(|b| b.version());
            let items = diagnostics
                .into_iter()
                .map(|diagnostic| Item {
                    range: exact.map(|b| {
                        position::from_lsp(b.text(), diagnostic.range.start)
                            ..position::from_lsp(b.text(), diagnostic.range.end)
                    }),
                    diagnostic,
                })
                .collect();
            self.diagnostics.publish(&path, "build", version, items);
            self.show_diagnostics(&path, cx);
            self.build_files
                .entry(project.to_path_buf())
                .or_default()
                .insert(path);
        }
        cx.notify();
    }

    /// Marks each file's failed tests on the lines they failed. A file given none loses
    /// its marks. The lines are read against the text the file has now.
    pub fn test_failures(
        &mut self,
        files: BTreeMap<PathBuf, Vec<crate::test_runs::Failed>>,
        cx: &mut Context<Self>,
    ) {
        for (path, failed) in files {
            let text = match self.store.get(&path) {
                Some(buffer) => Some(buffer.text().to_string()),
                None if failed.is_empty() => None,
                None => std::fs::read_to_string(&path).ok(),
            };
            let items = failed
                .iter()
                .map(|f| Item {
                    range: None,
                    diagnostic: test_diagnostic(text.as_deref(), f),
                })
                .collect();
            self.diagnostics.publish(&path, "test", None, items);
            self.show_diagnostics(&path, cx);
        }
        cx.notify();
    }

    /// Replaces the first `old` in the active file with `new`, as if typed. For automation.
    pub fn replace(
        &mut self,
        old: &str,
        new: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let path = self.active_path().ok_or("no file is open")?.to_path_buf();
        let buffer = self.store.get(&path).ok_or("no buffer")?;
        let text = buffer.text().to_string();
        let at = text
            .find(old)
            .ok_or_else(|| format!("{old:?} is not in the file"))?;
        let edit = Edit {
            range: at..at + old.len(),
            text: new.to_string(),
        };
        let applied = self
            .store
            .edit(&path, buffer.version(), vec![edit], Origin::Agent)
            .map_err(|e| format!("{e:?}"))?;
        self.apply(&path, &applied, window, cx);
        Ok(())
    }

    pub fn problems(&mut self) -> Vec<Problem> {
        self.diagnostics.problems(&self.store).to_vec()
    }

    /// Opens `path` with the cursor at the server's position `at`.
    pub fn reveal(
        &mut self,
        path: PathBuf,
        at: lsp_types::Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.tabs.iter().position(|t| t.path == path) {
            Some(ix) => {
                self.activate(ix, window, cx);
                self.place_cursor(ix, Spot::Lsp(at), window, cx);
            }
            None => {
                self.reveal = Some((path.clone(), Spot::Lsp(at)));
                self.open(path, window, cx);
            }
        }
    }

    fn place_cursor(&self, ix: usize, at: Spot, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs[ix].state.update(cx, |state, cx| {
            let offset = match at {
                Spot::Lsp(at) => position::from_lsp(state.text(), at),
                Spot::Line { line, off } => vim::line_offset(state.text(), line, off),
            };
            let shown = state.text().offset_to_position(offset);
            state.set_cursor_position(shown, window, cx);
        });
    }

    /// Opens `path` in a tab, or focuses its tab when it is open or opening. Tabs and buffers
    /// are keyed by the file a symlink points at, so a link to an open file focuses its tab.
    pub fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_with(path, OpenFocus::Editor, window, cx);
    }

    pub fn open_with(
        &mut self,
        path: PathBuf,
        focus: OpenFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.behind = (focus == OpenFocus::Stay).then(|| path.clone());
        self.perf.open_started = Some((path.clone(), Instant::now()));
        self.perf.open_ms = None;
        if let Some(ix) = self.tabs.iter().position(|t| t.path == path) {
            self.activate(ix, window, cx);
            return;
        }
        if self.opening.contains(&path) {
            return;
        }
        self.opening.push(path.clone());
        let read = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                let key = disk::key(&path).map_err(LoadError::Io)?;
                disk::read(&key).map(|loaded| (key, loaded))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let loaded = read.await;
            let _ = this.update_in(cx, |pane, window, cx| pane.opened(path, loaded, window, cx));
        })
        .detach();
    }

    fn opened(
        &mut self,
        asked: PathBuf,
        loaded: Result<(PathBuf, disk::Loaded), LoadError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.opening.retain(|p| *p != asked);
        let title = asked
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (path, mut loaded) = match loaded {
            Ok(loaded) => loaded,
            Err(e) => {
                self.behind.take_if(|p| *p == asked);
                self.open_error = Some(format!("Cannot open {title}: {e}").into());
                cx.notify();
                return;
            }
        };
        self.open_error = None;
        if let Some(behind) = self.behind.as_mut().filter(|p| **p == asked) {
            *behind = path.clone();
        }
        if let Some((asked_perf, _)) = &mut self.perf.open_started
            && *asked_perf == asked
        {
            *asked_perf = path.clone();
        }
        if let Some(ix) = self.tabs.iter().position(|t| t.path == path) {
            self.activate(ix, window, cx);
            return;
        }
        if let Some(watch) = &self.watch {
            watch.cover(&path);
        }
        let language = languages::for_path(&path);
        let text = loaded.text.clone();
        let locked = self
            .root
            .as_deref()
            .is_some_and(|root| read_only::outside_project(root, &path));
        if locked {
            loaded.read_only = true;
            self.locked.insert(path.clone());
        }
        self.store.open(&path, loaded);
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(language)
                .default_value(text);
            state.set_readonly(locked, cx);
            apply_prefs(&mut state, &Prefs::get(cx).editor.clone(), window, cx);
            state
        });
        let pane = cx.entity().downgrade();
        state.update(cx, |state, _| {
            let lsp = state.lsp_mut();
            lsp.hover_provider = Some(Rc::new(hover::Hover {
                pane: pane.clone(),
                path: path.clone(),
            }));
            lsp.completion_provider = Some(Rc::new(completion::Completion {
                pane: pane.clone(),
                path: path.clone(),
            }));
            lsp.definition_provider = Some(Rc::new(goto::Definition {
                pane: pane.clone(),
                path: path.clone(),
            }));
            lsp.show_document = Some(goto::show_document(pane));
        });
        let edits = cx.subscribe(&state, {
            let path = path.clone();
            move |pane: &mut EditorPane, _, event: &InputEditsEvent, cx| {
                for (edit, after) in event.edits() {
                    let change = Change {
                        start: edit.start_byte,
                        old_end: edit.old_end_byte,
                        new_end: edit.new_end_byte,
                    };
                    let observed = pane.store.observe(&path, change, after);
                    if let Some(Observed::Typed(v) | Observed::Resynced(v)) = observed {
                        if pane.perf.typed.len() == 64 {
                            pane.perf.typed.pop_front();
                        }
                        pane.perf.typed.push_back((v, Instant::now()));
                    }
                    let reported = Reported {
                        start: edit.start_byte,
                        old_end: edit.old_end_byte,
                        new_end: edit.new_end_byte,
                    };
                    pane.outbox.queue(&path, observed, reported, after);
                }
                pane.flush(&path);
                pane.show_diagnostics(&path, cx);
                pane.reanchor_completion(&path, cx);
                cx.notify();
            }
        });
        // Only Elixir and Erlang code runs on the node, so only it can be traced.
        let traceable = matches!(languages::for_path(&path), "elixir" | "erlang");
        let trace_marks = traceable.then(|| {
            let gutter = Rc::new(crate::trace_view::Gutter {
                marks: self.trace_marks.clone(),
                path: path.clone(),
            });
            state.update(cx, |state, cx| {
                state.create_line_decorations_collection(gutter, cx)
            })
        });
        self.tabs.push(Tab {
            path: path.clone(),
            title: title.into(),
            state,
            _edits: edits,
            _trace_marks: trace_marks,
        });
        self.open_to_server(&path);
        self.show_diagnostics(&path, cx);
        self.activate(self.tabs.len() - 1, window, cx);
        if let Some((_, at)) = self
            .reveal
            .take_if(|(wanted, _)| *wanted == asked || *wanted == path)
        {
            self.place_cursor(self.tabs.len() - 1, at, window, cx);
        }
        // The file may have changed after the read and before the buffer existed to notice.
        self.check_disk(path, window, cx);
    }

    /// Shows file tab `ix`, in place of a diagram if one is shown.
    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.diagram(cx).is_some()
            && let Some((diagrams, _)) = &self.diagrams
        {
            diagrams.update(cx, |d, cx| d.show(None, cx));
        }
        self.select(ix, window, cx);
    }

    /// Makes file tab `ix` the active file. A diagram that is shown stays in front.
    fn select(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.active != Some(ix) {
            self.open_error = None;
            self.vim_switching_file(&self.tabs[ix].path.clone(), cx);
        }
        self.active = Some(ix);
        let stay = self.behind.take().is_some_and(|p| p == self.tabs[ix].path);
        if !stay && self.diagram(cx).is_none() {
            self.tabs[ix]
                .state
                .update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    /// Closes the tab showing `path`, dropping its buffer and any unsaved edits, and shows
    /// the tab that took its place.
    pub fn close(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.tabs.iter().position(|t| t.path == path) else {
            return;
        };
        let was_active = self.active == Some(ix);
        self.tabs.remove(ix);
        if let Some(route) = self.route(path) {
            route.handle.close(file_uri(path));
        }
        self.store.close(path);
        self.locked.remove(path);
        self.closing.remove(path);
        self.active = match self.active {
            Some(a) if a > ix => Some(a - 1),
            Some(a) if a == ix => None,
            a => a,
        };
        if was_active {
            self.completion = None;
            self.open_error = None;
            if !self.tabs.is_empty() {
                self.select(ix.min(self.tabs.len() - 1), window, cx);
            }
        }
        cx.notify();
    }

    /// An open file at or under `path` that has unsaved edits.
    pub fn unsaved_under(&self, path: &Path) -> Option<PathBuf> {
        self.tabs
            .iter()
            .map(|t| &t.path)
            .find(|p| p.starts_with(path) && self.store.get(p).is_some_and(|b| b.is_dirty()))
            .cloned()
    }

    /// The file or folder `old` was renamed to `new`, or is gone when there is none. Tabs
    /// showing it or files under it close, and reopen at their new paths after a rename.
    pub fn path_moved(
        &mut self,
        old: &Path,
        new: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active_path().map(Path::to_path_buf);
        let mut under: Vec<PathBuf> = self
            .tabs
            .iter()
            .map(|t| t.path.clone())
            .filter(|p| p.starts_with(old))
            .collect();
        for path in &under {
            self.close(path, window, cx);
        }
        let Some(new) = new else {
            return;
        };
        // The tab that was active opens last, so it ends up in front.
        under.sort_by_key(|p| Some(p) == active.as_ref());
        for path in under {
            let moved = match path.strip_prefix(old) {
                Ok(rest) if rest.as_os_str().is_empty() => new.to_path_buf(),
                Ok(rest) => new.join(rest),
                Err(_) => continue,
            };
            self.open(moved, window, cx);
        }
    }

    /// Closes the active tab, as Cmd-W does.
    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((shown, _)) = self.diagram(cx)
            && let Some((diagrams, _)) = &self.diagrams
        {
            diagrams.update(cx, |d, cx| d.close(shown, cx));
        } else if let Some(ix) = self.active {
            self.request_close(ix, window, cx);
        }
    }

    /// Closes tab `ix`, first asking whether to save it when it has unsaved edits.
    fn request_close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.tabs.get(ix).map(|t| t.path.clone()) else {
            return;
        };
        if !self.store.get(&path).is_some_and(|b| b.is_dirty()) {
            self.close(&path, window, cx);
            return;
        }
        self.activate(ix, window, cx);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Do you want to save the changes you made to {name}?"),
            Some("Your changes will be lost if you don't save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            let _ = this.update_in(cx, |pane, window, cx| match answer {
                0 => pane.save_and_close(path, window, cx),
                1 => pane.close(&path, window, cx),
                _ => {}
            });
        })
        .detach();
    }

    /// Saves `path` and closes its tab once the save lands. A failed save leaves it open.
    pub(super) fn save_and_close(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.closing.insert(path.clone());
        self.save_path(path, window, cx);
    }

    /// Applies edits the store accepted to the editor showing `path`.
    fn apply(
        &mut self,
        path: &Path,
        applied: &Applied,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let locked = self.locked.contains(path);
        if let Some(tab) = self.tabs.iter().find(|t| t.path == path) {
            tab.state.update(cx, |state, cx| {
                // A read-only editor ignores edits, even the store's own.
                state.set_readonly(false, cx);
                lsp_edits::apply(state, &applied.edits, window, cx);
                state.set_readonly(locked, cx);
            });
        }
        cx.notify();
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active_path().map(Path::to_path_buf) {
            self.save_path(path, window, cx);
        }
    }

    /// Formats within [`FORMAT_LIMIT`], then writes the buffer off the UI thread. A format
    /// that comes back after the user typed is stale, and the save goes ahead without it. A
    /// save without formatting says why.
    fn save_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.store.get(&path) else {
            return;
        };
        if self.locked.contains(&path) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            self.show_notice(
                format!("{name} is outside the project, so it opened read-only"),
                cx,
            );
            return;
        }
        let version = buffer.version();
        let format = (!buffer.is_saving())
            .then(|| self.format(&path, version, buffer.text().clone(), cx))
            .flatten();
        let Some((server, format)) = format else {
            self.write(path, window, cx);
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let formatted = format.await;
            let _ = this.update_in(cx, |pane, window, cx| {
                let skipped = match formatted {
                    Ok(edits) => match pane.store.edit(&path, version, edits, Origin::Format) {
                        Ok(applied) => {
                            pane.apply(&path, &applied, window, cx);
                            None
                        }
                        Err(EditError::Stale { .. }) => Some(format::Skipped::Moved),
                        Err(_) => Some(format::Skipped::Refused),
                    },
                    Err(skipped) => Some(skipped),
                };
                if let Some(skipped) = skipped {
                    pane.show_notice(skipped.notice(server), cx);
                }
                pane.write(path, window, cx);
            });
        })
        .detach();
    }

    /// Asks the file's server to format the text at `version`, when it formats at all, and
    /// names the server.
    fn format(
        &self,
        path: &Path,
        version: Version,
        text: Rope,
        cx: &mut Context<Self>,
    ) -> Option<(&'static str, FormatTask)> {
        let route = self.route(path)?;
        let formats = route
            .handle
            .capabilities()?
            .document_formatting_provider
            .is_some_and(|p| !matches!(p, OneOf::Left(false)));
        if !formats {
            return None;
        }
        let uri = file_uri(path);
        let params = DocumentFormattingParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
            options: FormattingOptions {
                tab_size: Prefs::get(cx).editor.tab_size as u32,
                insert_spaces: Prefs::get(cx).editor.insert_spaces,
                ..Default::default()
            },
            work_done_progress_params: Default::default(),
        };
        let answer = route
            .handle
            .request::<Formatting>(Some((uri, lsp_version(version))), params);
        debug_assert_eq!(Formatting::METHOD, "textDocument/formatting");
        let limit = cx.background_executor().timer(FORMAT_LIMIT);
        let task = cx
            .background_executor()
            .spawn(async move { format::settle(&text, answer, limit).await });
        Some((route.kind.name(), task))
    }

    /// Shows `text` above the editor for a few seconds.
    pub fn show_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let shown = Instant::now();
        self.notice = Some((text.into(), shown));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_FOR).await;
            let _ = this.update(cx, |pane, cx| {
                if pane.notice.as_ref().is_some_and(|(_, at)| *at == shown) {
                    pane.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The short message about the last save, while it shows.
    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref().map(|(text, _)| text)
    }

    fn write(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(job) = self.store.begin_save(&path) else {
            return;
        };
        let version = job.version;
        let write = cx
            .background_executor()
            .spawn(async move { job.write().map_err(|e| e.to_string()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = write.await.map_err(|e| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("Cannot save {name}: {e}")
            });
            let saved = result.is_ok();
            let _ = this.update_in(cx, |pane, window, cx| {
                if saved {
                    if let Some(route) = pane.route(&path) {
                        route.handle.saved(file_uri(&path));
                    }
                    cx.emit(Saved {
                        path: path.clone(),
                        version,
                    });
                }
                if pane.store.finish_save(&path, result) {
                    pane.save_path(path.clone(), window, cx);
                } else if !saved {
                    pane.closing.remove(&path);
                } else if pane.closing.contains(&path)
                    && pane.store.get(&path).is_some_and(|b| !b.is_dirty())
                {
                    pane.close(&path, window, cx);
                    return;
                }
                pane.check_disk(path, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Reads `path` off the UI thread and applies what the store decides: reload a clean
    /// buffer, raise the banner for a dirty one, or ignore the shell's own write.
    pub fn check_disk(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.store.get(&path) else {
            return;
        };
        if let Some(again) = self.checking.get_mut(&path) {
            *again = true;
            return;
        }
        self.checking.insert(path.clone(), false);
        let (version, generation, snapshot) =
            (buffer.version(), buffer.generation(), buffer.text().clone());
        let read = cx.background_executor().spawn({
            let path = path.clone();
            async move { disk::read_against(&path, version, generation, &snapshot) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |pane, window, cx| {
                let mut again = pane.checking.remove(&path).unwrap_or(false);
                match read {
                    Ok(Some(mut read)) => {
                        read.loaded.read_only |= pane.locked.contains(&path);
                        match pane.store.disk_changed(&path, read) {
                            DiskOutcome::Reloaded(applied) => {
                                pane.apply(&path, &applied, window, cx)
                            }
                            DiskOutcome::Stale => again = true,
                            DiskOutcome::Conflict => cx.notify(),
                            DiskOutcome::Unchanged
                            | DiskOutcome::Deferred
                            | DiskOutcome::NotOpen => {}
                        }
                    }
                    // A deleted file keeps its buffer; the next save writes it again.
                    Ok(None) => {}
                    // A file that grew past the limit or stopped being UTF-8 keeps its buffer,
                    // and the next save refuses to write over it.
                    Err(e) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        pane.store
                            .reload_failed(&path, format!("Cannot reload {name}: {e}"));
                        cx.notify();
                    }
                }
                if again {
                    pane.check_disk(path, window, cx);
                }
            });
        })
        .detach();
    }

    pub fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.active_path().map(Path::to_path_buf) {
            self.store.keep_mine(&path);
            cx.notify();
        }
    }

    pub fn take_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.active_path().map(Path::to_path_buf)
            && let Some(applied) = self.store.take_disk(&path)
        {
            self.apply(&path, &applied, window, cx);
        }
    }

    fn region(&self, name: &'static str) -> gpui::Canvas<()> {
        let regions = self.regions.clone();
        canvas(
            move |bounds, _, _| {
                regions.borrow_mut().insert(name, bounds);
            },
            |_, _, _, _| {},
        )
    }

    fn tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let shown = self.diagram(cx).map(|(i, _)| i);
        let tab = |id: gpui::ElementId, active: bool| {
            div()
                .id(id)
                .group("tab")
                .flex()
                .items_center()
                .gap_1()
                .px_3()
                .text_sm()
                .border_r_1()
                .border_color(theme.border)
                .when(active, |d| {
                    d.bg(theme.tab_active)
                        .text_color(theme.tab_active_foreground)
                })
                .when(!active, |d| d.text_color(theme.tab_foreground))
        };
        let files: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, file)| {
                let active = self.active == Some(ix) && shown.is_none();
                let buffer = self.store.get(&file.path);
                let dirty = buffer.is_some_and(|b| b.is_dirty());
                let read_only = buffer.is_some_and(|b| b.is_read_only());
                let close = cx.listener(move |pane, _: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    pane.request_close(ix, window, cx);
                });
                tab(("tab", ix).into(), active)
                    .child(file.title.clone())
                    .when(read_only, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("read-only"),
                        )
                    })
                    .child(self.close_button(
                        ("close-tab", ix).into(),
                        active,
                        dirty,
                        Box::new(close),
                        cx,
                    ))
                    .on_click(cx.listener(move |pane, _, window, cx| pane.activate(ix, window, cx)))
            })
            .collect();
        let titles: Vec<SharedString> = match &self.diagrams {
            Some((diagrams, _)) => diagrams.read(cx).titles().map(Into::into).collect(),
            None => vec![],
        };
        let diagrams: Vec<_> = titles
            .into_iter()
            .enumerate()
            .map(|(ix, title)| {
                let active = shown == Some(ix);
                let close = cx.listener(move |pane, _: &gpui::ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some((diagrams, _)) = &pane.diagrams {
                        diagrams.update(cx, |d, cx| d.close(ix, cx));
                    }
                });
                tab(("diagram-tab", ix).into(), active)
                    .child(title)
                    .child(self.close_button(
                        ("diagram-close", ix).into(),
                        active,
                        false,
                        Box::new(close),
                        cx,
                    ))
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        if let Some((diagrams, _)) = &pane.diagrams {
                            diagrams.update(cx, |d, cx| d.show(Some(ix), cx));
                        }
                    }))
            })
            .collect();
        div()
            .flex()
            .h(px(30.))
            .flex_shrink_0()
            .bg(theme.tab_bar)
            .border_b_1()
            .border_color(theme.border)
            .children(files)
            .children(diagrams)
    }

    /// A tab's close button. A tab with unsaved edits shows a dot in its place until hovered;
    /// other tabs show it while active or hovered.
    fn close_button(
        &self,
        id: gpui::ElementId,
        active: bool,
        dirty: bool,
        close: Box<OnClose>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let close = div()
            .id(id)
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .hover(|s| s.bg(theme.secondary_hover))
            .when(dirty || !active, |d| d.invisible())
            .group_hover("tab", |s| s.visible())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(close)
            .when(active, |d| {
                d.child(self.region("tab_close").absolute().size_full())
            })
            .child("×");
        let dot = div()
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .when(!dirty, |d| d.invisible())
            .group_hover("tab", |s| s.invisible())
            .child("●");
        div()
            .relative()
            .size(px(16.))
            .text_color(theme.muted_foreground)
            .child(dot)
            .child(close)
    }

    fn banner(&self, path: &Path, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.store.get(path)?.conflict()?;
        let theme = cx.theme();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .flex_shrink_0()
                .bg(theme.warning)
                .text_color(theme.warning_foreground)
                .text_sm()
                .child(format!(
                    "{name} changed on disk, and you have unsaved edits."
                ))
                .child(
                    div()
                        .relative()
                        .child(self.region("keep_mine").absolute().size_full())
                        .child(
                            Button::new("keep-mine")
                                .label("Keep mine")
                                .xsmall()
                                .on_click(cx.listener(|pane, _, _, cx| pane.keep_mine(cx))),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .child(self.region("take_disk").absolute().size_full())
                        .child(
                            Button::new("take-disk")
                                .label("Take disk")
                                .xsmall()
                                .primary()
                                .on_click(
                                    cx.listener(|pane, _, window, cx| pane.take_disk(window, cx)),
                                ),
                        ),
                ),
        )
    }
}

impl Render for EditorPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let diagram = self.diagram(cx).map(|(_, view)| view);
        let any_diagram = self
            .diagrams
            .as_ref()
            .is_some_and(|(d, _)| d.read(cx).titles().next().is_some());
        if let Some(view) = diagram {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.tab_bar(cx))
                .child(
                    div().flex_1().min_h_0().relative().child(view).child(
                        self.region("diagram")
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    ),
                );
        }
        let active = self
            .active
            .map(|ix| (self.tabs[ix].path.clone(), self.tabs[ix].state.clone()));
        let banner = active.as_ref().and_then(|(path, _)| self.banner(path, cx));
        let message = self.message().map(|m| {
            div()
                .px_3()
                .py_1()
                .text_sm()
                .bg(cx.theme().danger)
                .text_color(cx.theme().danger_foreground)
                .child(m)
        });
        let notice = self.notice().map(|n| {
            div()
                .px_3()
                .py_1()
                .text_sm()
                .bg(cx.theme().secondary)
                .text_color(cx.theme().muted_foreground)
                .child(n.clone())
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(!self.tabs.is_empty() || any_diagram, |d| {
                d.child(self.tab_bar(cx))
            })
            .children(message)
            .children(notice)
            .children(banner)
            .children(active.map(|(path, state)| {
                // The element sets the state's read-only flag on every paint, so the lock
                // set when the file opened lasts only if the element carries it too.
                let locked = self.locked.contains(&path);
                let vim_on = self.vim.is_some();
                let pane = entity.clone();
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .capture_any_mouse_down(go_to_definition_on_first_click(state.clone()))
                    .capture_any_mouse_down(trace_on_gutter_click(
                        state.clone(),
                        path.clone(),
                        self.on_gutter.clone(),
                    ))
                    .when(vim_on, |d| {
                        d.on_mouse_up(
                            gpui::MouseButton::Left,
                            cx.listener(|pane, _, _, cx| pane.vim_cursor_moved(cx)),
                        )
                    })
                    .child(Editor::new(&state).readonly(locked).h_full())
                    .when(vim_on, |d| {
                        d.child(
                            canvas(
                                |_, _, _| {},
                                move |_, _, window, cx| pane.read(cx).paint_vim_cursor(window, cx),
                            )
                            .absolute()
                            .size_full(),
                        )
                    })
            }))
            .children(self.vim.as_ref().map(|layer| {
                // The engine's status names the mode too; the bar shows the mode itself.
                let raw = layer.status();
                let one_shot = raw.starts_with("-- (insert)");
                let status = Some(raw).filter(|s| !s.starts_with("--"));
                let recording = layer.recording().map(|r| format!("recording @{r}"));
                let mode = match layer.mode() {
                    beamarium_vim::Mode::Normal if one_shot => "(INSERT)",
                    beamarium_vim::Mode::Normal => "NORMAL",
                    beamarium_vim::Mode::Insert => "INSERT",
                    beamarium_vim::Mode::Replace => "REPLACE",
                    beamarium_vim::Mode::Visual => "VISUAL",
                    beamarium_vim::Mode::VisualLine => "V-LINE",
                    beamarium_vim::Mode::VisualBlock => "V-BLOCK",
                };
                div()
                    .flex_shrink_0()
                    .flex()
                    .gap_3()
                    .px_3()
                    .py_0p5()
                    .text_xs()
                    .font_family(cx.theme().mono_font_family.clone())
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().secondary)
                    .text_color(cx.theme().muted_foreground)
                    .child(div().text_color(cx.theme().foreground).child(mode))
                    .children(status)
                    .children(
                        recording.map(|r| div().ml_auto().text_color(cx.theme().warning).child(r)),
                    )
            }))
            .child(
                // Painted after the editor in the same frame, so it times what the user sees.
                canvas(
                    |_, _, _| {},
                    move |_, _, _, cx| {
                        entity.update(cx, |pane, cx| {
                            let now = Instant::now();
                            let ms = |from: Instant| (now - from).as_secs_f64() * 1000.0;
                            if let Some((posted, began)) = pane.perf.key_sent.take() {
                                pane.perf.record_key(ms(posted), ms(began));
                            }
                            if let Some((received, before)) = pane.perf.diagnostics_received.take()
                            {
                                Perf::sample(&mut pane.perf.diagnostics_ms, before + ms(received));
                            }
                            let menu_open = pane
                                .active_state()
                                .is_some_and(|state| state.read(cx).completion_menu_state().open);
                            if menu_open && let Some((asked, server)) = pane.perf.completion.take()
                            {
                                let total = ms(asked);
                                Perf::sample(&mut pane.perf.completion_ms, total);
                                if let Some(server) = server {
                                    let server = server.as_secs_f64() * 1000.0;
                                    Perf::sample(&mut pane.perf.completion_server_ms, server);
                                    Perf::sample(
                                        &mut pane.perf.completion_added_ms,
                                        total - server,
                                    );
                                }
                            }
                            if let Some((path, started)) = &pane.perf.open_started
                                && pane.active_path() == Some(path.as_path())
                            {
                                pane.perf.open_ms = Some((now - *started).as_secs_f64() * 1000.0);
                                pane.perf.open_started = None;
                            }
                        })
                    },
                )
                .absolute()
                .size_0(),
            )
    }
}

/// A click in the gutter's marker column traces the function at that line, or ends its
/// trace. Other clicks go on to the editor.
fn trace_on_gutter_click(
    state: Entity<EditorState>,
    path: PathBuf,
    on_gutter: Option<OnGutter>,
) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
    move |event, window, cx| {
        let Some(on_gutter) = on_gutter.as_ref() else {
            return;
        };
        if event.button != gpui::MouseButton::Left {
            return;
        }
        let hit = state.read(cx).hit_test(event.position);
        if let Some(gpui_component::input::InputHit {
            area:
                gpui_component::input::InputHitArea::Gutter {
                    column: Some(gpui_component::input::GutterColumn::Icons),
                    ..
                },
            row: Some(row),
            spacer: false,
            ..
        }) = hit
        {
            on_gutter(path.clone(), row as u32 + 1, window, cx);
            cx.stop_propagation();
        }
    }
}

/// The editor goes to a definition on Cmd-click only when the pointer already rested on the
/// symbol with Cmd held, which asked the server ahead of the click. A first Cmd-click without
/// that only moves the caret, so this asks for the definition at the caret it moved to.
fn go_to_definition_on_first_click(
    state: Entity<EditorState>,
) -> impl Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App) + 'static {
    move |event, window, cx| {
        let cmd = event.modifiers.platform
            && !event.modifiers.alt
            && !event.modifiers.shift
            && !event.modifiers.control;
        if event.button != gpui::MouseButton::Left || event.click_count != 1 || !cmd {
            return;
        }
        let before = state.read(cx).selected_range();
        let state = state.clone();
        window.defer(cx, move |window, cx| {
            let after = state.read(cx).selected_range();
            // A click the editor took as go to definition leaves the caret where it was.
            if after != before && after.is_empty() {
                window.dispatch_action(Box::new(GoToDefinition), cx);
            }
        });
    }
}

/// A compiler message as the editor and the Problems tab take it: from line and column 1 to
/// the server's 0, one character wide, or the start of the line when it has no column.
fn build_diagnostic(d: &beamarium_protocol::BuildDiagnostic) -> lsp_types::Diagnostic {
    use beamarium_protocol::Severity;
    let line = d.line.unwrap_or(1).saturating_sub(1);
    let character = d.column.unwrap_or(1).saturating_sub(1);
    lsp_types::Diagnostic {
        range: lsp_types::Range {
            start: lsp_types::Position { line, character },
            end: lsp_types::Position {
                line,
                character: character + 1,
            },
        },
        severity: Some(match d.severity {
            Severity::Error => lsp_types::DiagnosticSeverity::ERROR,
            Severity::Warning => lsp_types::DiagnosticSeverity::WARNING,
            Severity::Info => lsp_types::DiagnosticSeverity::INFORMATION,
        }),
        source: Some("build".into()),
        message: d.message.clone(),
        ..Default::default()
    }
}

/// A failed test as the editor and the Problems tab take it: the line's code, without its
/// indent, or the start of the line when the text is not at hand.
fn test_diagnostic(text: Option<&str>, failed: &crate::test_runs::Failed) -> lsp_types::Diagnostic {
    let line = failed.line.saturating_sub(1);
    let code = text
        .and_then(|t| t.lines().nth(line as usize))
        .unwrap_or("");
    let units = |s: &str| s.encode_utf16().count() as u32;
    let start = units(code) - units(code.trim_start());
    let end = units(code.trim_end()).max(start);
    lsp_types::Diagnostic {
        range: lsp_types::Range {
            start: lsp_types::Position {
                line,
                character: start,
            },
            end: lsp_types::Position {
                line,
                character: end,
            },
        },
        severity: Some(lsp_types::DiagnosticSeverity::ERROR),
        source: Some("test".into()),
        message: failed.message.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_test_marks_its_line_without_the_indent() {
        let failed = crate::test_runs::Failed {
            file: "test/a_test.exs".into(),
            line: 2,
            message: "test adds: Assertion with == failed".into(),
        };
        let d = test_diagnostic(
            Some("test \"adds\" do\n    assert 1 + 1 == 3  \nend\n"),
            &failed,
        );
        assert_eq!(d.range.start, lsp_types::Position::new(1, 4));
        assert_eq!(d.range.end, lsp_types::Position::new(1, 21));
        assert_eq!(d.severity, Some(lsp_types::DiagnosticSeverity::ERROR));
        assert_eq!(d.message, failed.message);
        let unread = test_diagnostic(None, &failed);
        assert_eq!(unread.range.start, lsp_types::Position::new(1, 0));
    }

    #[test]
    fn a_language_reset_forgets_timings_still_in_flight() {
        let mut perf = Perf::default();
        let now = Instant::now();
        perf.typed.push_back((3, now));
        perf.diagnostics_received = Some((now, 1.0));
        perf.completion = Some((now, None));
        perf.diagnostics_ms.push_back(1.0);
        perf.clear_language();
        assert!(perf.typed.is_empty());
        assert!(perf.diagnostics_received.is_none());
        assert!(perf.completion.is_none());
        assert!(perf.diagnostics_ms.is_empty());
    }

    #[test]
    fn server_ranges_become_editor_character_columns() {
        let text = Rope::from_str("a😀bc\nx");
        let range = lsp_types::Range::new(
            lsp_types::Position::new(0, 3),
            lsp_types::Position::new(0, 4),
        );
        assert_eq!(
            to_editor(&text, range),
            lsp_types::Range::new(
                lsp_types::Position::new(0, 2),
                lsp_types::Position::new(0, 3)
            )
        );
    }
}
