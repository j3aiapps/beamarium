//! The Terminal panel: the user's own shell in the project's folder, several at a time.
//! `pty` runs the shell, `engine` turns what it prints into rows, and this draws them and
//! passes on the keyboard and the mouse.

mod engine;
mod pty;

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Bounds, ClipboardItem, Context, DispatchPhase, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, Font, FontFeatures,
    FontStyle, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point,
    Render, Rgba, ScrollEvent, SharedString, StatefulInteractiveElement as _, StrikethroughStyle,
    Styled as _, Subscription, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, canvas,
    div, fill, outline, point, px, size,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Copy, Paste, SelectAll};
use gpui_component::theme::Theme;
use gpui_component::{ActiveTheme as _, Sizable as _};

use crate::shortcuts::{ClearTerminal, NewTerminal};
use engine::{Ask, At, Colors, Engine, Line, Look, Pointer, Press, Rgb, Screen, Shape};
use pty::{Launch, Pty, Size};

pub use pty::shell;

/// The key context the terminal's own keys are bound in.
pub const CONTEXT: &str = "Terminal";

/// The room left of and above the text.
const PAD: f32 = 6.;
/// How long a program may hold a picture back before it shows as it is.
const HOLD: Duration = Duration::from_secs(1);
/// How long a new terminal waits to hear which Erlang and Elixir the project uses.
const ENV_WAIT: Duration = Duration::from_secs(5);
/// A shell that fails this soon could not start, so what it said stays on screen.
const AT_ONCE: Duration = Duration::from_secs(2);
const DOUBLE_CLICK: Duration = Duration::from_millis(500);
/// How often a selection dragged past an edge scrolls by a row.
const EDGE_SCROLL: Duration = Duration::from_millis(40);
/// The most output taken in before the window may draw again.
const TURN: usize = 512 * 1024;

struct Session {
    engine: Engine,
    pty: Pty,
    started: Instant,
}

/// How big a cell is and where the first one is.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Grid {
    origin: Point<Pixels>,
    cell: gpui::Size<Pixels>,
}

impl Grid {
    fn at(&self, position: Point<Pixels>) -> At {
        At {
            x: ((position.x - self.origin.x) / self.cell.width.max(px(1.))).into(),
            y: ((position.y - self.origin.y) / self.cell.height.max(px(1.))).into(),
        }
    }
}

/// The shell ended, so its tab closes.
struct Ended;

/// One terminal.
pub struct Term {
    name: SharedString,
    title: Option<SharedString>,
    /// Set until the terminal knows its size, when the shell starts.
    launch: Option<Launch>,
    session: Option<Session>,
    /// Why there is no shell.
    notice: Option<SharedString>,
    focus: FocusHandle,
    grid: Grid,
    colors: Option<Colors>,
    /// What an input method is still composing.
    marked: Option<String>,
    /// The part of a row that the wheel has moved by.
    wheel: f32,
    /// The button that is down, when the program has the mouse.
    held: Option<engine::Button>,
    /// Where a selection was last dragged to, while it is dragged.
    dragged: Option<(Point<Pixels>, bool)>,
    /// Counts the pictures held back, to end only the one that took too long.
    holds: usize,
    _focus: [Subscription; 2],
}

impl EventEmitter<Ended> for Term {}

impl Focusable for Term {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Term {
    fn new(
        launch: Option<Launch>,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let told = |focused| {
            move |term: &mut Term, _: &mut Window, cx: &mut Context<Term>| {
                if let Some(session) = &term.session
                    && let Some(bytes) = session.engine.focus(focused)
                {
                    session.pty.write(bytes);
                }
                cx.notify();
            }
        };
        Term {
            name: name.into(),
            title: None,
            launch,
            session: None,
            notice: None,
            _focus: [
                cx.on_focus(&focus, window, told(true)),
                cx.on_blur(&focus, window, told(false)),
            ],
            focus,
            grid: Grid::default(),
            colors: None,
            marked: None,
            wheel: 0.,
            held: None,
            dragged: None,
            holds: 0,
        }
    }

    pub fn label(&self) -> SharedString {
        self.title.clone().unwrap_or_else(|| self.name.clone())
    }

    /// The command that runs in it, if one does.
    pub fn running(&self) -> Option<String> {
        self.session.as_ref()?.pty.running()
    }

    /// Fits the terminal to `bounds`, and starts its shell the first time.
    fn fit(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (font, font_size) = font(cx);
        let text = window.text_system();
        let id = text.resolve_font(&font);
        let scale = window.scale_factor();
        // On whole device pixels, neighboring cells meet without a seam.
        let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
        let cell = size(
            snap(text.em_advance(id, font_size).unwrap_or(font_size * 0.6)),
            snap(text.ascent(id, font_size) + text.descent(id, font_size).abs()) + px(1.),
        );
        let origin = point(snap(bounds.origin.x + px(PAD)), snap(bounds.origin.y));
        self.grid = Grid { origin, cell };
        let fits = |room: Pixels, cell: Pixels, least: f32| {
            (room / cell.max(px(1.))).floor().clamp(least, 1000.) as u16
        };
        let whole = |v: Pixels| (f32::from(v) * scale).round() as u16;
        let now = Size {
            cols: fits(bounds.size.width - px(PAD * 2.), cell.width, 2.),
            rows: fits(bounds.size.height, cell.height, 1.),
            cell: (whole(cell.width), whole(cell.height)),
        };
        let colors = colors(cx.theme());
        if let Some(launch) = self.launch.take() {
            match start(&launch, now, &colors) {
                Ok((session, events)) => {
                    self.session = Some(session);
                    self.listen(events, cx);
                }
                Err(e) => self.notice = Some(format!("Cannot start {}: {e}", launch.name()).into()),
            }
        }
        let Some(session) = &mut self.session else {
            return;
        };
        if self.colors != Some(colors) {
            let _ = session.engine.set_colors(&colors);
            self.colors = Some(colors);
        }
        if session.engine.size() != now {
            let _ = session.engine.resize(now);
            session.pty.resize(now);
        }
    }

    fn listen(
        &mut self,
        mut events: futures::channel::mpsc::Receiver<pty::Event>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |term, cx| {
            while let Some(first) = events.next().await {
                let mut batch = vec![first];
                let mut length = 0;
                while length < TURN
                    && let Ok(more) = events.try_recv()
                {
                    if let pty::Event::Output(bytes) = &more {
                        length += bytes.len();
                    }
                    batch.push(more);
                }
                let told = term.update(cx, |term, cx| {
                    for event in batch {
                        term.told(event, cx);
                    }
                });
                if told.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn told(&mut self, event: pty::Event, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        match event {
            pty::Event::Output(bytes) => {
                let was_held = session.engine.held();
                for ask in session.engine.feed(&bytes) {
                    match ask {
                        Ask::Reply(bytes) => session.pty.write(bytes),
                        Ask::Title(title) => {
                            let title = title.trim();
                            self.title = (!title.is_empty()).then(|| title.to_string().into());
                        }
                        Ask::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                    }
                }
                if session.engine.held() && !was_held {
                    self.holds += 1;
                    let hold = self.holds;
                    cx.spawn(async move |term, cx| {
                        cx.background_executor().timer(HOLD).await;
                        let _ = term.update(cx, |term, cx| {
                            if term.holds == hold
                                && let Some(session) = &mut term.session
                            {
                                session.engine.stop_holding();
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                cx.notify();
            }
            pty::Event::Ended(well) => {
                if !well && session.started.elapsed() < AT_ONCE {
                    self.notice =
                        Some(format!("{} ended as soon as it started.", self.name).into());
                    cx.notify();
                } else {
                    cx.emit(Ended);
                }
            }
        }
    }

    /// Sends what the user typed, which also goes back to where the program prints.
    fn send(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else {
            return;
        };
        session.engine.select_none();
        session.engine.scroll_to_end();
        session.pty.write(bytes);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let Modifiers {
            control,
            alt,
            shift,
            platform,
            ..
        } = keystroke.modifiers;
        if platform || event.prefer_character_input {
            return;
        }
        let Some(session) = &mut self.session else {
            return;
        };
        let press = Press {
            key: &keystroke.key,
            text: keystroke.key_char.as_deref(),
            shift,
            control,
            alt,
            held: event.is_held,
        };
        if let Some(bytes) = session.engine.press(press, option_is_alt(cx)) {
            cx.stop_propagation();
            if !bytes.is_empty() {
                self.send(bytes, cx);
            }
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.session.as_ref().and_then(|s| s.engine.selected()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste_clipboard(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, cx);
        }
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            let bytes = session.engine.paste(text);
            self.send(bytes, cx);
        }
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            let _ = session.engine.select_all();
            cx.notify();
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.session {
            let bytes = session.engine.clear();
            session.pty.write(bytes);
            cx.notify();
        }
    }

    /// Tells the program about the mouse. Shift keeps the mouse for selecting.
    fn tell(&mut self, pointer: Pointer, position: Point<Pixels>, modifiers: Modifiers) {
        let at = self.grid.at(position);
        if let Some(session) = &mut self.session {
            let Modifiers {
                shift,
                alt,
                control,
                ..
            } = modifiers;
            let bytes = session.engine.pointer(pointer, at, shift, alt, control);
            session.pty.write(bytes);
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let at = self.grid.at(event.position);
        let Some(session) = &mut self.session else {
            return;
        };
        if session.engine.wants_mouse() && !event.modifiers.shift {
            if let Some(button) = button(event.button) {
                self.held = Some(button);
                self.tell(Pointer::Down(button), event.position, event.modifiers);
            }
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let time = session.started.elapsed();
        if let Err(e) = session.engine.select_from(at, time, DOUBLE_CLICK) {
            eprintln!("beamarium: cannot select in the terminal: {e}");
        }
        self.dragged = Some((event.position, event.modifiers.alt));
        cx.notify();
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, over: bool, cx: &mut Context<Self>) {
        if self.dragged.is_some() {
            let first_past_edge = !self.past_edge();
            self.dragged = Some((event.position, event.modifiers.alt));
            self.drag(cx);
            if first_past_edge && self.past_edge() {
                self.scroll_while_past_edge(cx);
            }
        } else if self.held.is_some()
            || over
                && self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.engine.wants_mouse())
        {
            self.tell(Pointer::Move(self.held), event.position, event.modifiers);
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.dragged.take().is_some() {
            if let Some(session) = &mut self.session {
                let _ = session.engine.select_done();
            }
            cx.notify();
        } else if let Some(button) = self.held.take() {
            self.tell(Pointer::Up(button), event.position, event.modifiers);
        }
    }

    fn drag(&mut self, cx: &mut Context<Self>) {
        if let (Some((position, block)), Some(session)) = (self.dragged, &mut self.session) {
            let _ = session.engine.select_to(self.grid.at(position), block);
            cx.notify();
        }
    }

    /// How many rows to scroll by for where the selection is dragged to.
    fn edge(&self) -> isize {
        let (Some((position, _)), Some(session)) = (self.dragged, &self.session) else {
            return 0;
        };
        let y = self.grid.at(position).y;
        match y {
            y if y < 0. => -1,
            y if y > f64::from(session.engine.size().rows) => 1,
            _ => 0,
        }
    }

    fn past_edge(&self) -> bool {
        self.edge() != 0
    }

    fn scroll_while_past_edge(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |term, cx| {
            loop {
                cx.background_executor().timer(EDGE_SCROLL).await;
                let more = term.update(cx, |term, cx| {
                    let rows = term.edge();
                    if rows != 0
                        && let Some(session) = &mut term.session
                    {
                        session.engine.scroll(rows);
                        term.drag(cx);
                    }
                    rows != 0
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let height = self.grid.cell.height.max(px(1.));
        self.wheel -= event.delta.pixel_delta(height).y / height;
        let rows = self.wheel.trunc();
        self.wheel -= rows;
        let Some(session) = &mut self.session else {
            return;
        };
        if rows == 0. {
            return;
        }
        if session.engine.wants_mouse() && !event.modifiers.shift {
            let button = match rows < 0. {
                true => engine::Button::WheelUp,
                false => engine::Button::WheelDown,
            };
            for _ in 0..rows.abs() as usize {
                self.tell(Pointer::Down(button), event.position, event.modifiers);
            }
            return;
        }
        let bytes = session.engine.scroll(rows as isize);
        session.pty.write(bytes);
        cx.notify();
    }

    /// Where the cursor's cell is.
    fn cursor_bounds(&mut self) -> Option<Bounds<Pixels>> {
        let cursor = self.session.as_mut()?.engine.screen().cursor?;
        Some(cell_bounds(self.grid, cursor.col, cursor.row, 1))
    }

    /// What it shows, for the automation socket.
    #[cfg(debug_assertions)]
    pub fn describe(&self) -> serde_json::Value {
        let session = self.session.as_ref();
        let screen = session.map(|s| s.engine.shown());
        let size = session.map(|s| s.engine.size());
        serde_json::json!({
            "title": self.label(),
            "running": self.running(),
            "notice": self.notice,
            "selected": session.and_then(|s| s.engine.selected()),
            "scrolled": session.is_some_and(|s| s.engine.scrolled().is_some()),
            "size": size.map(|s| [s.cols, s.rows]),
            "cursor": screen.and_then(|s| s.cursor).map(|c| [c.col, c.row]),
            "rows": screen.map(|s| s.rows.iter().map(|r| r.text()).collect::<Vec<_>>()),
            "origin": [f32::from(self.grid.origin.x), f32::from(self.grid.origin.y)],
            "cell": [f32::from(self.grid.cell.width), f32::from(self.grid.cell.height)],
        })
    }
}

impl EntityInputHandler for Term {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.marked.as_ref()?;
        Some(0..marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = item.text() {
            self.paste_text(&text, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.send(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!text.is_empty()).then(|| text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.cursor_bounds()
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for Term {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (term, focus) = (cx.entity(), self.focus.clone());
        let painted = canvas(
            move |bounds, window, cx| {
                term.update(cx, |term, cx| {
                    term.fit(bounds, window, cx);
                    let session = term.session.as_mut()?;
                    Some((
                        session.engine.screen().clone(),
                        session.engine.scrolled(),
                        term.grid,
                        term.marked.clone(),
                    ))
                })
            },
            {
                let term = cx.entity();
                move |bounds, frame, window, cx| {
                    window.handle_input(&focus, ElementInputHandler::new(bounds, term.clone()), cx);
                    let moved = term.downgrade();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            let over = bounds.contains(&event.position);
                            let _ = moved.update(cx, |t, cx| t.mouse_moved(event, over, cx));
                        }
                    });
                    let up = term.downgrade();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = up.update(cx, |t, cx| t.mouse_up(event, cx));
                        }
                    });
                    if let Some((screen, scrolled, grid, marked)) = frame {
                        let focused = focus.is_focused(window) && window.is_window_active();
                        paint(&screen, grid, bounds, focused, marked, window, cx);
                        if let Some((top, part)) = scrolled {
                            paint_scrolled(bounds, top, part, window, cx);
                        }
                    }
                }
            },
        );
        let theme = cx.theme();
        div()
            .id("terminal")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor_text()
            .bg(theme.background)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste_clipboard))
            .on_action(cx.listener(Self::select_all))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(Self::wheel))
            .child(painted.size_full())
            .children(self.notice.clone().map(|notice| {
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .px_2()
                    .py_1()
                    .bg(theme.background)
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(notice)
            }))
    }
}

fn start(
    launch: &Launch,
    size: Size,
    colors: &Colors,
) -> Result<(Session, futures::channel::mpsc::Receiver<pty::Event>), String> {
    let engine = Engine::new(size, colors).map_err(|e| e.to_string())?;
    let (pty, events) = Pty::start(launch, size).map_err(|e| e.to_string())?;
    let session = Session {
        engine,
        pty,
        started: Instant::now(),
    };
    Ok((session, events))
}

fn button(button: MouseButton) -> Option<engine::Button> {
    match button {
        MouseButton::Left => Some(engine::Button::Left),
        MouseButton::Middle => Some(engine::Button::Middle),
        MouseButton::Right => Some(engine::Button::Right),
        MouseButton::Navigate(_) => None,
    }
}

/// Whether Option is the Alt that shells and editors have commands on. On a layout where
/// Option types characters that a program needs, such as `[` on a German one, it types them.
fn option_is_alt(cx: &App) -> bool {
    is_us_layout(cx.keyboard_layout().id())
}

fn is_us_layout(id: &str) -> bool {
    matches!(
        id,
        "com.apple.keylayout.US"
            | "com.apple.keylayout.ABC"
            | "com.apple.keylayout.USInternational-PC"
    )
}

fn font(cx: &App) -> (Font, Pixels) {
    let theme = cx.theme();
    let mut font = gpui::font(theme.mono_font_family.clone());
    // A ligature would draw several cells as one shape.
    let off = ["calt", "liga", "clig"].map(|f| (f.to_string(), 0));
    font.features = FontFeatures(std::sync::Arc::new(off.into()));
    (font, theme.mono_font_size)
}

fn rgb(color: Hsla) -> Rgb {
    let Rgba { r, g, b, .. } = color.into();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    Rgb(byte(r), byte(g), byte(b))
}

fn hsla(color: Rgb) -> Hsla {
    let part = |v: u8| f32::from(v) / 255.;
    Rgba {
        r: part(color.0),
        g: part(color.1),
        b: part(color.2),
        a: 1.,
    }
    .into()
}

/// The theme's colors, as a terminal names them. "White" on a light theme is a gray, since
/// programs print plain text in it.
fn colors(theme: &Theme) -> Colors {
    let (foreground, background) = (rgb(theme.foreground), rgb(theme.background));
    let gray = |part| background.mix(foreground, part);
    let grays = match theme.mode.is_dark() {
        // Black, white, bright black, bright white.
        true => [gray(0.12), gray(0.85), gray(0.5), foreground],
        false => [foreground, gray(0.6), gray(0.7), gray(0.5)],
    };
    let hues = [
        theme.red,
        theme.green,
        theme.yellow,
        theme.blue,
        theme.magenta,
        theme.cyan,
    ]
    .map(rgb);
    let mut named = [foreground; 16];
    (named[0], named[7], named[8], named[15]) = (grays[0], grays[1], grays[2], grays[3]);
    for (i, hue) in hues.into_iter().enumerate() {
        named[1 + i] = hue;
        named[9 + i] = hue.mix(foreground, 0.2);
    }
    Colors {
        foreground,
        background,
        cursor: rgb(theme.caret),
        named,
    }
}

fn cell_bounds(grid: Grid, col: u16, row: u16, cells: u16) -> Bounds<Pixels> {
    let origin = point(
        grid.origin.x + grid.cell.width * f32::from(col),
        grid.origin.y + grid.cell.height * f32::from(row),
    );
    Bounds::new(
        origin,
        size(grid.cell.width * f32::from(cells), grid.cell.height),
    )
}

fn paint(
    screen: &Screen,
    grid: Grid,
    bounds: Bounds<Pixels>,
    focused: bool,
    marked: Option<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let (font, font_size) = font(cx);
    window.paint_quad(fill(bounds, hsla(screen.background)));
    for (y, row) in (0u16..).zip(&screen.rows) {
        for (col, cells, color) in &row.fills {
            window.paint_quad(fill(cell_bounds(grid, *col, y, *cells), hsla(*color)));
        }
        if let Some((from, to)) = row.selected {
            let cells = to.saturating_sub(from) + 1;
            window.paint_quad(fill(
                cell_bounds(grid, from, y, cells),
                cx.theme().selection,
            ));
        }
        for run in &row.runs {
            let at = cell_bounds(grid, run.col, y, 1).origin;
            let force = run.plain.then_some(grid.cell.width);
            paint_text(
                &run.text, &run.look, at, force, &font, font_size, grid, window, cx,
            );
        }
    }
    let Some(cursor) = screen.cursor else { return };
    let at = cell_bounds(grid, cursor.col, cursor.row, 1);
    if let Some(marked) = marked {
        let look = Look {
            color: cursor.color,
            underline: Line::Straight,
            ..Look::default()
        };
        window.paint_quad(fill(
            Bounds::new(
                at.origin,
                size(bounds.right() - at.origin.x, at.size.height),
            ),
            hsla(screen.background),
        ));
        return paint_text(
            &marked, &look, at.origin, None, &font, font_size, grid, window, cx,
        );
    }
    let color = hsla(cursor.color);
    match cursor.shape {
        _ if !focused => {
            window.paint_quad(outline(at, color, gpui::BorderStyle::Solid));
        }
        Shape::Hollow => window.paint_quad(outline(at, color, gpui::BorderStyle::Solid)),
        Shape::Bar => window.paint_quad(fill(
            Bounds::new(at.origin, size(px(2.), at.size.height)),
            color,
        )),
        Shape::Underline => {
            let top = at.origin + point(px(0.), at.size.height - px(2.));
            window.paint_quad(fill(Bounds::new(top, size(at.size.width, px(2.))), color));
        }
        Shape::Block => {
            window.paint_quad(fill(at, color));
            let under = screen
                .rows
                .get(usize::from(cursor.row))
                .and_then(|row| under(row, cursor.col));
            if let Some((text, look)) = under {
                let look = Look {
                    color: screen.background,
                    ..look
                };
                paint_text(
                    &text, &look, at.origin, None, &font, font_size, grid, window, cx,
                );
            }
        }
    }
}

/// The character in column `col`, to draw again on the cursor.
fn under(row: &engine::Row, col: u16) -> Option<(String, Look)> {
    row.runs.iter().find_map(|run| {
        let ahead = usize::from(col.checked_sub(run.col)?);
        match run.plain {
            true => Some((run.text.get(ahead..ahead + 1)?.to_string(), run.look)),
            false => (ahead == 0).then(|| (run.text.clone(), run.look)),
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn paint_text(
    text: &str,
    look: &Look,
    at: Point<Pixels>,
    force: Option<Pixels>,
    font: &Font,
    font_size: Pixels,
    grid: Grid,
    window: &mut Window,
    cx: &mut App,
) {
    let mut font = font.clone();
    if look.bold {
        font.weight = FontWeight::BOLD;
    }
    if look.italic {
        font.style = FontStyle::Italic;
    }
    let color = hsla(look.color);
    let run = TextRun {
        len: text.len(),
        font,
        color,
        background_color: None,
        underline: (look.underline != Line::None).then(|| UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: look.underline == Line::Wavy,
        }),
        strikethrough: look.strike.then(|| StrikethroughStyle {
            thickness: px(1.),
            color: Some(color),
        }),
    };
    let line = window
        .text_system()
        .shape_line(text.to_string().into(), font_size, &[run], force);
    let _ = line.paint(at, grid.cell.height, TextAlign::Left, None, window, cx);
}

/// A thumb at the right edge, for how far back the terminal is scrolled.
fn paint_scrolled(bounds: Bounds<Pixels>, top: f32, part: f32, window: &mut Window, cx: &App) {
    let height = (bounds.size.height * part).max(px(16.));
    let y = (bounds.size.height * top).min(bounds.size.height - height);
    let thumb = Bounds::new(
        point(bounds.right() - px(6.), bounds.origin.y + y),
        size(px(4.), height),
    );
    window.paint_quad(fill(thumb, cx.theme().muted_foreground.opacity(0.5)).corner_radii(px(2.)));
}

/// The panel: its terminals and a tab for each.
pub struct Terminals {
    launch: Launch,
    /// Whether `launch` has the project's own environment, or there is none to wait for.
    ready: bool,
    terms: Vec<(Entity<Term>, Subscription)>,
    active: usize,
}

impl Terminals {
    pub fn new(shell: PathBuf, folder: PathBuf, data_dir: &std::path::Path) -> Self {
        Terminals {
            launch: Launch {
                shell,
                folder,
                env: BTreeMap::new(),
                files: data_dir.join("terminal/zsh"),
            },
            ready: false,
            terms: Vec::new(),
            active: 0,
        }
    }

    /// Takes the environment the project's tools run in, and starts the terminals that
    /// waited for it.
    pub fn set_env(&mut self, env: BTreeMap<String, String>, cx: &mut Context<Self>) {
        if !self.ready {
            self.launch.env = env;
            self.start_waiting(cx);
        }
    }

    fn start_waiting(&mut self, cx: &mut Context<Self>) {
        self.ready = true;
        for (term, _) in &self.terms {
            let launch = self.launch.clone();
            term.update(cx, |term, cx| {
                if term.session.is_none() && term.notice.is_none() {
                    term.launch = Some(launch);
                    cx.notify();
                }
            });
        }
    }

    /// Opens another terminal and gives it the keyboard.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let launch = self.ready.then(|| self.launch.clone());
        let name = self.launch.name();
        let term = cx.new(|cx| Term::new(launch, name, window, cx));
        let ended = cx.subscribe_in(&term, window, |panel, term, _: &Ended, window, cx| {
            panel.remove(term, window, cx)
        });
        self.terms.push((term, ended));
        self.show(self.terms.len() - 1, window, cx);
        if !self.ready {
            cx.spawn(async move |panel, cx| {
                cx.background_executor().timer(ENV_WAIT).await;
                let _ = panel.update(cx, |panel, cx| {
                    if !panel.ready {
                        panel.start_waiting(cx);
                        // A later answer still serves the terminals opened after it.
                        panel.ready = false;
                    }
                });
            })
            .detach();
        }
    }

    /// Gives the keyboard to the terminal on screen, and opens one when there is none.
    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.terms.is_empty() {
            true => self.open(window, cx),
            false => self.show(self.active, window, cx),
        }
    }

    fn show(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((term, _)) = self.terms.get(ix) {
            self.active = ix;
            let focus = term.read(cx).focus.clone();
            window.focus(&focus, cx);
            cx.notify();
        }
    }

    pub fn focused(&self, window: &Window, cx: &App) -> bool {
        self.active_term()
            .is_some_and(|term| term.read(cx).focus.is_focused(window))
    }

    pub fn active_term(&self) -> Option<&Entity<Term>> {
        self.terms.get(self.active).map(|(term, _)| term)
    }

    /// The commands that run in the terminals.
    pub fn running(&self, cx: &App) -> Vec<String> {
        self.terms
            .iter()
            .filter_map(|(term, _)| term.read(cx).running())
            .collect()
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(term) = self.active_term().cloned() {
            self.close(&term, window, cx);
        }
    }

    /// Closes a terminal, and asks first while a command runs in it.
    fn close(&mut self, term: &Entity<Term>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = term.read(cx).running() else {
            return self.remove(term, window, cx);
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &still_running(&[name]),
            Some("Closing the terminal stops it."),
            &["Close Terminal", "Cancel"],
            cx,
        );
        let term = term.clone();
        cx.spawn_in(window, async move |panel, cx| {
            if let Ok(0) = answer.await {
                let _ = panel.update_in(cx, |panel, window, cx| panel.remove(&term, window, cx));
            }
        })
        .detach();
    }

    fn remove(&mut self, term: &Entity<Term>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.terms.iter().position(|(t, _)| t == term) else {
            return;
        };
        let focused = term.read(cx).focus.is_focused(window);
        drop(self.terms.remove(ix));
        // Its shell hangs up now, even while a frame still holds the terminal.
        term.update(cx, |term, _| term.session = None);
        if ix < self.active || self.active >= self.terms.len() {
            self.active = self.active.saturating_sub(1);
        }
        if focused {
            self.show(self.active, window, cx);
        }
        cx.notify();
    }

    pub fn close_all(&mut self, cx: &mut Context<Self>) {
        for (term, _) in std::mem::take(&mut self.terms) {
            term.update(cx, |term, _| term.session = None);
        }
    }

    #[cfg(debug_assertions)]
    pub fn describe(&self, cx: &App) -> serde_json::Value {
        let terms: Vec<_> = self
            .terms
            .iter()
            .map(|(t, _)| t.read(cx).describe())
            .collect();
        serde_json::json!({ "active": self.active, "terminals": terms })
    }
}

/// What a question about closing says is running.
pub fn still_running(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("{one} is still running in a terminal."),
        [first, .., last] if names.len() == 2 => {
            format!("{first} and {last} are still running in terminals.")
        }
        [first, ..] => format!(
            "{first} and {} more commands are still running in terminals.",
            names.len() - 1
        ),
    }
}

impl Render for Terminals {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let tabs = self.terms.iter().enumerate().map(|(ix, (term, _))| {
            let closing = term.clone();
            div()
                .id(("terminal-tab", ix))
                .flex()
                .items_center()
                .gap_1()
                .pl_2()
                .max_w(px(220.))
                .rounded(px(4.))
                .text_xs()
                .text_color(theme.muted_foreground)
                .when(ix == self.active, |d| {
                    d.bg(theme.secondary).text_color(theme.foreground)
                })
                .on_click(cx.listener(move |panel, _, window, cx| panel.show(ix, window, cx)))
                .child(div().min_w_0().truncate().child(term.read(cx).label()))
                .child(
                    Button::new(("terminal-close", ix))
                        .label("×")
                        .tooltip("Close this terminal")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |panel, _, window, cx| {
                            cx.stop_propagation();
                            panel.close(&closing, window, cx)
                        })),
                )
        });
        let strip = div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_1()
            .pb_1()
            .children(tabs)
            .child(
                Button::new("terminal-new")
                    .label("+")
                    .tooltip("New terminal")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|panel, _, window, cx| panel.open(window, cx))),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(strip)
            .child(match self.active_term() {
                Some(term) => div().flex_1().min_h_0().child(term.clone()),
                None => div()
                    .px_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No terminal is open. + opens one."),
            })
    }
}

/// The terminal's own keys. Keys that the app or the window has elsewhere, such as F9 and
/// Tab, go to the program.
pub fn bindings() -> Vec<gpui::KeyBinding> {
    use gpui::{KeyBinding, NoAction};
    vec![
        KeyBinding::new("cmd-c", Copy, Some(CONTEXT)),
        KeyBinding::new("cmd-v", Paste, Some(CONTEXT)),
        KeyBinding::new("cmd-a", SelectAll, Some(CONTEXT)),
        KeyBinding::new("cmd-k", ClearTerminal, Some(CONTEXT)),
        KeyBinding::new("cmd-t", NewTerminal, Some(CONTEXT)),
        KeyBinding::new("f9", NoAction {}, Some(CONTEXT)),
        KeyBinding::new("tab", NoAction {}, Some(CONTEXT)),
        KeyBinding::new("shift-tab", NoAction {}, Some(CONTEXT)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_what_runs() {
        let names = ["mix", "vim", "htop"].map(String::from);
        assert_eq!(
            still_running(&names[..1]),
            "mix is still running in a terminal."
        );
        assert_eq!(
            still_running(&names[..2]),
            "mix and vim are still running in terminals."
        );
        assert_eq!(
            still_running(&names),
            "mix and 2 more commands are still running in terminals."
        );
    }

    #[test]
    fn tab_and_f9_are_left_to_the_program() {
        use gpui::{KeyBinding, KeyContext, Keymap, Keystroke};
        let mut keymap = Keymap::default();
        keymap.add_bindings([
            KeyBinding::new("tab", SelectAll, Some("Root")),
            KeyBinding::new("f9", SelectAll, None),
        ]);
        keymap.add_bindings(bindings());
        let context = |name: &str| KeyContext::parse(name).unwrap();
        for key in ["tab", "f9"] {
            let taken = |contexts: &[KeyContext]| {
                let typed = [Keystroke::parse(key).unwrap()];
                !keymap.bindings_for_input(&typed, contexts).0.is_empty()
            };
            assert!(taken(&[context("Root")]), "{key}");
            assert!(!taken(&[context("Root"), context(CONTEXT)]), "{key}");
        }
    }

    #[test]
    fn the_character_under_the_cursor_is_found_in_its_run() {
        let run = |col, text: &str, plain| engine::Run {
            col,
            text: text.into(),
            look: Look::default(),
            plain,
        };
        let row = engine::Row {
            runs: vec![run(0, "ab", true), run(2, "你", false), run(5, "c", true)],
            ..Default::default()
        };
        let at = |col| under(&row, col).map(|(text, _)| text);
        assert_eq!(at(1).as_deref(), Some("b"));
        assert_eq!(at(2).as_deref(), Some("你"));
        assert_eq!(at(3), None);
        assert_eq!(at(5).as_deref(), Some("c"));
        assert_eq!(at(6), None);
    }
}
