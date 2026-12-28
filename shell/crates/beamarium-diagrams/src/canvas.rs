//! `DiagramView`, the one GPUI view the three diagrams share. Edges are stroked paths on a
//! `canvas`; cards are ordinary elements placed where the layout put them, so text, hover,
//! and clicks work as everywhere else. Only cards and edges inside the visible area are
//! drawn.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use beamarium_protocol::{EdgeKind, NodeRole, ToCore, ToShell, Vertex, VertexInfo, View};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Bounds, Context, ElementId, EventEmitter, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, PathBuilder,
    Pixels, Point, Render, ScrollEvent, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, canvas, div, hsla, point, px, svg,
};
use gpui_component::tooltip::Tooltip;
use serde_json::json;

use crate::legend::{self, Sample};
use crate::model::{Accepted, Ask, Feed};
use crate::tidy_tree::{self, Dir};
use crate::{Placement, Pt, Rect, Size, Stroke, circle, radial};

/// Sends one request to the core and returns its id.
pub trait Requests {
    fn request(&self, make: &mut dyn FnMut(u64) -> ToCore) -> u64;
}

impl<F: Fn(&mut dyn FnMut(u64) -> ToCore) -> u64> Requests for F {
    fn request(&self, make: &mut dyn FnMut(u64) -> ToCore) -> u64 {
        self(make)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A tab: scroll zooms, dragging pans, and cards answer clicks.
    Full,
    /// The runtime panel's cluster map: fitted to its box, and a click anywhere opens the
    /// full map.
    Miniature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagramEvent {
    OpenFull,
    /// The project's node card was clicked.
    OpenTree,
    /// A process card was clicked.
    Process {
        pid: String,
        label: String,
    },
}

const FLASH: Duration = Duration::from_millis(1500);
/// How long the magnifying glass stays on a card after its process is read.
const GLASS: Duration = Duration::from_millis(900);
/// A read whose card does not show within this long gets no glass.
const GLASS_WAIT: Duration = Duration::from_secs(5);
const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 4.;
/// How much one press of a zoom button zooms.
/// How much one press of a zoom button zooms.
pub const ZOOM_STEP: f32 = 1.25;
const KEEP: usize = 2_000;

#[derive(Debug, Clone, Copy)]
struct Camera {
    pan: Pt,
    zoom: f32,
}

struct Placed {
    structure: u64,
    dir: Dir,
    ids: Vec<String>,
    placement: Rc<Placement>,
}

struct Drag {
    from: Point<Pixels>,
    pan: Pt,
}

#[derive(Debug, Default)]
pub struct Perf {
    pub layout_ms: Option<f64>,
    /// From a snapshot or a structural change being accepted to the end of the paint that
    /// drew it.
    pub first_paint_ms: Option<f64>,
    changed_at: Option<Instant>,
    render_start: Option<Instant>,
    last_paint: Option<Instant>,
    /// Render start to paint end of each frame while a pan bench runs.
    pub frame_cpu: VecDeque<f64>,
    pub frame_interval: VecDeque<f64>,
    pub costs_us: VecDeque<u64>,
    pub drawn_cards: usize,
    pub drawn_routes: usize,
}

struct Bench {
    started: Instant,
    secs: f32,
    from: Pt,
}

pub struct DiagramView {
    feed: Feed,
    core: Rc<dyn Requests>,
    mode: Mode,
    dir: Dir,
    placed: Option<Placed>,
    camera: Camera,
    fit_pending: bool,
    /// Set by the Fit button: the next fit shows the whole diagram, a tree included.
    fit_whole: bool,
    drag: Option<Drag>,
    dragged: bool,
    flashes: HashMap<String, Instant>,
    /// The process the app last read, when it asked, and when its card first showed.
    inspect: Option<(String, Instant, Option<Instant>)>,
    /// Restarts seen under each supervisor since this view first saw the node.
    restarts: BTreeMap<String, u32>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    bench: Option<Bench>,
    /// Painted cards by vertex id, in window coordinates, for automation.
    pub hits: Vec<(String, Bounds<Pixels>)>,
    pub perf: Perf,
}

impl EventEmitter<DiagramEvent> for DiagramView {}

impl DiagramView {
    pub fn new(project: PathBuf, view: View, mode: Mode, core: Rc<dyn Requests>) -> Self {
        DiagramView {
            feed: Feed::new(project, view),
            core,
            mode,
            dir: Dir::LeftRight,
            placed: None,
            camera: Camera {
                pan: Pt { x: 20., y: 20. },
                zoom: 1.,
            },
            fit_pending: true,
            fit_whole: false,
            drag: None,
            dragged: false,
            flashes: HashMap::new(),
            inspect: None,
            restarts: BTreeMap::new(),
            bounds: Rc::default(),
            bench: None,
            hits: vec![],
            perf: Perf::default(),
        }
    }

    pub fn feed(&self) -> &Feed {
        &self.feed
    }

    fn send(&mut self, asks: Vec<Ask>, cx: &mut Context<Self>) {
        for ask in asks {
            match ask {
                Ask::Subscribe {
                    project,
                    node,
                    view,
                } => {
                    let sub = self.core.request(&mut |sub| ToCore::Subscribe {
                        sub,
                        project: project.clone(),
                        node: node.clone(),
                        view: view.clone(),
                    });
                    self.feed.subscribed(sub);
                }
                Ask::Unsubscribe { sub } => {
                    self.core.request(&mut |_| ToCore::Unsubscribe { sub });
                }
            }
        }
        cx.notify();
    }

    pub fn node(&mut self, up: Option<String>, cx: &mut Context<Self>) {
        if up.as_deref() != self.feed.node_name() {
            self.restarts.clear();
            self.flashes.clear();
            self.fit_pending = true;
        }
        let asks = self.feed.node(up);
        self.send(asks, cx);
    }

    pub fn core_status(&mut self, connected: bool, cx: &mut Context<Self>) {
        let asks = self.feed.core_status(connected);
        self.send(asks, cx);
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        let asks = self.feed.set_visible(visible);
        self.send(asks, cx);
    }

    pub fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        self.fit_pending = true;
        let asks = self.feed.set_view(view);
        self.send(asks, cx);
    }

    pub fn message(&mut self, msg: ToShell, cx: &mut Context<Self>) {
        let cost = match &msg {
            ToShell::Snapshot { cost_us, .. } | ToShell::Diff { cost_us, .. } => Some(*cost_us),
            _ => None,
        };
        let structure = self.feed.graph().structure();
        let accepted = self.feed.accept(msg);
        if !matches!(accepted, Accepted::Ignored | Accepted::Resync(_))
            && let Some(cost) = cost
        {
            push(&mut self.perf.costs_us, cost);
        }
        match accepted {
            Accepted::Ignored => return,
            Accepted::Resync(asks) => self.send(asks, cx),
            Accepted::Changed { restarted } => {
                let now = Instant::now();
                for id in restarted {
                    if let Some(parent) = self.parent(&id) {
                        *self.restarts.entry(parent).or_default() += 1;
                    }
                    self.flashes.insert(id, now + FLASH);
                }
            }
            Accepted::Replaced | Accepted::Ended => {}
        }
        if self.feed.graph().structure() != structure {
            self.perf.changed_at = Some(Instant::now());
        }
        cx.notify();
    }

    fn parent(&self, id: &str) -> Option<String> {
        self.feed
            .graph()
            .edges()
            .find(|e| e.kind == EdgeKind::Supervises && e.to == id)
            .map(|e| e.from.clone())
    }

    /// The app is reading process `pid`: its card, if this view has one, shows a magnifying
    /// glass for a moment.
    pub fn inspect(&mut self, pid: String, cx: &mut Context<Self>) {
        self.inspect = Some((pid, Instant::now(), None));
        cx.notify();
    }

    pub fn toggle_dir(&mut self, cx: &mut Context<Self>) {
        self.dir = match self.dir {
            Dir::LeftRight => Dir::TopDown,
            Dir::TopDown => Dir::LeftRight,
        };
        self.fit_pending = true;
        cx.notify();
    }

    /// Pans in a circle for `secs`, one frame at a time, timing each frame.
    pub fn pan_bench(&mut self, secs: f32, cx: &mut Context<Self>) {
        self.perf.frame_cpu.clear();
        self.perf.frame_interval.clear();
        self.perf.last_paint = None;
        self.bench = Some(Bench {
            started: Instant::now(),
            secs,
            from: self.camera.pan,
        });
        cx.notify();
    }

    pub fn benching(&self) -> bool {
        self.bench.is_some()
    }

    /// Zoom and pan as the user left them.
    pub fn camera(&self) -> (f32, f32, f32) {
        (self.camera.zoom, self.camera.pan.x, self.camera.pan.y)
    }

    /// Where a card was last painted, in window coordinates, by its id, the last segment of
    /// its id, its label, or its pid.
    pub fn hit(&self, id_or_label: &str) -> Option<Bounds<Pixels>> {
        let graph = self.feed.graph();
        let tail = format!("/{id_or_label}");
        self.hits
            .iter()
            .find(|(id, _)| id == id_or_label || id.ends_with(&tail))
            .or_else(|| {
                self.hits.iter().find(|(id, _)| {
                    graph.vertex(id).is_some_and(|v| {
                        v.label == id_or_label || v.pid.as_deref() == Some(id_or_label)
                    })
                })
            })
            .map(|(_, b)| *b)
    }

    pub fn describe(&self) -> serde_json::Value {
        let graph = self.feed.graph();
        let ms = |v: &VecDeque<f64>| stats(v.iter().copied());
        let now = Instant::now();
        json!({
            "view": self.feed.view(),
            "mode": format!("{:?}", self.mode),
            "dir": format!("{:?}", self.dir),
            "node": self.feed.node_name(),
            "sub": self.feed.sub(),
            "seq": self.feed.seq(),
            "ended": self.feed.ended(),
            "vertices": graph.len(),
            "edges": graph.edges().count(),
            "legend": legend::entries(self.feed.view()).iter().map(|e| e.text).collect::<Vec<_>>(),
            "labels": graph.vertices().take(400).map(|v| &v.label).collect::<Vec<_>>(),
            "groups": graph.vertices().filter_map(|v| match &v.info {
                VertexInfo::Group { supervisor, shown, hidden } => Some(json!({
                    "id": v.id, "label": v.label, "supervisor": supervisor,
                    "shown": shown, "hidden": hidden,
                })),
                _ => None,
            }).collect::<Vec<_>>(),
            "edge_kinds": graph.edges().fold(BTreeMap::<String, usize>::new(), |mut m, e| {
                *m.entry(format!("{:?}", e.kind)).or_default() += 1;
                m
            }),
            "inspecting": self.inspect.as_ref().filter(|(_, _, seen)| seen.is_some_and(|at| now - at < GLASS)).map(|(pid, _, _)| pid),
            "flashing": self.flashes.iter().filter(|(_, t)| **t > now).map(|(id, _)| id).collect::<Vec<_>>(),
            "restarts": self.restarts,
            "zoom": self.camera.zoom,
            "pan": [self.camera.pan.x, self.camera.pan.y],
            "cards": self.hits.iter().take(400).map(|(id, b)| {
                let v = graph.vertex(id);
                json!({
                    "id": id,
                    "label": v.map(|v| &v.label),
                    "pid": v.and_then(|v| v.pid.as_ref()),
                    "rect": ([b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from)),
                })
            }).collect::<Vec<_>>(),
            "drawn_cards": self.perf.drawn_cards,
            "drawn_routes": self.perf.drawn_routes,
            "bench": self.bench.is_some(),
            "perf": {
                "layout_ms": self.perf.layout_ms,
                "first_paint_ms": self.perf.first_paint_ms,
                "frame_cpu_ms": ms(&self.perf.frame_cpu),
                "frame_interval_ms": ms(&self.perf.frame_interval),
                "cost_us": stats(self.perf.costs_us.iter().map(|&u| u as f64)),
                "costs_us": self.perf.costs_us.iter().rev().take(50).collect::<Vec<_>>(),
            },
        })
    }

    fn ensure_layout(&mut self, window: &Window) {
        let graph = self.feed.graph();
        if self
            .placed
            .as_ref()
            .is_some_and(|p| p.structure == graph.structure() && p.dir == self.dir)
        {
            return;
        }
        let started = Instant::now();
        let (ids, placement) = place(&self.feed, self.dir, self.mode, &|label| {
            name_width(label, window)
        });
        self.perf.layout_ms = Some(started.elapsed().as_secs_f64() * 1000.);
        self.placed = Some(Placed {
            structure: graph.structure(),
            dir: self.dir,
            ids,
            placement: Rc::new(placement),
        });
    }

    fn clicked(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.dragged {
            return;
        }
        let Some(v) = self.feed.graph().vertex(id).cloned() else {
            return;
        };
        match &v.info {
            VertexInfo::Group { .. } => {
                let asks = self.feed.expand(id);
                self.send(asks, cx);
            }
            VertexInfo::Node {
                role: NodeRole::Target,
                ..
            } => cx.emit(DiagramEvent::OpenTree),
            VertexInfo::Node { .. } => {}
            VertexInfo::Process { .. }
            | VertexInfo::Worker { .. }
            | VertexInfo::Supervisor { .. } => {
                let Some(pid) = v.pid.clone() else { return };
                if let View::Neighborhood { depth, .. } = self.feed.view() {
                    let view = View::Neighborhood {
                        pid: pid.clone(),
                        depth: *depth,
                    };
                    self.set_view(view, cx);
                }
                cx.emit(DiagramEvent::Process {
                    pid,
                    label: v.label,
                });
            }
        }
    }

    fn fit(&mut self, bounds: Bounds<Pixels>, placement: &Placement) {
        let extent = placement.extent;
        let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let tree = matches!(self.feed.view(), View::Tree { .. });
        if tree && self.mode == Mode::Full && !self.fit_whole {
            // A wide tree fitted whole is unreadable, so a tree starts at full size with its
            // root at the start of the view and its first children beside it.
            let root = placement.cards.iter().min_by(|a, b| match self.dir {
                Dir::LeftRight => a.x.total_cmp(&b.x),
                Dir::TopDown => a.y.total_cmp(&b.y),
            });
            let root = root.map_or(Pt::default(), Rect::center);
            let pan = match self.dir {
                Dir::LeftRight => Pt {
                    x: 20.,
                    y: (h / 2. - root.y).min(20.),
                },
                Dir::TopDown => Pt {
                    x: (w / 2. - root.x).min(20.),
                    y: 20.,
                },
            };
            self.camera = Camera { pan, zoom: 1. };
            return;
        }
        let margin = if self.mode == Mode::Miniature {
            8.
        } else {
            40.
        };
        let zoom = ((w - 2. * margin) / extent.w.max(1.))
            .min((h - 2. * margin) / extent.h.max(1.))
            .clamp(MIN_ZOOM, 1.);
        self.camera = Camera {
            pan: Pt {
                x: (w - extent.w * zoom) / 2.,
                y: (h - extent.h * zoom) / 2.,
            },
            zoom,
        };
    }

    /// Sets the zoom so that the layout point under (`ax`, `ay`) in the view stays put.
    fn zoom_about(&mut self, ax: f32, ay: f32, zoom: f32) {
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let Camera { pan, zoom: old } = self.camera;
        self.camera = Camera {
            pan: Pt {
                x: ax - (ax - pan.x) * (zoom / old),
                y: ay - (ay - pan.y) * (zoom / old),
            },
            zoom,
        };
    }

    /// Zooms by `factor` about the middle of the view, as the zoom buttons do.
    pub fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        let Some(b) = self.bounds.get() else { return };
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        self.zoom_about(w / 2., h / 2., self.camera.zoom * factor);
        cx.notify();
    }

    /// Shows the whole diagram, as the Fit button does.
    pub fn fit_whole(&mut self, cx: &mut Context<Self>) {
        self.fit_pending = true;
        self.fit_whole = true;
        cx.notify();
    }

    fn step_bench(&mut self, window: &mut Window) {
        let Some(bench) = &self.bench else { return };
        let t = bench.started.elapsed().as_secs_f32();
        if t >= bench.secs {
            self.bench = None;
            return;
        }
        // A 600 by 300 px ellipse, one lap every 2.5 s, as the spike panned.
        let a = t * std::f32::consts::TAU / 2.5;
        self.camera.pan = Pt {
            x: bench.from.x - 600. * (1. - a.cos()),
            y: bench.from.y + 300. * a.sin(),
        };
        window.request_animation_frame();
    }
}

fn push<T>(q: &mut VecDeque<T>, v: T) {
    q.push_back(v);
    if q.len() > KEEP {
        q.pop_front();
    }
}

fn stats(values: impl Iterator<Item = f64>) -> serde_json::Value {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    let pct = |p: f64| (!v.is_empty()).then(|| v[((v.len() - 1) as f64 * p).round() as usize]);
    json!({ "count": v.len(), "p50": pct(0.5), "p95": pct(0.95), "max": pct(1.0) })
}

const NAME_SIZE: f32 = 12.;
const PAD_X: f32 = 8.;

/// The widest a card gets, so that one long name cannot spread a whole diagram. A ring of
/// processes grows with its widest card in every direction, so there it is less.
fn widest(info: &VertexInfo) -> f32 {
    match info {
        VertexInfo::Process { .. } => 240.,
        _ => 360.,
    }
}

/// Below this zoom a name is hard to read, so its card shows it on hover.
const READABLE: f32 = 0.8;

/// How wide a card must be, at full size, for `label` as its name. Small text is drawn
/// relatively wider, so the smallest readable size counts too.
fn name_width(label: &str, window: &Window) -> f32 {
    let mut style = window.text_style();
    style.font_weight = FontWeight::SEMIBOLD;
    let text = SharedString::from(label.replace(['\n', '\r'], " "));
    let run = style.to_run(text.len());
    let at = |zoom: f32| {
        let size = px(NAME_SIZE * zoom);
        let line =
            window
                .text_system()
                .shape_line(text.clone(), size, std::slice::from_ref(&run), None);
        f32::from(line.width) / zoom
    };
    at(1.).max(at(READABLE))
}

/// A card is as wide as its name needs, within limits. `name` is that name's width.
fn card_size(info: &VertexInfo, mode: Mode, name: f32) -> Size {
    if mode == Mode::Miniature {
        return Size { w: 150., h: 40. };
    }
    let least = match info {
        VertexInfo::Node { .. } => Size { w: 230., h: 70. },
        VertexInfo::Supervisor { .. } | VertexInfo::Worker { .. } => Size { w: 200., h: 56. },
        VertexInfo::Group { .. } => Size { w: 200., h: 30. },
        VertexInfo::Process { .. } => Size { w: 190., h: 56. },
    };
    // The border does not shrink with the zoom.
    let needed = (name + 2. * PAD_X + 4.).ceil();
    Size {
        w: needed.clamp(least.w, widest(info)),
        h: least.h,
    }
}

/// Whether a card may not show its whole name in a size that can be read.
fn name_on_hover(info: &VertexInfo, width: f32, mode: Mode, zoom: f32) -> bool {
    mode == Mode::Miniature || width >= widest(info) || zoom < READABLE
}

/// Lays out the feed's graph for its view. Returns the vertex ids in card order.
fn place(
    feed: &Feed,
    dir: Dir,
    mode: Mode,
    name_width: &dyn Fn(&str) -> f32,
) -> (Vec<String>, Placement) {
    let graph = feed.graph();
    let mut vertices: Vec<&Vertex> = graph.vertices().collect();
    if let View::Cluster = feed.view() {
        // The project's node first, at the top of the circle.
        vertices.sort_by_key(|v| {
            (
                !matches!(
                    v.info,
                    VertexInfo::Node {
                        role: NodeRole::Target,
                        ..
                    }
                ),
                v.id.clone(),
            )
        });
    }
    let index: HashMap<&str, usize> = vertices
        .iter()
        .enumerate()
        .map(|(i, v)| (v.id.as_str(), i))
        .collect();
    let sizes: Vec<Size> = vertices
        .iter()
        .map(|v| card_size(&v.info, mode, name_width(&v.label)))
        .collect();
    let ids = vertices.iter().map(|v| v.id.clone()).collect();
    let pairs = |kinds: &[EdgeKind]| -> Vec<(usize, usize, EdgeKind)> {
        graph
            .edges()
            .filter(|e| kinds.contains(&e.kind))
            .filter_map(|e| {
                Some((
                    *index.get(e.from.as_str())?,
                    *index.get(e.to.as_str())?,
                    e.kind,
                ))
            })
            .collect()
    };
    let placement = match feed.view() {
        View::Cluster => {
            let edges: Vec<(usize, usize)> = pairs(&[EdgeKind::Distribution])
                .into_iter()
                .map(|(a, b, _)| (a, b))
                .collect();
            circle::layout(&sizes, &edges)
        }
        View::Tree { .. } => {
            let mut children = vec![vec![]; vertices.len()];
            let mut has_parent = vec![false; vertices.len()];
            for (a, b, _) in pairs(&[EdgeKind::Supervises]) {
                children[a].push(b);
                has_parent[b] = true;
            }
            for kids in &mut children {
                kids.sort_by_key(|&k| (vertices[k].rank, &vertices[k].id));
            }
            match (0..vertices.len()).find(|&v| !has_parent[v]) {
                Some(root) => tidy_tree::layout(
                    &tidy_tree::Tree {
                        root,
                        children: &children,
                        sizes: &sizes,
                    },
                    dir,
                ),
                None => Placement::default(),
            }
        }
        View::Neighborhood { pid, .. } => {
            let edges = pairs(&[EdgeKind::Link, EdgeKind::Monitor]);
            let center = vertices
                .iter()
                .position(|v| v.pid.as_deref() == Some(pid) || v.id == *pid)
                .unwrap_or(0);
            let mut ring = vec![usize::MAX; vertices.len()];
            if !vertices.is_empty() {
                ring[center] = 0;
                let mut frontier = vec![center];
                let mut hops = 0;
                while !frontier.is_empty() {
                    hops += 1;
                    let mut next = vec![];
                    for &v in &frontier {
                        for &(a, b, _) in &edges {
                            let other = if a == v {
                                b
                            } else if b == v {
                                a
                            } else {
                                continue;
                            };
                            if ring[other] == usize::MAX {
                                ring[other] = hops;
                                next.push(other);
                            }
                        }
                    }
                    frontier = next;
                }
                for r in &mut ring {
                    if *r == usize::MAX {
                        *r = hops.max(1);
                    }
                }
            }
            let lines: Vec<radial::Line> = edges
                .iter()
                .map(|&(from, to, kind)| radial::Line {
                    from,
                    to,
                    monitor: kind == EdgeKind::Monitor,
                })
                .collect();
            radial::layout(&ring, &sizes, &lines)
        }
    };
    (ids, placement)
}

/// The diagram's colors. The app sets this global from its theme; without it the diagram
/// draws in its light colors.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub edge: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub card: Hsla,
    pub group: Hsla,
    pub flash: Hsla,
}

impl Default for Palette {
    fn default() -> Self {
        Palette {
            background: hsla(0.6, 0.15, 0.97, 1.),
            text: hsla(0., 0., 0.15, 1.),
            muted: hsla(0., 0., 0.4, 1.),
            edge: hsla(0.6, 0.12, 0.55, 1.),
            border: hsla(0., 0., 0.7, 1.),
            accent: hsla(0.6, 0.6, 0.5, 1.),
            card: hsla(0., 0., 1., 1.),
            group: hsla(0.6, 0.1, 0.93, 1.),
            flash: hsla(0.33, 0.7, 0.75, 1.),
        }
    }
}

impl gpui::Global for Palette {}

/// How strongly a card draws when its process is not running or its node did not answer.
const ABSENT_OPACITY: f32 = 0.45;

/// The color of a card's mailbox warning, if its mailbox is long enough for one.
fn warning(info: &VertexInfo) -> Option<Hsla> {
    match info {
        VertexInfo::Worker { mailbox } => mailbox_color(*mailbox),
        VertexInfo::Process { mailbox, .. } => mailbox.and_then(mailbox_color),
        _ => None,
    }
}

/// Whether a card stands for something that is not there to ask.
fn absent(v: &Vertex) -> bool {
    match &v.info {
        VertexInfo::Worker { .. } => v.pid.is_none(),
        VertexInfo::Node { otp_release, .. } => otp_release.is_none(),
        _ => false,
    }
}

fn mailbox_color(n: u64) -> Option<Hsla> {
    match n {
        1000.. => Some(hsla(0.0, 0.75, 0.45, 1.0)),
        100.. => Some(hsla(0.09, 0.9, 0.45, 1.0)),
        _ => None,
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn children_text(n: u64) -> String {
    match n {
        1 => "1 child".into(),
        n => format!("{} children", thousands(n)),
    }
}

fn megabytes(n: u64) -> String {
    format!("{:.1} MB", n as f64 / 1_048_576.)
}

/// The lines under a card's title.
fn card_lines(v: &Vertex, restarts: u32) -> Vec<(String, Option<Hsla>)> {
    match &v.info {
        VertexInfo::Node {
            role,
            otp_release,
            procs,
            memory,
        } => {
            let stats = match (otp_release, procs, memory) {
                (Some(r), Some(p), Some(m)) => {
                    format!("OTP {r} · {} procs · {}", thousands(*p), megabytes(*m))
                }
                _ => "No answer".into(),
            };
            let role = match role {
                NodeRole::Target => "this project's node",
                NodeRole::Peer => "peer",
            };
            vec![(stats, None), (role.into(), None)]
        }
        VertexInfo::Supervisor { strategy, children } => {
            let mut line = match strategy {
                Some(s) => format!("{s} · {}", children_text(*children)),
                None => children_text(*children),
            };
            if restarts > 0 {
                line.push_str(&format!(" · {restarts} restarts"));
            }
            vec![(line, None)]
        }
        VertexInfo::Worker { mailbox } => match &v.pid {
            Some(pid) => vec![
                (pid.clone(), None),
                (
                    format!("mailbox {}", thousands(*mailbox)),
                    mailbox_color(*mailbox),
                ),
            ],
            None => vec![("not running".into(), None)],
        },
        VertexInfo::Process { mailbox, hidden } => {
            let mut lines = vec![(v.pid.clone().unwrap_or_default(), None)];
            let mut line = match mailbox {
                Some(m) => format!("mailbox {}", thousands(*m)),
                None => "on another node".into(),
            };
            if *hidden > 0 {
                line.push_str(&format!(" · +{} more", thousands(*hidden)));
            }
            lines.push((line, mailbox.and_then(mailbox_color)));
            lines
        }
        VertexInfo::Group { .. } => vec![],
    }
}

/// The bar under a full diagram: the key to its cards and lines, then `footer`. It sits
/// outside the drawing, so it never covers a card.
/// The magnifying glass badge, `size` pixels across.
fn glass(pal: &Palette, size: f32) -> gpui::Div {
    div()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(pal.accent)
        .child(
            svg()
                .path("icons/glass.svg")
                .size(px(size * 0.62))
                .text_color(pal.card),
        )
}

fn legend_bar(view: &View, pal: &Palette, footer: String) -> gpui::Div {
    let card = |border: Hsla, bg: Hsla| {
        div()
            .w(px(18.))
            .h(px(11.))
            .rounded(px(3.))
            .border_1()
            .border_color(border)
            .bg(bg)
    };
    let rows = legend::entries(view).into_iter().map(|e| {
        let sample = match e.sample {
            Sample::AccentCard { thick: false } => card(pal.accent, pal.card),
            Sample::AccentCard { thick: true } => card(pal.accent, pal.card).border_2(),
            Sample::PlainCard => card(pal.border, pal.card),
            Sample::GroupCard => card(pal.border, pal.group)
                .border_dashed()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.))
                .line_height(px(9.))
                .child("+"),
            Sample::FlashCard => card(pal.border, pal.flash),
            Sample::FadedCard => card(pal.border, pal.card).opacity(ABSENT_OPACITY),
            Sample::Line { dashed, arrow } => {
                let color = if dashed { pal.accent } else { pal.edge };
                let bit = |w: f32| div().w(px(w)).h(px(1.)).bg(color);
                let line = div().flex().items_center().gap(px(2.));
                let line = if dashed {
                    line.children([bit(3.), bit(3.), bit(3.)])
                } else {
                    line.child(bit(18.))
                };
                line.w(px(18.)).h(px(11.)).children(arrow.then(|| {
                    div()
                        .text_size(px(7.))
                        .line_height(px(11.))
                        .text_color(color)
                        .child("\u{25B6}")
                }))
            }
            Sample::Mailbox(n) => card(mailbox_color(n).unwrap_or(pal.border), pal.card),
            Sample::Glass => div()
                .w(px(18.))
                .flex()
                .justify_center()
                .child(glass(pal, 13.)),
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(sample)
            .child(e.text)
    });
    div()
        .w_full()
        .px_2()
        .py_1()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x_3()
        .gap_y(px(2.))
        .border_t_1()
        .border_color(pal.border)
        .bg(pal.background)
        .text_xs()
        .text_color(pal.muted)
        .children(rows)
        .child(div().ml_auto().child(footer))
}

impl Render for DiagramView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = cx.try_global::<Palette>().copied().unwrap_or_default();
        let render_start = Instant::now();
        self.perf.render_start = Some(render_start);
        self.ensure_layout(window);
        self.step_bench(window);
        let now = Instant::now();
        self.flashes.retain(|_, until| *until > now);
        if !self.flashes.is_empty() {
            window.request_animation_frame();
        }
        let placed = self.placed.as_ref().expect("laid out above");
        let placement = placed.placement.clone();
        let ids = placed.ids.clone();

        let bounds = self.bounds.get();
        if let Some(b) = bounds
            // A fit waits for the view's own data. After a jump to another process the old
            // diagram is still here, and fitting that would leave the new one off center.
            && (self.mode == Mode::Miniature
                || (self.fit_pending && self.feed.seq().is_some_and(|seq| seq > 0)))
            && !placement.cards.is_empty()
        {
            self.fit(b, &placement);
            self.fit_pending = false;
            self.fit_whole = false;
        }
        let z = self.camera.zoom;
        let pan = self.camera.pan;
        let origin = bounds.map_or(point(px(0.), px(0.)), |b| b.origin);
        // The visible area in layout space; everything outside it is skipped.
        let view = bounds.map(|b| Rect {
            x: -pan.x / z,
            y: -pan.y / z,
            w: f32::from(b.size.width) / z,
            h: f32::from(b.size.height) / z,
        });
        let shown = |r: &Rect| view.is_none_or(|v| v.overlaps(r));

        let visible_routes: Vec<usize> = placement
            .routes
            .iter()
            .enumerate()
            .filter(|(_, r)| shown(&r.bounds))
            .map(|(i, _)| i)
            .collect();
        self.perf.drawn_routes = visible_routes.len();

        let store = self.bounds.clone();
        let edges_placement = placement.clone();
        let edges = canvas(
            move |b, _, _| store.set(Some(b)),
            move |b, _, window, _| {
                let o = b.origin;
                let tp = |p: Pt| point(o.x + px(pan.x + p.x * z), o.y + px(pan.y + p.y * z));
                let width = px((1.5 * z).max(1.));
                let mut solid = PathBuilder::stroke(width);
                let mut dashed = PathBuilder::stroke(width).dash_array(&[px(6. * z), px(4. * z)]);
                let mut heads = PathBuilder::fill();
                let (mut any_solid, mut any_dashed, mut any_head) = (false, false, false);
                for &i in &visible_routes {
                    let r = &edges_placement.routes[i];
                    let path = match r.stroke {
                        Stroke::Solid => {
                            any_solid = true;
                            &mut solid
                        }
                        Stroke::Dashed => {
                            any_dashed = true;
                            &mut dashed
                        }
                    };
                    path.move_to(tp(r.points[0]));
                    for p in &r.points[1..] {
                        path.line_to(tp(*p));
                    }
                    if r.arrow && r.points.len() >= 2 {
                        let tip = r.points[r.points.len() - 1];
                        let prev = r.points[r.points.len() - 2];
                        let (dx, dy) = (tip.x - prev.x, tip.y - prev.y);
                        let len = (dx * dx + dy * dy).sqrt().max(1e-3);
                        let (ux, uy) = (dx / len, dy / len);
                        let (l, w) = (10., 5.);
                        let base = Pt {
                            x: tip.x - ux * l,
                            y: tip.y - uy * l,
                        };
                        heads.move_to(tp(tip));
                        heads.line_to(tp(Pt {
                            x: base.x - uy * w,
                            y: base.y + ux * w,
                        }));
                        heads.line_to(tp(Pt {
                            x: base.x + uy * w,
                            y: base.y - ux * w,
                        }));
                        heads.close();
                        any_head = true;
                    }
                }
                // Only a monitor is dashed or has a head, and it takes the accent color.
                for (any, path, color) in [
                    (any_solid, solid, pal.edge),
                    (any_dashed, dashed, pal.accent),
                    (any_head, heads, pal.accent),
                ] {
                    if any && let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let mut root = div()
            .id("diagram")
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(pal.background)
            .text_color(pal.text)
            .child(edges);

        root = match self.mode {
            Mode::Miniature => root
                .cursor_pointer()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DiagramEvent::OpenFull))),
            Mode::Full => root
                .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| {
                    let Some(b) = this.bounds.get() else { return };
                    let dy = f32::from(e.delta.pixel_delta(px(20.)).y);
                    let old = this.camera.zoom;
                    let new = (old * (1. + dy * 0.003)).clamp(MIN_ZOOM, MAX_ZOOM);
                    // Zooms about the pointer: the layout point under it stays put.
                    let at = e.position - b.origin;
                    this.zoom_about(f32::from(at.x), f32::from(at.y), new);
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, _| {
                        this.drag = Some(Drag {
                            from: e.position,
                            pan: this.camera.pan,
                        });
                        this.dragged = false;
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if let (Some(drag), true) = (&this.drag, e.dragging()) {
                        let d = e.position - drag.from;
                        let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                        if dx.abs() + dy.abs() > 3. {
                            this.dragged = true;
                        }
                        this.camera.pan = Pt {
                            x: drag.pan.x + dx,
                            y: drag.pan.y + dy,
                        };
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.drag = None),
                ),
        };

        let graph = self.feed.graph();
        let mut hits = vec![];
        let mut drawn = 0;
        let mut inspect = self.inspect.take();
        let mut badge = None;
        for (i, rect) in placement.cards.iter().enumerate() {
            if !shown(rect) {
                continue;
            }
            let Some(v) = graph.vertex(&ids[i]) else {
                continue;
            };
            drawn += 1;
            let (left, top) = (pan.x + rect.x * z, pan.y + rect.y * z);
            hits.push((
                v.id.clone(),
                Bounds::new(
                    origin + point(px(left), px(top)),
                    gpui::size(px(rect.w * z), px(rect.h * z)),
                ),
            ));
            let flashing = self.flashes.contains_key(&v.id);
            if let Some((pid, _, seen)) = &mut inspect
                && v.pid.as_ref() == Some(pid)
            {
                let since = now - *seen.get_or_insert(now);
                if since < GLASS {
                    // Two small circles over the card's corner, fading out at the end.
                    const BADGE: f32 = 20.;
                    let t = since.as_secs_f32();
                    let turn = t / 0.45 * std::f32::consts::TAU;
                    let left = left + rect.w * z - BADGE / 2. + 4. * turn.cos();
                    let top = top - BADGE / 2. + 4. * turn.sin();
                    let fade = ((GLASS.as_secs_f32() - t) / 0.25).min(1.);
                    badge = Some(
                        glass(&pal, BADGE)
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            .opacity(fade),
                    );
                }
            }
            let supervisor = matches!(
                v.info,
                VertexInfo::Supervisor { .. } | VertexInfo::Node { .. }
            );
            let group = matches!(v.info, VertexInfo::Group { .. });
            let center = matches!(self.feed.view(), View::Neighborhood { pid, .. } if v.pid.as_ref() == Some(pid));
            let mut card = div()
                .id(ElementId::Name(SharedString::from(v.id.clone())))
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(rect.w * z))
                .h(px(rect.h * z))
                .px(px(PAD_X * z))
                .py(px(4. * z))
                .rounded(px(6. * z))
                .border(px(if center { 2. } else { 1. }))
                .text_size(px(NAME_SIZE * z))
                .line_height(px(15. * z))
                .overflow_hidden()
                .border_color(match warning(&v.info) {
                    Some(color) => color,
                    None if supervisor || center => pal.accent,
                    None => pal.border,
                })
                .bg(if flashing {
                    pal.flash
                } else if group {
                    pal.group
                } else {
                    pal.card
                });
            if name_on_hover(&v.info, rect.w, self.mode, z) {
                let name = SharedString::from(v.label.clone());
                card = card.tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx));
            }
            if absent(v) {
                card = card.opacity(ABSENT_OPACITY);
            }
            if group {
                card = card
                    .border_dashed()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(v.label.clone());
            } else {
                let restarts = self.restarts.get(&v.id).copied().unwrap_or(0);
                card = card
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(v.label.clone()),
                    )
                    .children(
                        (self.mode == Mode::Full)
                            .then(|| card_lines(v, restarts))
                            .into_iter()
                            .flatten()
                            .map(|(line, color)| {
                                div()
                                    .truncate()
                                    .text_color(color.unwrap_or(pal.muted))
                                    .child(line)
                            }),
                    );
            }
            if self.mode == Mode::Full {
                let id = v.id.clone();
                card = card
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.clicked(&id, cx)));
            }
            root = root.child(card);
        }
        let reading = badge.is_some();
        root = root.children(badge);
        self.inspect = inspect.filter(|(_, asked, seen)| match seen {
            Some(_) => reading,
            None => now - *asked < GLASS_WAIT,
        });
        if reading {
            window.request_animation_frame();
        }
        self.perf.drawn_cards = drawn;
        self.hits = hits;

        let status = match (self.feed.ended(), self.feed.node_name(), graph.is_empty()) {
            (Some(reason), _, _) => Some(reason.to_string()),
            (None, None, _) => Some("The node is not up".into()),
            (None, Some(_), true) if self.feed.seq().is_none_or(|s| s == 0) => {
                Some("Loading…".into())
            }
            _ => None,
        };
        let bar = (self.mode == Mode::Full).then(|| {
            let footer = match self.feed.view() {
                View::Tree { .. } => format!(
                    "{} cards · zoom {:.0}% · {} · scroll zooms, drag pans",
                    graph.len(),
                    z * 100.,
                    match self.dir {
                        Dir::LeftRight => "left to right",
                        Dir::TopDown => "top down",
                    }
                ),
                _ => format!("{} cards · zoom {:.0}%", graph.len(), z * 100.),
            };
            legend_bar(self.feed.view(), &pal, footer)
        });
        if self.mode == Mode::Full {
            let button = |id: &'static str, icon: &'static str, tip: &'static str| {
                div()
                    .id(id)
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(pal.border)
                    .bg(pal.background)
                    .hover(|s| s.bg(pal.group))
                    .cursor_pointer()
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    // A press on a button must not start a pan.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(svg().path(icon).size(px(14.)).text_color(pal.muted))
            };
            root = root.child(
                div()
                    .absolute()
                    .top_2()
                    .right_2()
                    .flex()
                    .gap_1()
                    .when(matches!(self.feed.view(), View::Tree { .. }), |d| {
                        d.child(
                            button("diagram-flip", "icons/flip.svg", "Flip the layout")
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_dir(cx))),
                        )
                    })
                    .child(
                        button("diagram-zoom-in", "icons/plus.svg", "Zoom in")
                            .on_click(cx.listener(|this, _, _, cx| this.zoom_by(ZOOM_STEP, cx))),
                    )
                    .child(
                        button("diagram-zoom-out", "icons/minus.svg", "Zoom out").on_click(
                            cx.listener(|this, _, _, cx| this.zoom_by(1. / ZOOM_STEP, cx)),
                        ),
                    )
                    .child(
                        button("diagram-fit", "icons/fit.svg", "Fit the whole diagram")
                            .on_click(cx.listener(|this, _, _, cx| this.fit_whole(cx))),
                    ),
            );
        }
        if let Some(status) = status {
            root = root.child(
                div()
                    .absolute()
                    .top_2()
                    .left_2()
                    .text_sm()
                    .text_color(pal.muted)
                    .child(status),
            );
        }

        let entity = cx.entity();
        let root = root.child(
            canvas(
                |_, _, _| {},
                move |_, _, _, cx| {
                    entity.update(cx, |this, _| this.painted(Instant::now()));
                },
            )
            .absolute()
            .size_0(),
        );
        match bar {
            Some(bar) => div()
                .size_full()
                .flex()
                .flex_col()
                .child(root.flex_1().min_h_0())
                .child(bar)
                .into_any_element(),
            None => root.into_any_element(),
        }
    }
}

impl DiagramView {
    fn painted(&mut self, now: Instant) {
        if let Some(start) = self.perf.render_start.take()
            && self.bench.is_some()
        {
            push(
                &mut self.perf.frame_cpu,
                (now - start).as_secs_f64() * 1000.,
            );
            if let Some(last) = self.perf.last_paint {
                push(
                    &mut self.perf.frame_interval,
                    (now - last).as_secs_f64() * 1000.,
                );
            }
            self.perf.last_paint = Some(now);
        }
        if let Some(at) = self.perf.changed_at.take() {
            self.perf.first_paint_ms = Some((now - at).as_secs_f64() * 1000.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vertex(pid: Option<&str>, info: VertexInfo) -> Vertex {
        Vertex {
            id: "a".into(),
            label: "a".into(),
            rank: 0,
            pid: pid.map(Into::into),
            info,
        }
    }

    #[test]
    fn a_long_mailbox_colors_the_card_and_a_short_one_does_not() {
        assert_eq!(warning(&VertexInfo::Worker { mailbox: 99 }), None);
        let orange = warning(&VertexInfo::Worker { mailbox: 100 });
        let red = warning(&VertexInfo::Worker { mailbox: 1000 });
        assert!(orange.is_some() && red.is_some() && orange != red);
        let process = |mailbox| VertexInfo::Process { mailbox, hidden: 0 };
        assert_eq!(warning(&process(Some(1000))), red);
        assert_eq!(warning(&process(None)), None);
    }

    #[test]
    fn a_card_widens_for_its_name_and_shows_on_hover_what_does_not_fit() {
        let worker = VertexInfo::Worker { mailbox: 0 };
        let width = |name| card_size(&worker, Mode::Full, name).w;
        assert_eq!(width(40.), 200.);
        assert!(width(250.) >= 250. + 2. * PAD_X);
        let hover = |width, mode, zoom| name_on_hover(&worker, width, mode, zoom);
        assert!(!hover(width(250.), Mode::Full, 1.));
        assert_eq!(width(900.), widest(&worker));
        assert!(hover(width(900.), Mode::Full, 1.));
        assert!(hover(width(40.), Mode::Full, 0.4));
        let small = card_size(&worker, Mode::Miniature, 900.).w;
        assert!(hover(small, Mode::Miniature, 1.));
    }

    #[test]
    fn a_child_without_a_process_and_a_silent_node_are_absent() {
        let worker = VertexInfo::Worker { mailbox: 0 };
        assert!(absent(&vertex(None, worker.clone())));
        let lines = card_lines(&vertex(None, worker.clone()), 0);
        assert_eq!(lines, [("not running".to_string(), None)]);
        assert!(!absent(&vertex(Some("<0.1.0>"), worker)));
        let node = |otp_release: Option<&str>| VertexInfo::Node {
            role: NodeRole::Peer,
            otp_release: otp_release.map(Into::into),
            procs: None,
            memory: None,
        };
        assert!(absent(&vertex(None, node(None))));
        assert!(!absent(&vertex(None, node(Some("29")))));
    }
}
