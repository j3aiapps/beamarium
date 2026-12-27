//! The diagrams open in the center area, whose tabs the editor draws beside its files, and
//! the cluster miniature in the runtime panel. A tab is subscribed only while it is the one shown.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use beamarium_app::core_client::CoreClient;
use beamarium_diagrams::{DiagramEvent, DiagramView, Mode, Requests};
use beamarium_protocol::{ToCore, ToShell, View};
use gpui::{AppContext as _, Context, Entity, Subscription, WeakEntity};

use super::RuntimePanel;

pub const PAGE_SIZE: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cluster,
    Tree,
    Neighborhood,
}

struct Tab {
    kind: Kind,
    title: String,
    view: Entity<DiagramView>,
    _events: Subscription,
}

pub struct DiagramTabs {
    requests: Rc<dyn Requests>,
    project: Option<PathBuf>,
    up: Option<String>,
    connected: bool,
    tabs: Vec<Tab>,
    /// The tab shown in place of a file, if any.
    shown: Option<usize>,
    miniature: Option<(Entity<DiagramView>, Subscription)>,
    runtime: WeakEntity<RuntimePanel>,
}

impl DiagramTabs {
    pub fn new(core: Arc<CoreClient>, runtime: WeakEntity<RuntimePanel>) -> Self {
        let requests: Rc<dyn Requests> =
            Rc::new(move |make: &mut dyn FnMut(u64) -> ToCore| core.request(make));
        DiagramTabs {
            requests,
            project: None,
            up: None,
            connected: false,
            tabs: vec![],
            shown: None,
            miniature: None,
            runtime,
        }
    }

    fn views(&self) -> impl Iterator<Item = &Entity<DiagramView>> {
        self.tabs
            .iter()
            .map(|t| &t.view)
            .chain(self.miniature.as_ref().map(|(m, _)| m))
    }

    pub fn miniature(&self) -> Option<Entity<DiagramView>> {
        self.miniature.as_ref().map(|(m, _)| m.clone())
    }

    /// A new project closes every tab and gets its own miniature.
    pub fn set_project(&mut self, project: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.project == project {
            return;
        }
        for view in self.views().cloned().collect::<Vec<_>>() {
            view.update(cx, |v, cx| v.set_visible(false, cx));
        }
        self.tabs.clear();
        self.shown = None;
        self.project = project.clone();
        self.miniature = project.map(|p| {
            let view = self.view(p, View::Cluster, Mode::Miniature, cx);
            view.update(cx, |v, cx| v.set_visible(true, cx));
            let events = cx.subscribe(&view, Self::event);
            (view, events)
        });
        cx.notify();
    }

    fn view(
        &self,
        project: PathBuf,
        view: View,
        mode: Mode,
        cx: &mut Context<Self>,
    ) -> Entity<DiagramView> {
        let requests = self.requests.clone();
        let (up, connected) = (self.up.clone(), self.connected);
        let view = cx.new(|_| DiagramView::new(project, view, mode, requests));
        view.update(cx, |v, cx| {
            v.core_status(connected, cx);
            v.node(up, cx);
        });
        view
    }

    pub fn core_status(&mut self, connected: bool, cx: &mut Context<Self>) {
        self.connected = connected;
        for view in self.views().cloned().collect::<Vec<_>>() {
            view.update(cx, |v, cx| v.core_status(connected, cx));
        }
    }

    /// Called on every node state report, with the node that is up now.
    pub fn node(&mut self, up: Option<String>, cx: &mut Context<Self>) {
        self.up = up.clone();
        for view in self.views().cloned().collect::<Vec<_>>() {
            view.update(cx, |v, cx| v.node(up.clone(), cx));
        }
    }

    pub fn message(&mut self, msg: &ToShell, cx: &mut Context<Self>) {
        let sub = match msg {
            ToShell::Snapshot { sub, .. }
            | ToShell::Diff { sub, .. }
            | ToShell::Ended { sub, .. } => *sub,
            _ => return,
        };
        if let Some(view) = self
            .views()
            .find(|v| v.read(cx).feed().sub() == Some(sub))
            .cloned()
        {
            view.update(cx, |v, cx| v.message(msg.clone(), cx));
        }
    }

    fn event(&mut self, view: Entity<DiagramView>, event: &DiagramEvent, cx: &mut Context<Self>) {
        match event {
            DiagramEvent::OpenFull => self.open(Kind::Cluster, View::Cluster, "Cluster".into(), cx),
            DiagramEvent::OpenTree => self.open_tree(None, PAGE_SIZE, cx),
            DiagramEvent::Process { pid, label } => {
                let from_neighborhood = self
                    .tabs
                    .iter()
                    .any(|t| t.kind == Kind::Neighborhood && t.view == view);
                if from_neighborhood {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.view == view) {
                        tab.title = format!("Neighborhood · {label}");
                    }
                } else {
                    self.open_neighborhood(pid.clone(), label.clone(), cx);
                }
                if let Some(runtime) = self.runtime.upgrade() {
                    runtime.update(cx, |panel, cx| panel.select(pid.clone(), cx));
                }
                cx.notify();
            }
        }
    }

    pub fn open_cluster(&mut self, cx: &mut Context<Self>) {
        self.open(Kind::Cluster, View::Cluster, "Cluster".into(), cx);
    }

    pub fn open_tree(&mut self, app: Option<String>, page_size: u32, cx: &mut Context<Self>) {
        let title = match &app {
            Some(app) => format!("Tree · {app}"),
            None => "Supervision tree".into(),
        };
        let view = View::Tree {
            app,
            page_size,
            shown: vec![],
        };
        self.open(Kind::Tree, view, title, cx);
    }

    pub fn open_neighborhood(&mut self, pid: String, label: String, cx: &mut Context<Self>) {
        let view = View::Neighborhood { pid, depth: 1 };
        self.open(
            Kind::Neighborhood,
            view,
            format!("Neighborhood · {label}"),
            cx,
        );
    }

    /// Shows the tab of `kind`, watching `view`, opening it if there is none.
    fn open(&mut self, kind: Kind, view: View, title: String, cx: &mut Context<Self>) {
        let Some(project) = self.project.clone() else {
            return;
        };
        let index = match self.tabs.iter().position(|t| t.kind == kind) {
            Some(i) => {
                let tab = &mut self.tabs[i];
                tab.title = title;
                if tab.view.read(cx).feed().view() != &view {
                    tab.view.update(cx, |v, cx| v.set_view(view, cx));
                }
                i
            }
            None => {
                let entity = self.view(project, view, Mode::Full, cx);
                let events = cx.subscribe(&entity, Self::event);
                self.tabs.push(Tab {
                    kind,
                    title,
                    view: entity,
                    _events: events,
                });
                self.tabs.len() - 1
            }
        };
        self.show(Some(index), cx);
    }

    /// Shows tab `index`, or the active file for `None`, and pauses every other tab.
    pub fn show(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let index = index.filter(|&i| i < self.tabs.len());
        self.shown = index;
        for (i, tab) in self.tabs.iter().enumerate() {
            tab.view
                .update(cx, |v, cx| v.set_visible(Some(i) == index, cx));
        }
        cx.notify();
    }

    pub fn close(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        tab.view.update(cx, |v, cx| v.set_visible(false, cx));
        let shown = match self.shown {
            Some(i) if i == index => None,
            Some(i) if i > index => Some(i - 1),
            other => other,
        };
        self.show(shown, cx);
    }

    /// The app is reading process `pid`; the diagram that is shown marks its card.
    pub fn inspect(&mut self, pid: String, cx: &mut Context<Self>) {
        if let Some(view) = self.shown_view() {
            view.update(cx, |v, cx| v.inspect(pid, cx));
        }
    }

    pub fn shown_view(&self) -> Option<Entity<DiagramView>> {
        self.shown().map(|(_, view)| view)
    }

    /// The tab shown in place of a file, and its index.
    pub fn shown(&self) -> Option<(usize, Entity<DiagramView>)> {
        self.shown.map(|i| (i, self.tabs[i].view.clone()))
    }

    /// What kind of diagram is shown in place of a file, if one is.
    pub fn shown_kind(&self) -> Option<Kind> {
        self.shown.map(|i| self.tabs[i].kind)
    }

    pub fn titles(&self) -> impl Iterator<Item = &str> {
        self.tabs.iter().map(|t| t.title.as_str())
    }

    pub fn tab_views(&self) -> impl Iterator<Item = (Kind, &str, &Entity<DiagramView>, bool)> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| (t.kind, t.title.as_str(), &t.view, self.shown == Some(i)))
    }

    pub fn toggle_dir(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.shown_view() {
            view.update(cx, |v, cx| v.toggle_dir(cx));
        }
    }
}
