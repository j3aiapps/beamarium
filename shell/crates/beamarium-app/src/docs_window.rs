//! The Docs panel in a window of its own. The window sticks to the main window's right
//! edge and goes with it, until it is dragged away. Dropped near that edge again, it sticks
//! again. AppKit keeps a stuck window with the main one as its child window; this module
//! decides when it is stuck and puts it beside the main window when that one changes size.

use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, px, size,
};
use gpui_component::{ActiveTheme as _, Root};

use crate::Workspace;
use crate::docs::DocsPanel;

/// The space between the main window and the docs window stuck to it, as macOS leaves
/// between tiled windows, so each shows its own border and shadow.
const GAP: f64 = 8.;
/// A docs window dropped with its left edge and its top this close to where it sticks,
/// sticks.
const SNAP: f64 = 32.;
/// How long a moved docs window must rest before it sticks or lets go, so a drag that
/// passes the edge does not stop there.
const SETTLE: Duration = Duration::from_millis(250);
/// How wide the docs window opens the first time.
pub const WIDTH: f32 = 380.;

/// A window's frame in AppKit's screen coordinates, whose origin is the bottom left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The frame of a docs window `width` wide stuck to `main`'s right edge: top to top, and as
/// tall.
pub fn beside(main: Frame, width: f64) -> Frame {
    Frame {
        x: main.x + main.width + GAP,
        y: main.y,
        width,
        height: main.height,
    }
}

/// Whether `docs` rests close enough to where `beside` puts it to stick there.
pub fn near(main: Frame, docs: Frame) -> bool {
    let left = docs.x - (main.x + main.width + GAP);
    let top = (docs.y + docs.height) - (main.y + main.height);
    left.abs() <= SNAP && top.abs() <= SNAP
}

/// The root view of the docs window.
pub struct DocsWindow {
    docs: Entity<DocsPanel>,
    main: AnyWindowHandle,
    /// Whether the window is stuck to the main one.
    pub attached: bool,
    /// Where the window was after its last move, for automation.
    pub last: Option<Frame>,
    /// Counts the window's moves, so only the last one settles.
    moves: u64,
    _moved: Subscription,
}

impl DocsWindow {
    /// Opens the docs window beside `main`, stuck to it.
    pub fn open(
        docs: Entity<DocsPanel>,
        workspace: Entity<Workspace>,
        width: f32,
        main: &mut Window,
        cx: &mut App,
    ) -> Option<(AnyWindowHandle, Entity<DocsWindow>)> {
        let main_handle = main.window_handle();
        let main_window = appkit::of(main)?;
        let main_frame = appkit::frame(&main_window);
        let mut view = None;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(width), px(main_frame.height as f32)),
                cx,
            ))),
            window_min_size: Some(size(px(260.), px(200.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Docs".into()),
                ..Default::default()
            }),
            // The editor keeps the keyboard.
            focus: false,
            ..Default::default()
        };
        let handle = cx
            .open_window(options, |window, cx| {
                window.on_window_should_close(cx, move |window, cx| {
                    Self::let_go(window);
                    workspace.update(cx, |ws, cx| ws.docs_window_closed(cx));
                    true
                });
                let entity = cx.new(|cx| DocsWindow {
                    docs,
                    main: main_handle,
                    attached: true,
                    last: None,
                    moves: 0,
                    _moved: cx.observe_window_bounds(window, Self::moved),
                });
                view = Some(entity.clone());
                cx.new(|cx| Root::new(entity, window, cx))
            })
            .ok()?;
        let own = handle
            .update(cx, |_, window, _| appkit::of(window))
            .ok()??;
        appkit::later(cx, move || {
            appkit::set_frame(&own, beside(main_frame, f64::from(width)));
            appkit::hold(&main_window, &own);
        });
        Some((handle.into(), view?))
    }

    /// The main window moved or changed size: a stuck docs window goes beside it again.
    pub fn main_changed(&mut self, main: Frame, window: &mut Window, cx: &mut App) {
        if let (true, Some(own)) = (self.attached, appkit::of(window)) {
            let to = beside(main, appkit::frame(&own).width);
            appkit::later(cx, move || appkit::set_frame(&own, to));
        }
    }

    /// The docs window moved. Once it rests, it sticks if it is near the main window's edge
    /// and lets go if it is not.
    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.moves += 1;
        self.last = Self::frame(window);
        let moves = self.moves;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.moves == moves {
                    this.settle(window, cx);
                }
            });
        })
        .detach();
    }

    fn settle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let main = self.main.update(cx, |_, main, _| appkit::of(main));
        let (Some(own), Ok(Some(main))) = (appkit::of(window), main) else {
            return;
        };
        let (main_frame, own_frame) = (appkit::frame(&main), appkit::frame(&own));
        self.attached = near(main_frame, own_frame);
        let attached = self.attached;
        appkit::later(cx, move || {
            if attached {
                appkit::set_frame(&own, beside(main_frame, own_frame.width));
                appkit::hold(&main, &own);
            } else {
                appkit::release(&main, &own);
            }
        });
        cx.notify();
    }

    /// Ends the hold the main window has on this one, before it closes.
    pub fn let_go(window: &Window) {
        if let Some(own) = appkit::of(window) {
            appkit::orphan(&own);
        }
    }

    /// A window's frame.
    pub fn frame(window: &Window) -> Option<Frame> {
        appkit::of(window).map(|w| appkit::frame(&w))
    }

    /// Moves a window by an offset, as a drag would, for automation.
    pub fn nudge(window: &Window, dx: f64, dy: f64, cx: &mut App) {
        if let Some(own) = appkit::of(window) {
            let f = appkit::frame(&own);
            let to = Frame {
                x: f.x + dx,
                y: f.y + dy,
                ..f
            };
            appkit::later(cx, move || appkit::set_frame(&own, to));
        }
    }
}

impl Render for DocsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .pt_2()
            .bg(theme.sidebar)
            .text_color(theme.foreground)
            .child(self.docs.clone())
    }
}

/// The few AppKit calls gpui has no name for, on the `NSWindow` of a gpui window.
mod appkit {
    use gpui::{App, Window};
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{Encode, Encoding, msg_send};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::Frame;

    /// A retained `NSWindow`.
    pub type NsWindow = Retained<AnyObject>;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    }
    // SAFETY: `Rect` has the layout of `CGRect`: a `CGPoint` then a `CGSize`, four `f64`s.
    unsafe impl Encode for Rect {
        const ENCODING: Encoding = Encoding::Struct(
            "CGRect",
            &[
                Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]),
                Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]),
            ],
        );
    }

    /// The `NSWindow` of a gpui window.
    pub fn of(window: &Window) -> Option<NsWindow> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return None;
        };
        // SAFETY: the handle borrows a live NSView owned by `window`, `window` is a plain
        // getter, and retaining its result keeps the NSWindow alive for the caller.
        unsafe {
            let view: &AnyObject = appkit.ns_view.cast().as_ref();
            let ns_window: *mut AnyObject = msg_send![view, window];
            Retained::retain(ns_window)
        }
    }

    /// Runs `change` once the current update has ended. A change to a window makes AppKit
    /// call gpui back at once, and gpui drops that call while an update is running, so the
    /// window would keep its old size and its observers would not hear of the move.
    pub fn later(cx: &mut App, change: impl FnOnce() + 'static) {
        cx.spawn(async move |_| change()).detach();
    }

    pub fn frame(window: &NsWindow) -> Frame {
        // SAFETY: `frame` is a getter that returns a `CGRect`.
        let r: Rect = unsafe { msg_send![&**window, frame] };
        Frame {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    }

    pub fn set_frame(window: &NsWindow, to: Frame) {
        let rect = Rect {
            x: to.x,
            y: to.y,
            width: to.width,
            height: to.height,
        };
        // SAFETY: `setFrame:display:` takes a `CGRect` and a `BOOL`.
        let _: () = unsafe { msg_send![&**window, setFrame: rect, display: true] };
    }

    /// Makes `docs` a child window of `main`, above it, so it moves when `main` moves.
    pub fn hold(main: &NsWindow, docs: &NsWindow) {
        // SAFETY: both are live windows. `parentWindow` is a getter, and
        // `addChildWindow:ordered:` takes a window and `NSWindowAbove`, which is 1.
        unsafe {
            let parent: *mut AnyObject = msg_send![&**docs, parentWindow];
            if parent.is_null() {
                let _: () = msg_send![&**main, addChildWindow: &**docs, ordered: 1isize];
            }
        }
    }

    /// Takes `docs` from whichever window holds it.
    pub fn orphan(docs: &NsWindow) {
        // SAFETY: `parentWindow` is a getter, and its result is a live window or null.
        unsafe {
            let parent: *mut AnyObject = msg_send![&**docs, parentWindow];
            if let Some(parent) = parent.as_ref() {
                let _: () = msg_send![parent, removeChildWindow: &**docs];
            }
        }
    }

    /// Lets `docs` go, so it stays where it is when `main` moves.
    pub fn release(main: &NsWindow, docs: &NsWindow) {
        // SAFETY: both are live windows, and removing a window that is not a child does
        // nothing.
        let _: () = unsafe { msg_send![&**main, removeChildWindow: &**docs] };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Frame = Frame {
        x: 100.,
        y: 200.,
        width: 1200.,
        height: 800.,
    };

    #[test]
    fn a_stuck_window_is_right_of_the_main_one_top_to_top_and_as_tall() {
        let docs = beside(MAIN, 380.);
        assert_eq!(
            (docs.x, docs.y, docs.width, docs.height),
            (1308., 200., 380., 800.)
        );
        assert!(near(MAIN, docs));
    }

    #[test]
    fn a_window_dropped_near_the_edge_sticks_and_one_dragged_away_does_not() {
        let at = |dx: f64, dy: f64| Frame {
            x: 1308. + dx,
            y: 200. + dy,
            ..beside(MAIN, 380.)
        };
        assert!(near(MAIN, at(30., -20.)));
        assert!(!near(MAIN, at(60., 0.)));
        assert!(!near(MAIN, at(0., 200.)));
        // A shorter window sticks by its top, which is where the two line up.
        let short = Frame {
            y: 600.,
            height: 400.,
            ..beside(MAIN, 380.)
        };
        assert!(near(MAIN, short));
    }
}
