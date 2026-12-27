//! The runtime panel: the project node's status, Start, Attach, and Stop, the process list,
//! and one process in detail.
//!
//! `Runtime` is the panel's model and holds no GPUI state. It decides which replies still
//! apply: a reply counts only if it answers the latest request of its kind and names the node
//! that is up now, so nothing from before a restart is ever shown.

mod detail;
pub mod diagram_tabs;
mod procs;

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use beamarium_app::core_client::{CoreClient, NodeState, ProcInfo, ProcRow, ProcSort};
use beamarium_protocol::{ProcAction, Severity, ToCore, ToShell};
use gpui::{
    App, AppContext as _, Bounds, Context, Div, ElementId, Entity, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled as _,
    Window, canvas, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, Sizable as _};

/// How many processes the list asks for.
pub const LIMIT: u32 = 100;
/// How often a shown list is refreshed.
const REFRESH: Duration = Duration::from_secs(2);
/// A request with no reply after this long is given up, so refreshing resumes.
const GIVE_UP: Duration = Duration::from_secs(10);
const TICK: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    pub node: String,
    pub sort: ProcSort,
    pub total: u64,
    pub rows: Vec<ProcRow>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detail {
    pub pid: String,
    pub info: Option<Box<ProcInfo>>,
    pub error: Option<String>,
}

/// A request the model wants sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Procs {
        node: String,
        sort: ProcSort,
    },
    Detail {
        node: String,
        pid: String,
    },
    Act {
        node: String,
        pid: String,
        action: ProcAction,
    },
}

/// What the last action on the selected process did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub pid: String,
    pub text: String,
    pub failed: bool,
}

#[derive(Debug, Clone, Copy)]
struct Pending {
    id: u64,
    sent: Instant,
}

/// What a reply did, for the perf counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    Ignored,
    /// A list was shown; `sent` is when its request left.
    List {
        sent: Instant,
    },
    Detail,
    /// An action finished, so the list and the detail are asked for again.
    Acted(Vec<Ask>),
}

#[derive(Debug)]
pub struct Runtime {
    pub project: Option<PathBuf>,
    /// `None` until the core reports the project's node.
    pub state: Option<NodeState>,
    pub core_connected: bool,
    /// Whether the connected core has reported the node yet. Until it has, `state` is the
    /// previous core's word and nothing is asked.
    reported: bool,
    pub sort: ProcSort,
    pub list: Option<List>,
    pub selected: Option<String>,
    pub detail: Option<Detail>,
    procs_pending: Option<Pending>,
    detail_pending: Option<Pending>,
    last_list: Option<Instant>,
    /// The action in flight, with the process it acts on.
    pub acting: Option<(String, ProcAction)>,
    act_pending: Option<Pending>,
    /// The process whose kill waits for a second press.
    pub arming: Option<String>,
    pub outcome: Option<Outcome>,
}

impl Default for Runtime {
    fn default() -> Self {
        Runtime {
            project: None,
            state: None,
            core_connected: false,
            reported: false,
            sort: ProcSort::Memory,
            list: None,
            selected: None,
            detail: None,
            procs_pending: None,
            detail_pending: None,
            last_list: None,
            acting: None,
            act_pending: None,
            arming: None,
            outcome: None,
        }
    }
}

fn node_name(state: &NodeState) -> Option<&str> {
    match state {
        NodeState::Stopped | NodeState::Building | NodeState::BuildFailed { .. } => None,
        NodeState::Stopping { node }
        | NodeState::Booting { node, .. }
        | NodeState::Up { node, .. }
        | NodeState::Lost { node, .. }
        | NodeState::Exited { node, .. }
        | NodeState::Refused { node, .. } => Some(node),
    }
}

impl Runtime {
    /// The node that is up, the only one a request may go to.
    pub fn up_node(&self) -> Option<&str> {
        match &self.state {
            Some(NodeState::Up { node, .. }) if self.core_connected && self.reported => Some(node),
            _ => None,
        }
    }

    /// The state the connected core reported, or `None` while it is unknown.
    pub fn known_state(&self) -> Option<&NodeState> {
        self.state
            .as_ref()
            .filter(|_| self.core_connected && self.reported)
    }

    pub fn set_project(&mut self, project: Option<PathBuf>) {
        if self.project != project {
            *self = Runtime {
                project,
                core_connected: self.core_connected,
                sort: self.sort,
                ..Runtime::default()
            };
        }
    }

    /// A core that went away answers nothing it was asked. The last state stays, unshown, so
    /// the next core's report of the same node keeps the list and the selection.
    pub fn core_status(&mut self, connected: bool) {
        self.core_connected = connected;
        self.reported = false;
        self.procs_pending = None;
        self.detail_pending = None;
        self.act_pending = None;
        self.acting = None;
    }

    pub fn node(&mut self, project: &PathBuf, state: NodeState, now: Instant) -> Vec<Ask> {
        if self.project.as_ref() != Some(project) {
            return vec![];
        }
        let same_node = self.state.as_ref().and_then(node_name) == node_name(&state);
        let ended = matches!(
            state,
            NodeState::Stopped
                | NodeState::Building
                | NodeState::BuildFailed { .. }
                | NodeState::Stopping { .. }
                | NodeState::Exited { .. }
                | NodeState::Refused { .. }
        );
        if !same_node || ended {
            self.list = None;
            self.selected = None;
            self.detail = None;
            self.last_list = None;
            self.arming = None;
            self.outcome = None;
        }
        self.procs_pending = None;
        self.detail_pending = None;
        self.act_pending = None;
        self.acting = None;
        self.state = Some(state);
        self.reported = true;
        self.asks(now, true)
    }

    /// The requests due now. `force` asks even if the list is fresh.
    fn asks(&mut self, now: Instant, force: bool) -> Vec<Ask> {
        let Some(node) = self.up_node().map(str::to_string) else {
            return vec![];
        };
        let mut asks = vec![];
        let due = force || self.last_list.is_none_or(|at| now - at >= REFRESH);
        if due && self.procs_pending.is_none() {
            asks.push(Ask::Procs {
                node: node.clone(),
                sort: self.sort,
            });
        }
        if due
            && self.detail_pending.is_none()
            && let Some(pid) = self.selected.clone()
        {
            asks.push(Ask::Detail { node, pid });
        }
        asks
    }

    /// Records that `ask` went out as request `id`.
    pub fn sent(&mut self, ask: &Ask, id: u64, now: Instant) {
        let pending = Some(Pending { id, sent: now });
        match ask {
            Ask::Procs { .. } => {
                self.procs_pending = pending;
                self.last_list = Some(now);
            }
            Ask::Detail { .. } => self.detail_pending = pending,
            Ask::Act { pid, action, .. } => {
                self.act_pending = pending;
                self.acting = Some((pid.clone(), *action));
            }
        }
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Ask> {
        for pending in [&mut self.procs_pending, &mut self.detail_pending] {
            if pending.is_some_and(|p| now - p.sent >= GIVE_UP) {
                *pending = None;
            }
        }
        if self.act_pending.is_some_and(|p| now - p.sent >= GIVE_UP) {
            self.act_pending = None;
            if let Some((pid, _)) = self.acting.take() {
                self.outcome = Some(Outcome {
                    pid,
                    text: "The node did not answer within 10 s.".into(),
                    failed: true,
                });
            }
        }
        self.asks(now, false)
    }

    /// Asks for `action` on the selected process. A kill that needs confirming only arms on
    /// the first press, and goes out on the second.
    pub fn act(&mut self, action: ProcAction) -> Vec<Ask> {
        let (Some(node), Some(detail)) = (self.up_node().map(str::to_string), &self.detail) else {
            return vec![];
        };
        let Some(info) = &detail.info else {
            return vec![];
        };
        if self.acting.is_some() || !info.actions.contains(&action) {
            return vec![];
        }
        let pid = info.pid.clone();
        if action == ProcAction::Kill
            && info.confirm.is_some()
            && self.arming.as_ref() != Some(&pid)
        {
            self.arming = Some(pid);
            return vec![];
        }
        self.arming = None;
        self.outcome = None;
        vec![Ask::Act { node, pid, action }]
    }

    pub fn disarm(&mut self) {
        self.arming = None;
    }

    pub fn refresh(&mut self, now: Instant) -> Vec<Ask> {
        self.procs_pending = None;
        self.asks(now, true)
            .into_iter()
            .filter(|a| matches!(a, Ask::Procs { .. }))
            .collect()
    }

    pub fn set_sort(&mut self, sort: ProcSort, now: Instant) -> Vec<Ask> {
        self.sort = sort;
        self.refresh(now)
    }

    pub fn select(&mut self, pid: String) -> Vec<Ask> {
        let Some(node) = self.up_node().map(str::to_string) else {
            return vec![];
        };
        if self.selected.as_ref() != Some(&pid) {
            self.arming = None;
            self.outcome = None;
        }
        self.selected = Some(pid.clone());
        self.detail = None;
        self.detail_pending = None;
        vec![Ask::Detail { node, pid }]
    }

    pub fn reply(&mut self, msg: ToShell) -> Applied {
        match msg {
            ToShell::ProcList {
                id,
                project,
                node,
                sort,
                total,
                mut rows,
                error,
            } if self.answers(self.procs_pending, id, &project, &node) && sort == self.sort => {
                let sent = self.procs_pending.take().map(|p| p.sent);
                rows.truncate(LIMIT as usize);
                self.list = Some(List {
                    node,
                    sort,
                    total,
                    rows,
                    error,
                });
                sent.map_or(Applied::Ignored, |sent| Applied::List { sent })
            }
            ToShell::ProcView {
                id,
                project,
                node,
                pid,
                detail,
                error,
            } if self.answers(self.detail_pending, id, &project, &node)
                && self.selected.as_ref() == Some(&pid) =>
            {
                self.detail_pending = None;
                self.detail = Some(Detail {
                    pid,
                    info: detail,
                    error,
                });
                Applied::Detail
            }
            ToShell::ProcActed {
                id,
                project,
                node,
                pid,
                note,
                select,
                error,
                ..
            } if self.answers(self.act_pending, id, &project, &node) => {
                self.act_pending = None;
                self.acting = None;
                let shown = select.clone().unwrap_or(pid);
                self.outcome = Some(Outcome {
                    pid: shown.clone(),
                    failed: error.is_some(),
                    text: error.or(note).unwrap_or_default(),
                });
                if select.is_some() {
                    self.selected = Some(shown);
                    self.detail = None;
                }
                self.procs_pending = None;
                self.detail_pending = None;
                Applied::Acted(self.asks(Instant::now(), true))
            }
            _ => Applied::Ignored,
        }
    }

    fn answers(&self, pending: Option<Pending>, id: u64, project: &PathBuf, node: &str) -> bool {
        pending.is_some_and(|p| p.id == id)
            && self.project.as_ref() == Some(project)
            && self.up_node() == Some(node)
    }

    /// The status line.
    pub fn status_text(&self) -> String {
        if self.state.is_some() && !(self.core_connected && self.reported) {
            return "Node status unknown until the core reconnects".into();
        }
        if !self.core_connected {
            return "Waiting for the core".into();
        }
        match &self.state {
            None => "Checking the node".into(),
            Some(NodeState::Stopped) => "Node stopped".into(),
            Some(NodeState::Building) => "Building before the node starts".into(),
            Some(NodeState::BuildFailed { .. }) => "Build failed".into(),
            Some(NodeState::Stopping { .. }) => "Node stopping".into(),
            Some(NodeState::Booting { managed: true, .. }) => "Node starting".into(),
            Some(NodeState::Booting { node, .. }) => format!("Attaching to {node}"),
            Some(NodeState::Up { otp_release, .. }) => format!("Node up · OTP {otp_release}"),
            Some(NodeState::Lost { .. }) => "Node unreachable, reconnecting".into(),
            Some(NodeState::Exited {
                status: Some(status),
                ..
            }) => format!("Node exited with status {status}"),
            Some(NodeState::Exited { .. }) => "Node exited".into(),
            Some(NodeState::Refused { reason, .. }) => reason.clone(),
        }
    }

    /// How the status line reads: a failure, a fault that may pass, or neither.
    pub fn status_tone(&self) -> Tone {
        if !(self.core_connected && self.reported) {
            return Tone::Plain;
        }
        match &self.state {
            Some(
                NodeState::BuildFailed { .. }
                | NodeState::Exited { .. }
                | NodeState::Refused { .. },
            ) => Tone::Failed,
            Some(NodeState::Lost { .. }) => Tone::Warning,
            _ => Tone::Plain,
        }
    }

    /// The line under the status: which node, and whether Beamarium manages it.
    pub fn node_text(&self) -> Option<String> {
        let state = self.state.as_ref()?;
        if let NodeState::BuildFailed { diagnostics } = state {
            let errors = diagnostics
                .iter()
                .filter(|d| d.severity == Severity::Error)
                .count();
            return Some(match errors {
                1 => "1 error. The node starts once the project builds.".into(),
                n => format!("{n} errors. The node starts once the project builds."),
            });
        }
        let node = node_name(state).filter(|n| !n.is_empty())?;
        let managed = match state {
            NodeState::Booting { managed, .. }
            | NodeState::Up { managed, .. }
            | NodeState::Lost { managed, .. } => Some(*managed),
            _ => None,
        };
        Some(match managed {
            Some(true) => format!("{node} · managed"),
            Some(false) => format!("{node} · attached, hot-load off"),
            None => node.to_string(),
        })
    }

    pub fn buttons(&self) -> &'static [PanelButton] {
        match (&self.state, self.core_connected && self.reported) {
            (_, false) | (None, _) | (Some(NodeState::Stopping { .. }), _) => &[],
            (
                Some(
                    NodeState::Stopped
                    | NodeState::Exited { .. }
                    | NodeState::Refused { .. }
                    | NodeState::BuildFailed { .. },
                ),
                _,
            ) => &[PanelButton::Start, PanelButton::Attach],
            (
                Some(
                    NodeState::Building
                    | NodeState::Booting { managed: true, .. }
                    | NodeState::Up { managed: true, .. }
                    | NodeState::Lost { managed: true, .. },
                ),
                _,
            ) => &[PanelButton::Stop],
            (Some(_), _) => &[PanelButton::Detach],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Warning,
    Failed,
}

impl Tone {
    pub fn key(self) -> &'static str {
        match self {
            Tone::Plain => "plain",
            Tone::Warning => "warning",
            Tone::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelButton {
    Start,
    Attach,
    Stop,
    Detach,
}

impl PanelButton {
    pub fn key(self) -> &'static str {
        match self {
            PanelButton::Start => "start",
            PanelButton::Attach => "attach",
            PanelButton::Stop => "stop",
            PanelButton::Detach => "detach",
        }
    }

    fn label(self) -> &'static str {
        match self {
            PanelButton::Start => "Start",
            PanelButton::Attach => "Attach…",
            PanelButton::Stop => "Stop",
            PanelButton::Detach => "Detach",
        }
    }
}

/// Timings for the perf probe. `start_to_list` runs from the Start press to the first painted
/// list of the node it started; `refreshes` from each list request to its painted reply.
#[derive(Debug, Default)]
pub struct Perf {
    start_pressed: Option<Instant>,
    pub start_to_list: Option<Duration>,
    list_sent: Option<Instant>,
    pub refreshes: VecDeque<Duration>,
}

const KEEP_REFRESHES: usize = 100;

struct AttachForm {
    name: Entity<InputState>,
    cookie: Entity<InputState>,
}

pub type Regions = Rc<RefCell<BTreeMap<String, Bounds<Pixels>>>>;

pub struct RuntimePanel {
    pub model: Runtime,
    core: Arc<CoreClient>,
    attach: Option<AttachForm>,
    /// Painted bounds of the panel's buttons and process rows, for automation.
    pub regions: Regions,
    pub perf: Perf,
    /// The diagram tabs, which hold the cluster miniature this panel shows.
    pub diagrams: Option<Entity<diagram_tabs::DiagramTabs>>,
}

impl RuntimePanel {
    pub fn new(core: Arc<CoreClient>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let ticked = this.update(cx, |panel, cx| {
                    let asks = panel.model.tick(Instant::now());
                    panel.send(asks, cx);
                });
                if ticked.is_err() {
                    break;
                }
            }
        })
        .detach();
        RuntimePanel {
            model: Runtime::default(),
            core,
            attach: None,
            regions: Rc::default(),
            perf: Perf::default(),
            diagrams: None,
        }
    }

    fn send(&mut self, asks: Vec<Ask>, cx: &mut Context<Self>) {
        let Some(project) = self.model.project.clone() else {
            return;
        };
        for ask in asks {
            let id = self.core.request(|id| match &ask {
                Ask::Procs { node, sort } => ToCore::Procs {
                    id,
                    project: project.clone(),
                    node: node.clone(),
                    sort: *sort,
                    limit: LIMIT,
                },
                Ask::Detail { node, pid } => ToCore::ProcDetail {
                    id,
                    project: project.clone(),
                    node: node.clone(),
                    pid: pid.clone(),
                },
                Ask::Act { node, pid, action } => ToCore::ProcAct {
                    id,
                    project: project.clone(),
                    node: node.clone(),
                    pid: pid.clone(),
                    action: *action,
                },
            });
            self.model.sent(&ask, id, Instant::now());
        }
        cx.notify();
    }

    pub fn set_project(&mut self, project: Option<PathBuf>, cx: &mut Context<Self>) {
        self.model.set_project(project);
        cx.notify();
    }

    pub fn core_status(&mut self, connected: bool, cx: &mut Context<Self>) {
        self.model.core_status(connected);
        cx.notify();
    }

    pub fn message(&mut self, msg: ToShell, cx: &mut Context<Self>) {
        match msg {
            ToShell::Node { project, state } => {
                let asks = self.model.node(&project, state, Instant::now());
                self.send(asks, cx);
            }
            msg => {
                match self.model.reply(msg) {
                    Applied::List { sent } => self.perf.list_sent = Some(sent),
                    Applied::Acted(asks) => self.send(asks, cx),
                    Applied::Ignored | Applied::Detail => {}
                }
                cx.notify();
            }
        }
    }

    pub fn press(&mut self, button: PanelButton, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.model.project.clone() else {
            return;
        };
        match button {
            PanelButton::Start => {
                self.perf.start_pressed = Some(Instant::now());
                self.perf.start_to_list = None;
                self.core.request(|id| ToCore::NodeStart {
                    id,
                    project,
                    flags: vec![],
                });
            }
            PanelButton::Attach => {
                let name = cx.new(|cx| InputState::new(window, cx).placeholder("Node name"));
                let cookie = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Cookie")
                        .masked(true)
                });
                self.attach = Some(AttachForm { name, cookie });
            }
            PanelButton::Stop | PanelButton::Detach => {
                self.core.request(|id| ToCore::NodeStop { id, project });
            }
        }
        cx.notify();
    }

    /// Fills in the attach form, for automation.
    pub fn fill_attach(&mut self, name: &str, cookie: &str, window: &mut Window, cx: &mut App) {
        if let Some(form) = &self.attach {
            for (input, text) in [(&form.name, name), (&form.cookie, cookie)] {
                let text = text.to_string();
                input.update(cx, |s, cx| s.set_value(text, window, cx));
            }
        }
    }

    pub fn connect(&mut self, cx: &mut Context<Self>) {
        let (Some(project), Some(form)) = (self.model.project.clone(), self.attach.take()) else {
            return;
        };
        let name = form.name.read(cx).value().trim().to_string();
        let cookie = form.cookie.read(cx).value().trim().to_string();
        if name.is_empty() || cookie.is_empty() {
            self.attach = Some(form);
            return;
        }
        self.core.request(|id| ToCore::NodeAttach {
            id,
            project,
            name,
            cookie,
        });
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let asks = self.model.refresh(Instant::now());
        self.send(asks, cx);
    }

    pub fn set_sort(&mut self, sort: ProcSort, cx: &mut Context<Self>) {
        let asks = self.model.set_sort(sort, Instant::now());
        self.send(asks, cx);
    }

    pub fn select(&mut self, pid: String, cx: &mut Context<Self>) {
        let asks = self.model.select(pid.clone());
        // The glass marks this first read only. The refreshes that follow stay quiet.
        if let (false, Some(diagrams)) = (asks.is_empty(), self.diagrams.clone()) {
            // Deferred: a tap on a card gets here from inside the diagrams' own update.
            cx.defer(move |cx| diagrams.update(cx, |d, cx| d.inspect(pid, cx)));
        }
        self.send(asks, cx);
    }

    pub fn act(&mut self, action: ProcAction, cx: &mut Context<Self>) {
        let asks = self.model.act(action);
        self.send(asks, cx);
        cx.notify();
    }

    /// Called on each paint, so timings end when the user can see the list.
    fn painted(&mut self, now: Instant) {
        if let Some(sent) = self.perf.list_sent.take() {
            self.perf.refreshes.push_back(now - sent);
            if self.perf.refreshes.len() > KEEP_REFRESHES {
                self.perf.refreshes.pop_front();
            }
            if let Some(pressed) = self.perf.start_pressed.take() {
                self.perf.start_to_list = Some(now - pressed);
            }
        }
    }
}

/// A div that records its painted bounds under `name`.
fn region(regions: &Regions, name: String) -> Div {
    let regions = regions.clone();
    div().relative().child(
        canvas(
            move |bounds, _, _| {
                regions.borrow_mut().insert(name.clone(), bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

impl Render for RuntimePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.regions.borrow_mut().clear();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let status_color = match self.model.status_tone() {
            Tone::Plain => theme.foreground,
            Tone::Warning => theme.warning,
            Tone::Failed => theme.danger,
        };
        let buttons = self.model.buttons().iter().map(|&button| {
            region(&self.regions, format!("runtime_{}", button.key())).child(
                Button::new(ElementId::Name(format!("runtime-{}", button.key()).into()))
                    .label(button.label())
                    .xsmall()
                    .when_primary(button == PanelButton::Start)
                    .on_click(
                        cx.listener(move |panel, _, window, cx| panel.press(button, window, cx)),
                    ),
            )
        });
        let buttons: Vec<Div> = buttons.collect();
        let attach = self.attach.as_ref().map(|form| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(Input::new(&form.name).xsmall())
                .child(Input::new(&form.cookie).xsmall())
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            region(&self.regions, "runtime_connect".into()).child(
                                Button::new("runtime-connect")
                                    .label("Connect")
                                    .xsmall()
                                    .primary()
                                    .on_click(cx.listener(|panel, _, _, cx| panel.connect(cx))),
                            ),
                        )
                        .child(
                            Button::new("runtime-cancel")
                                .label("Cancel")
                                .xsmall()
                                .outline()
                                .on_click(cx.listener(|panel, _, _, cx| {
                                    panel.attach = None;
                                    cx.notify();
                                })),
                        ),
                )
        });
        let build_errors: Vec<String>;
        let lines = match &self.model.state {
            Some(NodeState::Exited { log_tail, .. }) => log_tail.as_slice(),
            Some(NodeState::BuildFailed { diagnostics }) => {
                build_errors = diagnostics.iter().map(diagnostic_line).collect();
                build_errors.as_slice()
            }
            _ => &[],
        };
        let log_tail = match lines {
            lines if !lines.is_empty() => Some(
                div()
                    .id("runtime-log")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .rounded_sm()
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .children(lines.iter().map(|line| div().child(line.clone()))),
            ),
            _ => None,
        };
        let shown = self.model.up_node().is_some();
        let list = shown.then(|| procs::list(self, cx));
        let detail = shown
            .then(|| {
                self.model
                    .detail
                    .as_ref()
                    .map(|d| detail::view(d, &self.model, &self.regions, cx))
            })
            .flatten();
        let diagrams = shown.then(|| self.diagrams.clone()).flatten();
        let miniature = diagrams
            .as_ref()
            .and_then(|d| d.read(cx).miniature())
            .map(|mini| {
                region(&self.regions, "runtime_cluster".into())
                    .h(px(130.))
                    .flex_shrink_0()
                    .rounded_sm()
                    .border_1()
                    .border_color(border)
                    .overflow_hidden()
                    .child(mini)
            });
        let tree_button = diagrams.map(|diagrams| {
            region(&self.regions, "runtime_tree".into()).child(
                Button::new("runtime-tree")
                    .label("Supervision tree")
                    .xsmall()
                    .outline()
                    .on_click(move |_, _, cx| {
                        diagrams.update(cx, |d, cx| d.open_tree(None, diagram_tabs::PAGE_SIZE, cx))
                    }),
            )
        });
        let entity = cx.entity();

        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .pb_2()
            .text_sm()
            .child(
                region(&self.regions, "runtime_status".into())
                    .text_color(status_color)
                    .child(self.model.status_text()),
            )
            .children(
                self.model
                    .node_text()
                    .map(|t| div().text_xs().text_color(muted).truncate().child(t)),
            )
            .child(div().flex().gap_1().children(buttons).children(tree_button))
            .children(attach)
            .children(miniature)
            .children(log_tail)
            .children(list)
            .children(detail)
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, _, cx| {
                        entity.update(cx, |panel, _| panel.painted(Instant::now()));
                    },
                )
                .absolute()
                .size_0(),
            )
    }
}

trait WhenPrimary {
    fn when_primary(self, primary: bool) -> Self;
}

impl WhenPrimary for Button {
    fn when_primary(self, primary: bool) -> Self {
        if primary {
            self.primary()
        } else {
            self.outline()
        }
    }
}

/// `counter.ex:7: message`, as the panel lists a build's errors.
fn diagnostic_line(d: &beamarium_protocol::BuildDiagnostic) -> String {
    let name = d.file.file_name().unwrap_or_default().to_string_lossy();
    match d.line {
        Some(line) => format!("{name}:{line}: {}", d.message),
        None => format!("{name}: {}", d.message),
    }
}

/// `2.8 KB`, `14.1 MB`.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "/w/toy_mix";

    thread_local!(static T0: Instant = Instant::now());

    fn up(node: &str) -> NodeState {
        NodeState::Up {
            node: node.into(),
            managed: true,
            otp_release: "29".into(),
            boot_ms: Some(400),
        }
    }

    fn list_reply(id: u64, node: &str, names: &[&str]) -> ToShell {
        ToShell::ProcList {
            id,
            project: P.into(),
            node: node.into(),
            sort: ProcSort::Memory,
            total: names.len() as u64,
            rows: names
                .iter()
                .enumerate()
                .map(|(i, n)| ProcRow {
                    pid: format!("<0.{i}.0>"),
                    name: n.to_string(),
                    current: "gen_server:loop/7".into(),
                    memory: 100,
                    mailbox: 0,
                    reductions: 1,
                })
                .collect(),
            error: None,
        }
    }

    /// A model for P whose core is connected, sending each ask with the next id at a fixed
    /// instant, so the tests' clock alone moves time.
    fn model() -> (Runtime, impl FnMut(&mut Runtime, Vec<Ask>) -> Vec<u64>) {
        let at = T0.with(|t| *t);
        let mut rt = Runtime::default();
        rt.core_status(true);
        rt.set_project(Some(P.into()));
        let mut next = 0;
        let send = move |rt: &mut Runtime, asks: Vec<Ask>| {
            asks.iter()
                .map(|ask| {
                    next += 1;
                    rt.sent(ask, next, at);
                    next
                })
                .collect()
        };
        (rt, send)
    }

    #[test]
    fn a_node_coming_up_asks_for_its_processes_and_shows_the_reply() {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        assert_eq!(
            asks,
            [Ask::Procs {
                node: "a@localhost".into(),
                sort: ProcSort::Memory
            }]
        );
        let ids = send(&mut rt, asks);
        assert!(matches!(
            rt.reply(list_reply(ids[0], "a@localhost", &["ToyMix.Counter"])),
            Applied::List { .. }
        ));
        assert_eq!(rt.list.as_ref().unwrap().rows[0].name, "ToyMix.Counter");
        assert_eq!(rt.status_text(), "Node up · OTP 29");
    }

    #[test]
    fn only_a_failed_or_unreachable_node_colors_the_status() {
        let (mut rt, _send) = model();
        let node = || "a@localhost".to_string();
        let tone = |rt: &mut Runtime, state| {
            rt.node(&P.into(), state, Instant::now());
            rt.status_tone()
        };
        assert_eq!(tone(&mut rt, NodeState::Stopped), Tone::Plain);
        assert_eq!(tone(&mut rt, up("a@localhost")), Tone::Plain);
        let lost = NodeState::Lost {
            node: node(),
            managed: true,
            since_ms: 0,
        };
        assert_eq!(tone(&mut rt, lost), Tone::Warning);
        let exited = NodeState::Exited {
            node: node(),
            status: Some(1),
            log_tail: vec![],
        };
        assert_eq!(tone(&mut rt, exited), Tone::Failed);
        let failed = NodeState::BuildFailed {
            diagnostics: vec![],
        };
        assert_eq!(tone(&mut rt, failed), Tone::Failed);
        let refused = NodeState::Refused {
            node: node(),
            reason: "The cookie is wrong".into(),
        };
        assert_eq!(tone(&mut rt, refused), Tone::Failed);
    }

    #[test]
    fn a_list_from_before_a_node_restart_is_dropped() {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        let old = send(&mut rt, asks)[0];
        rt.node(
            &P.into(),
            NodeState::Exited {
                node: "a@localhost".into(),
                status: Some(137),
                log_tail: vec![],
            },
            Instant::now(),
        );
        let asks = rt.node(&P.into(), up("b@localhost"), Instant::now());
        let new = send(&mut rt, asks)[0];

        assert_eq!(
            rt.reply(list_reply(old, "a@localhost", &["old"])),
            Applied::Ignored
        );
        assert_eq!(rt.list, None);
        assert_eq!(
            rt.reply(list_reply(new, "a@localhost", &["old"])),
            Applied::Ignored,
            "a reply naming the old node is dropped even with the current id"
        );
        assert!(matches!(
            rt.reply(list_reply(new, "b@localhost", &["new"])),
            Applied::List { .. }
        ));
        assert_eq!(rt.list.unwrap().rows[0].name, "new");
    }

    #[test]
    fn an_older_request_of_the_same_kind_is_dropped() {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        let first = send(&mut rt, asks)[0];
        let asks = rt.set_sort(ProcSort::Mailbox, Instant::now());
        let second = send(&mut rt, asks)[0];
        assert_ne!(first, second);
        assert_eq!(
            rt.reply(list_reply(first, "a@localhost", &["x"])),
            Applied::Ignored
        );
    }

    #[test]
    fn a_core_restart_asks_nothing_until_the_new_core_reports_the_node() {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        let id = send(&mut rt, asks)[0];
        rt.core_status(false);
        assert_eq!(rt.buttons(), &[] as &[PanelButton]);
        assert_eq!(
            rt.status_text(),
            "Node status unknown until the core reconnects"
        );
        rt.core_status(true);
        assert_eq!(
            rt.reply(list_reply(id, "a@localhost", &["x"])),
            Applied::Ignored
        );
        assert_eq!(
            rt.tick(Instant::now() + REFRESH),
            vec![],
            "no node is known up yet"
        );
        assert_eq!(
            rt.status_text(),
            "Node status unknown until the core reconnects"
        );
    }

    #[test]
    fn the_same_node_back_up_keeps_the_selection_and_refreshes_it() {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        send(&mut rt, asks);
        let asks = rt.select("<0.9.0>".into());
        send(&mut rt, asks);
        rt.core_status(false);
        rt.core_status(true);
        rt.node(
            &P.into(),
            NodeState::Booting {
                node: "a@localhost".into(),
                managed: true,
            },
            Instant::now(),
        );
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        assert!(asks.contains(&Ask::Detail {
            node: "a@localhost".into(),
            pid: "<0.9.0>".into()
        }));
    }

    #[test]
    fn a_shown_list_refreshes_every_two_seconds_with_one_request_in_flight() {
        let (mut rt, mut send) = model();
        let t0 = T0.with(|t| *t);
        let asks = rt.node(&P.into(), up("a@localhost"), t0);
        let id = send(&mut rt, asks)[0];
        assert_eq!(rt.tick(t0 + REFRESH), vec![], "one request in flight");
        rt.reply(list_reply(id, "a@localhost", &["x"]));
        assert_eq!(rt.tick(t0 + Duration::from_millis(500)), vec![]);
        assert_eq!(rt.tick(t0 + REFRESH).len(), 1);
    }

    #[test]
    fn a_request_with_no_reply_is_given_up_so_refreshing_resumes() {
        let (mut rt, mut send) = model();
        let t0 = T0.with(|t| *t);
        let asks = rt.node(&P.into(), up("a@localhost"), t0);
        send(&mut rt, asks);
        assert_eq!(rt.tick(t0 + GIVE_UP).len(), 1);
    }

    #[test]
    fn an_attached_node_says_so_and_offers_detach() {
        let (mut rt, _) = model();
        rt.node(
            &P.into(),
            NodeState::Up {
                node: "ext@host".into(),
                managed: false,
                otp_release: "29".into(),
                boot_ms: None,
            },
            Instant::now(),
        );
        assert_eq!(rt.node_text().unwrap(), "ext@host · attached, hot-load off");
        assert_eq!(rt.buttons(), &[PanelButton::Detach]);
    }

    #[test]
    fn a_stopping_node_offers_no_button_and_drops_its_list() {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        let id = send(&mut rt, asks)[0];
        rt.reply(list_reply(id, "a@localhost", &["x"]));
        rt.node(
            &P.into(),
            NodeState::Stopping {
                node: "a@localhost".into(),
            },
            Instant::now(),
        );
        assert_eq!(rt.status_text(), "Node stopping");
        assert_eq!(rt.buttons(), &[] as &[PanelButton]);
        assert_eq!(rt.list, None);
        assert_eq!(rt.tick(Instant::now() + REFRESH), vec![]);
    }

    #[test]
    fn rows_beyond_the_limit_are_not_kept() {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        let id = send(&mut rt, asks)[0];
        let names: Vec<String> = (0..5000).map(|i| format!("p{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        rt.reply(list_reply(id, "a@localhost", &names));
        assert_eq!(rt.list.unwrap().rows.len(), LIMIT as usize);
    }

    fn view_reply(id: u64, pid: &str, confirm: Option<&str>) -> ToShell {
        ToShell::ProcView {
            id,
            project: P.into(),
            node: "a@localhost".into(),
            pid: pid.into(),
            detail: Some(Box::new(ProcInfo {
                pid: pid.into(),
                name: "ToyMix.Supervisor".into(),
                status: "waiting".into(),
                memory: 1,
                mailbox: 0,
                reductions: 1,
                current: "gen_server:loop/7".into(),
                initial_call: "supervisor:init/1".into(),
                links: vec![],
                monitors: vec![],
                state: None,
                state_note: None,
                actions: vec![ProcAction::Kill, ProcAction::Gc, ProcAction::Restart],
                confirm: confirm.map(str::to_string),
            })),
            error: None,
        }
    }

    /// A model with `pid` selected and its detail shown.
    fn shown(
        pid: &str,
        confirm: Option<&str>,
    ) -> (Runtime, impl FnMut(&mut Runtime, Vec<Ask>) -> Vec<u64>) {
        let (mut rt, mut send) = model();
        let asks = rt.node(&P.into(), up("a@localhost"), Instant::now());
        send(&mut rt, asks);
        let asks = rt.select(pid.into());
        let id = send(&mut rt, asks)[0];
        assert_eq!(rt.reply(view_reply(id, pid, confirm)), Applied::Detail);
        (rt, send)
    }

    fn acted(id: u64, pid: &str, select: Option<&str>, error: Option<&str>) -> ToShell {
        ToShell::ProcActed {
            id,
            project: P.into(),
            node: "a@localhost".into(),
            pid: pid.into(),
            action: ProcAction::Restart,
            note: error.is_none().then(|| "Done.".to_string()),
            select: select.map(str::to_string),
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn a_kill_that_needs_confirming_goes_out_on_the_second_press_only() {
        let (mut rt, _) = shown("<0.5.0>", Some("It is a supervisor."));
        assert_eq!(rt.act(ProcAction::Kill), vec![]);
        assert_eq!(rt.arming.as_deref(), Some("<0.5.0>"));
        assert_eq!(
            rt.act(ProcAction::Kill),
            vec![Ask::Act {
                node: "a@localhost".into(),
                pid: "<0.5.0>".into(),
                action: ProcAction::Kill
            }]
        );
        assert_eq!(rt.arming, None);
    }

    #[test]
    fn an_action_the_node_did_not_offer_or_a_second_one_in_flight_is_not_sent() {
        let (mut rt, mut send) = shown("<0.5.0>", None);
        assert_eq!(rt.act(ProcAction::Suspend), vec![]);
        let asks = rt.act(ProcAction::Gc);
        assert_eq!(asks.len(), 1);
        send(&mut rt, asks);
        assert_eq!(rt.act(ProcAction::Kill), vec![], "one action at a time");
    }

    #[test]
    fn a_restart_shows_the_new_process_and_asks_for_it_and_the_list() {
        let (mut rt, mut send) = shown("<0.5.0>", None);
        let asks = rt.act(ProcAction::Restart);
        let id = send(&mut rt, asks)[0];
        let Applied::Acted(asks) = rt.reply(acted(id, "<0.5.0>", Some("<0.9.0>"), None)) else {
            panic!("the reply applies");
        };
        assert_eq!(rt.selected.as_deref(), Some("<0.9.0>"));
        assert_eq!(rt.outcome.as_ref().unwrap().pid, "<0.9.0>");
        assert!(asks.contains(&Ask::Detail {
            node: "a@localhost".into(),
            pid: "<0.9.0>".into()
        }));
        assert!(asks.iter().any(|a| matches!(a, Ask::Procs { .. })));
        assert_eq!(rt.acting, None);
    }

    #[test]
    fn a_failed_action_says_why_and_selecting_another_process_clears_it() {
        let (mut rt, mut send) = shown("<0.5.0>", None);
        let asks = rt.act(ProcAction::Restart);
        let id = send(&mut rt, asks)[0];
        rt.reply(acted(
            id,
            "<0.5.0>",
            None,
            Some("No supervisor started this process."),
        ));
        let outcome = rt.outcome.clone().unwrap();
        assert!(outcome.failed);
        assert_eq!(outcome.text, "No supervisor started this process.");
        rt.select("<0.6.0>".into());
        assert_eq!(rt.outcome, None);
    }

    #[test]
    fn an_action_with_no_answer_is_given_up_and_says_so() {
        let (mut rt, mut send) = shown("<0.5.0>", None);
        let asks = rt.act(ProcAction::Gc);
        send(&mut rt, asks);
        rt.tick(T0.with(|t| *t) + GIVE_UP);
        assert_eq!(rt.acting, None);
        assert!(rt.outcome.unwrap().failed);
    }

    #[test]
    fn bytes_read_like_a_human_would_write_them() {
        assert_eq!(bytes(900), "900 B");
        assert_eq!(bytes(2_840), "2.8 KB");
        assert_eq!(bytes(10_485_760), "10.0 MB");
    }
}
