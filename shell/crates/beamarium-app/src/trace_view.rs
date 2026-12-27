//! The Trace tab: the functions traced on the project's node, and the calls they see, with
//! each call's arguments and what it returned. A marker in the editor's gutter shows each
//! traced function, and a click there traces or untraces the function the line is in. The
//! calls show as a list, or as a sequence diagram with the messages between the processes.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use beamarium_app::core_client::CoreClient;
use beamarium_lsp::lsp_types::Position;
use beamarium_protocol::{ToCore, TraceEvent, TraceKind, TracePoint};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, PathBuilder,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity,
    Window, canvas, div, point, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{LineDecoration, LineDecorationProvider};
use gpui_component::tooltip::Tooltip;

use crate::editor::EditorPane;
use crate::trace_sequence::{Sequence, Step};

/// The calls kept, the newest. Older ones drop off the top.
const KEPT: usize = 5000;
/// The calls drawn, the newest.
const SHOWN: usize = 400;

/// The lines, counted from 1, where a traced function starts, by file. The editor's gutter
/// reads it on every frame.
pub type Marks = Rc<RefCell<BTreeMap<PathBuf, BTreeSet<u32>>>>;

/// Draws a marker in the gutter beside each traced function of one file.
pub struct Gutter {
    pub marks: Marks,
    pub path: PathBuf,
}

impl LineDecorationProvider for Gutter {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let marks = self.marks.borrow();
        let Some(lines) = marks.get(&self.path) else {
            return Vec::new();
        };
        lines
            .iter()
            .map(|line| line.saturating_sub(1) as usize)
            .filter(|row| rows.contains(row))
            .map(|row| {
                LineDecoration::new(row).with_gutter_icon("icons/trace.svg", cx.theme().danger)
            })
            .collect()
    }

    /// The column stays, so there is always a place to click to trace.
    fn has_gutter_icons(&self) -> bool {
        true
    }
}

/// Sent when the calls start to show as a sequence diagram, which needs more height than
/// the list.
pub struct SequenceShown;

impl gpui::EventEmitter<SequenceShown> for TracePanel {}

pub struct TracePanel {
    core: Arc<CoreClient>,
    editor: WeakEntity<EditorPane>,
    pub marks: Marks,
    /// The project and node the traces are on.
    target: Option<(PathBuf, String)>,
    points: Vec<TracePoint>,
    events: VecDeque<TraceEvent>,
    dropped: u64,
    notice: Option<SharedString>,
    scroll: ScrollHandle,
    /// Whether the calls show as a sequence diagram rather than a list.
    pub sequence: bool,
}

/// What a function is called in the language it is written in, such as `Cart.add/2` or
/// `cart:add/2`.
pub fn name(module: &str, function: &str, arity: u32) -> String {
    let sep = if module.starts_with(|c: char| c.is_ascii_uppercase()) {
        "."
    } else {
        ":"
    };
    format!("{module}{sep}{function}/{arity}")
}

impl TracePanel {
    pub fn new(core: Arc<CoreClient>, editor: WeakEntity<EditorPane>, marks: Marks) -> Self {
        TracePanel {
            core,
            editor,
            marks,
            target: None,
            points: Vec::new(),
            events: VecDeque::new(),
            dropped: 0,
            notice: None,
            scroll: ScrollHandle::new(),
            sequence: false,
        }
    }

    pub fn points(&self) -> &[TracePoint] {
        &self.points
    }

    pub fn events(&self) -> impl Iterator<Item = &TraceEvent> {
        self.events.iter()
    }

    pub fn notice(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    /// The node traces these functions now.
    /// `target` is the project and the node.
    pub fn set_points(
        &mut self,
        target: (PathBuf, String),
        points: Vec<TracePoint>,
        cx: &mut Context<Self>,
    ) {
        self.target = Some(target);
        // A notice says why tracing ended, so it stays until tracing starts again.
        if self.points.is_empty() && !points.is_empty() {
            self.notice = None;
        }
        if points != self.points {
            let mut marks = BTreeMap::<PathBuf, BTreeSet<u32>>::new();
            for point in &points {
                marks
                    .entry(point.file.clone())
                    .or_default()
                    .insert(point.line);
            }
            *self.marks.borrow_mut() = marks;
            self.points = points;
            if let Some(editor) = self.editor.upgrade() {
                editor.update(cx, |pane, cx| pane.redraw_gutters(cx));
            }
        }
        cx.notify();
    }

    /// More calls from the node, the functions traced now, and why tracing ended, if it did.
    pub fn took(
        &mut self,
        target: (PathBuf, String),
        points: Vec<TracePoint>,
        events: Vec<TraceEvent>,
        dropped: u64,
        notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(notice) = notice {
            self.notice = Some(notice.into());
        }
        self.dropped += dropped;
        self.events.extend(events);
        let extra = self.events.len().saturating_sub(KEPT);
        self.events.drain(..extra);
        self.set_points(target, points, cx);
        self.scroll.scroll_to_bottom();
    }

    /// Ends every trace on the node.
    pub fn stop_all(&mut self, cx: &mut Context<Self>) {
        if let Some((project, node)) = self.target.clone() {
            self.core.send(ToCore::TraceClear {
                project: project.clone(),
                node: node.clone(),
            });
            self.set_points((project, node), Vec::new(), cx);
        }
    }

    pub fn set_sequence(&mut self, sequence: bool, cx: &mut Context<Self>) {
        self.sequence = sequence;
        if sequence {
            cx.emit(SequenceShown);
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// The diagram of the calls shown.
    pub fn diagram(&self) -> Sequence {
        let skipped = self.events.len().saturating_sub(SHOWN);
        Sequence::of(self.events.iter().skip(skipped))
    }

    pub fn clear_calls(&mut self, cx: &mut Context<Self>) {
        self.events.clear();
        self.dropped = 0;
        self.notice = None;
        cx.notify();
    }

    /// Where a traced function starts, for a call of it.
    fn place_of(&self, event: &TraceEvent) -> Option<(PathBuf, u32)> {
        self.points
            .iter()
            .find(|p| {
                p.module == event.module && p.function == event.function && p.arity == event.arity
            })
            .map(|p| (p.file.clone(), p.line))
    }

    /// Ends the trace of one function, as a click on its marker does.
    fn untrace(&mut self, file: PathBuf, line: u32) {
        if let Some((project, node)) = self.target.clone() {
            self.core.request(|id| ToCore::TraceToggle {
                id,
                project,
                node,
                file,
                line,
            });
        }
    }
}

/// Seconds since `first`, as `12.345`.
fn since(first: u64, at: u64) -> String {
    let us = at.saturating_sub(first);
    format!("{}.{:06}", us / 1_000_000, us % 1_000_000)
}

/// A call's text without its module, as a lane already names the process: `bump()` for
/// `Cart.bump()` or `cart:bump()`.
fn without_module(text: &str) -> &str {
    let Some(open) = text.find('(') else {
        return text;
    };
    match text[..open].rfind(['.', ':']) {
        Some(at) => &text[at + 1..],
        None => text,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

impl Render for TracePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let chip = |id: SharedString, label: String, tip: String| {
            div()
                .id(id)
                .px_2()
                .py(px(1.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(label)
        };
        if self.points.is_empty() && self.events.is_empty() {
            let text = self.notice.clone().unwrap_or_else(|| {
                "Nothing traced. Click beside a function in the gutter, or press F9 in it, to \
                 trace its calls on the running node."
                    .into()
            });
            return div()
                .size_full()
                .px_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element();
        }
        let first = self.events.front().map_or(0, |e| e.at_us);
        let skipped = self.events.len().saturating_sub(SHOWN);
        let names: BTreeMap<&str, &str> = self
            .events
            .iter()
            .filter(|e| !e.name.is_empty())
            .map(|e| (e.pid.as_str(), e.name.as_str()))
            .collect();
        let rows: Vec<_> = if self.sequence {
            Vec::new()
        } else {
            self.events
                .iter()
                .skip(skipped)
                .enumerate()
                .map(|(ix, event)| {
                    let (mark, color) = match event.kind {
                        TraceKind::Call => ("→", theme.foreground),
                        TraceKind::Return => ("←", theme.muted_foreground),
                        TraceKind::Exception => ("✕", theme.danger),
                        TraceKind::Send => ("✉", theme.muted_foreground),
                    };
                    let who = match event.name.is_empty() {
                        true => event.pid.clone(),
                        false => event.name.clone(),
                    };
                    let place = self.place_of(event);
                    let editor = self.editor.clone();
                    div()
                        .id(("trace-row", ix))
                        .flex()
                        .gap_2()
                        .px_2()
                        .whitespace_nowrap()
                        .hover(|d| d.bg(theme.list_hover))
                        .child(
                            div()
                                .w(px(76.))
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground)
                                .child(since(first, event.at_us)),
                        )
                        .child(
                            div()
                                .w(px(150.))
                                .flex_shrink_0()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(who),
                        )
                        .child(
                            div()
                                .pl(px(14. * event.depth.min(20) as f32))
                                .text_color(color)
                                .child(match &event.to {
                                    Some(to) => {
                                        let to = names.get(to.as_str()).copied().unwrap_or(to);
                                        format!("{mark} to {to}: {}", event.text)
                                    }
                                    None => format!("{mark} {}", event.text),
                                }),
                        )
                        .when_some(place, |d, (path, line)| {
                            d.cursor_pointer().on_click(move |_, window, cx| {
                                let at = Position::new(line.saturating_sub(1), 0);
                                let _ = editor.update(cx, |pane, cx| {
                                    pane.reveal(path.clone(), at, window, cx)
                                });
                            })
                        })
                })
                .collect()
        };
        let points: Vec<_> = self
            .points
            .iter()
            .enumerate()
            .map(|(ix, p)| {
                let (file, line) = (p.file.clone(), p.line);
                let label = format!("{}  ×", name(&p.module, &p.function, p.arity));
                let tip = format!("Stop tracing it. It starts at {}:{line}", file_name(&file));
                chip(format!("trace-point-{ix}").into(), label, tip)
                    .on_click(cx.listener(move |panel, _, _, _| panel.untrace(file.clone(), line)))
            })
            .collect();
        let dropped = self.dropped;
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_xs()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .pb_1()
                    .children(points)
                    .child(div().flex_1())
                    .children(
                        self.notice
                            .clone()
                            .map(|notice| div().text_color(theme.warning).child(notice)),
                    )
                    .when(dropped > 0, |d| {
                        d.child(
                            div()
                                .text_color(theme.warning)
                                .child(format!("{dropped} calls dropped")),
                        )
                    })
                    .child({
                        let (label, tip) = match self.sequence {
                            true => ("List", "Show the calls as a list"),
                            false => (
                                "Sequence",
                                "Show the calls in a lane for each process, with the messages \
                                 between them",
                            ),
                        };
                        let to = !self.sequence;
                        chip("trace-view".into(), label.into(), tip.into()).on_click(
                            cx.listener(move |panel, _, _, cx| panel.set_sequence(to, cx)),
                        )
                    })
                    .child(
                        chip(
                            "trace-clear".into(),
                            "Clear Calls".into(),
                            "Remove the calls shown".into(),
                        )
                        .on_click(cx.listener(|panel, _, _, cx| panel.clear_calls(cx))),
                    )
                    .when(!self.points.is_empty(), |d| {
                        d.child(
                            chip(
                                "trace-stop".into(),
                                "Stop All".into(),
                                "End every trace on the node".into(),
                            )
                            .on_click(cx.listener(|panel, _, _, cx| panel.stop_all(cx))),
                        )
                    }),
            )
            .when(self.sequence, |d| {
                d.child(self.sequence_view(first, skipped, cx))
            })
            .when(!self.sequence, |d| {
                d.child(
                    div()
                        .id("trace-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .font_family(theme.mono_font_family.clone())
                        .when(skipped > 0, |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{skipped} older calls are kept but not shown")),
                            )
                        })
                        .children(rows),
                )
            })
            .into_any_element()
    }
}

const TIME_W: f32 = 76.;
const LANE_W: f32 = 240.;
const ROW_H: f32 = 20.;
const MESSAGE_H: f32 = 30.;
/// Half the height of a message arrow's head, and its length is twice that.
const ARROW_HALF: f32 = 4.;

/// A message's line across the element's width, with its head at the right end when
/// `rightward`, else at the left, its tip on the receiver's lifeline.
fn arrow(rightward: bool, color: Hsla) -> impl IntoElement + gpui::Styled {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let y = bounds.origin.y + px(ARROW_HALF + 0.5);
            let (from, tip) = match rightward {
                true => (bounds.origin.x, bounds.origin.x + bounds.size.width),
                false => (bounds.origin.x + bounds.size.width, bounds.origin.x),
            };
            let back = if rightward { -1. } else { 1. };
            let base = tip + px(back * 2. * ARROW_HALF);
            let mut line = PathBuilder::stroke(px(1.));
            line.move_to(point(from, y));
            line.line_to(point(base, y));
            let mut head = PathBuilder::fill();
            head.move_to(point(tip, y));
            head.line_to(point(base, y - px(ARROW_HALF)));
            head.line_to(point(base, y + px(ARROW_HALF)));
            head.close();
            for path in [line.build(), head.build()].into_iter().flatten() {
                window.paint_path(path, color);
            }
        },
    )
}

impl TracePanel {
    fn sequence_view(
        &self,
        first: u64,
        skipped: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = cx.theme().clone();
        let seq = self.diagram();
        let shown: Vec<&TraceEvent> = self.events.iter().skip(skipped).collect();
        let width = TIME_W + LANE_W * seq.lanes.len() as f32;
        let center = |lane: usize| TIME_W + LANE_W * lane as f32 + LANE_W / 2.;
        let line_color = theme.border;
        let lanes = seq.lanes.len();
        let lifelines = move |height: f32| {
            (0..lanes).map(move |lane| {
                div()
                    .absolute()
                    .left(px(center(lane)))
                    .top_0()
                    .w(px(1.))
                    .h(px(height))
                    .bg(line_color)
            })
        };
        let header = div()
            .relative()
            .flex()
            .h(px(24.))
            .w(px(width))
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(TIME_W)).flex_shrink_0())
            .children(seq.lanes.iter().map(|lane| {
                div()
                    .w(px(LANE_W))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(
                        div()
                            .max_w(px(LANE_W - 12.))
                            .px_2()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.secondary)
                            .truncate()
                            .child(lane.name.clone()),
                    )
            }));
        let steps = seq.steps.iter().enumerate().map(|(ix, (at, step))| {
            let height = match step {
                Step::Activation { .. } => ROW_H,
                Step::Message { .. } => MESSAGE_H,
            };
            let time = div()
                .absolute()
                .left_0()
                .top_0()
                .w(px(TIME_W))
                .pl_2()
                .text_color(theme.muted_foreground)
                .child(since(first, *at));
            let body = match step {
                Step::Activation {
                    lane,
                    kind,
                    depth,
                    text,
                    event,
                } => {
                    let (mark, color) = match kind {
                        TraceKind::Call => ("→", theme.foreground),
                        TraceKind::Return => ("←", theme.muted_foreground),
                        TraceKind::Exception | TraceKind::Send => ("✕", theme.danger),
                    };
                    let indent = 8. * (*depth).min(8) as f32;
                    let left = center(*lane) + 6. + indent;
                    let tip = text.clone();
                    let place = shown.get(*event).and_then(|e| self.place_of(e));
                    let editor = self.editor.clone();
                    div()
                        .id(("trace-step", ix))
                        .absolute()
                        .left(px(left))
                        .top(px(2.))
                        .max_w(px(LANE_W - 12. - indent))
                        .px_1()
                        .rounded(px(3.))
                        .bg(theme.muted)
                        .text_color(color)
                        .truncate()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(match kind {
                            TraceKind::Call => format!("{mark} {}", without_module(text)),
                            _ => format!("{mark} {text}"),
                        })
                        .when_some(place, |d, (path, line)| {
                            d.cursor_pointer().on_click(move |_, window, cx| {
                                let at = Position::new(line.saturating_sub(1), 0);
                                let _ = editor.update(cx, |pane, cx| {
                                    pane.reveal(path.clone(), at, window, cx)
                                });
                            })
                        })
                        .into_any_element()
                }
                Step::Message { from, to, text } => {
                    let tip = text.clone();
                    let (a, b) = (center(*from), center(*to));
                    let (left, span) = (a.min(b), (a - b).abs());
                    let label = div()
                        .id(("trace-step", ix))
                        .absolute()
                        .top(px(1.))
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
                    if from == to {
                        div()
                            .child(
                                label
                                    .left(px(a + 6.))
                                    .max_w(px(LANE_W - 12.))
                                    .child(format!("↻ {text}")),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .child(
                                label
                                    .left(px(left + 6.))
                                    .w(px(span - 12.))
                                    .child(text.clone()),
                            )
                            .child(
                                arrow(b > a, theme.foreground)
                                    .absolute()
                                    .left(px(left))
                                    .top(px(MESSAGE_H - 9. - ARROW_HALF))
                                    .w(px(span))
                                    .h(px(2. * ARROW_HALF + 1.)),
                            )
                            .into_any_element()
                    }
                }
            };
            div()
                .relative()
                .flex_shrink_0()
                .h(px(height))
                .w(px(width))
                .children(lifelines(height))
                .child(time)
                .child(body)
        });
        let hidden = seq.hidden;
        // The lane names stay put while the steps scroll under them.
        div()
            .id("trace-sequence")
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .font_family(theme.mono_font_family.clone())
            .child(
                div()
                    .h_full()
                    .flex()
                    .flex_col()
                    .w(px(width))
                    .when(hidden > 0, |d| {
                        d.child(div().px_2().text_color(theme.muted_foreground).child(format!(
                            "{hidden} more processes are not drawn. Trace fewer functions to see them."
                        )))
                    })
                    .child(header)
                    .child(
                        div()
                            .id("trace-steps")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(steps),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_is_named_as_its_language_writes_it() {
        assert_eq!(name("Cart", "add", 2), "Cart.add/2");
        assert_eq!(name("cart_srv", "handle_call", 3), "cart_srv:handle_call/3");
    }

    #[test]
    fn a_call_in_a_lane_drops_its_module() {
        assert_eq!(without_module("ToyMix.Counter.bump()"), "bump()");
        assert_eq!(without_module("cart:add(1, \"a.b\")"), "add(1, \"a.b\")");
        assert_eq!(without_module("{:reply, 1, 1}"), "{:reply, 1, 1}");
    }

    #[test]
    fn times_count_from_the_first_call_shown() {
        assert_eq!(since(1_000_000, 3_012_345), "2.012345");
        assert_eq!(since(5, 5), "0.000000");
    }
}
