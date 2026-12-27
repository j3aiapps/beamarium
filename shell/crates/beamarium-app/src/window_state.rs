//! What the app remembers about its windows from one launch to the next: where the main
//! window was and how big, how big the panes were, and whether the Docs panel floated. It
//! is written when the app quits and read when it opens.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::pane_sizes::Sizes;

/// How the main window filled the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Windowed,
    Maximized,
    Fullscreen,
}

/// A rectangle on the desktop, in points from the main display's top left corner.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowState {
    /// The main window's frame, or the frame it returns to from Maximized or Fullscreen.
    pub main: Option<Rect>,
    pub mode: Mode,
    pub panes: Sizes,
    /// Whether the bottom pane showed the Console.
    pub console_tab: bool,
    /// Whether the right-hand pane showed Docs.
    pub docs_tab: bool,
    /// Whether the Docs panel was in its own window.
    pub docs_window: bool,
    /// How wide the docs window was when it was last open.
    pub docs_width: Option<f32>,
}

impl WindowState {
    /// The state saved at `path`. A missing or unreadable file gives the defaults.
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Writes the state to `path` whole, so a crash mid-write leaves the old file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let part = path.with_extension("json.part");
        std::fs::write(&part, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(part, path)
    }

    /// The saved frame, if a window opened there could be reached on one of `displays`.
    /// A display that was unplugged since must not leave the window off screen.
    pub fn frame_on(&self, displays: &[Rect]) -> Option<Rect> {
        /// How much of the window's top strip, where the title bar is, must show.
        const REACH: (f32, f32) = (120., 28.);
        let frame = self.main?;
        let sane = frame.width >= 200. && frame.height >= 100.;
        let reachable = displays.iter().any(|d| {
            let across = (frame.x + frame.width).min(d.x + d.width) - frame.x.max(d.x);
            let down = (frame.y + REACH.1).min(d.y + d.height) - frame.y.max(d.y);
            across >= REACH.0 && down >= REACH.1
        });
        (sane && reachable).then_some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: Rect = Rect {
        x: 0.,
        y: 0.,
        width: 1512.,
        height: 982.,
    };

    fn at(x: f32, y: f32) -> WindowState {
        WindowState {
            main: Some(Rect {
                x,
                y,
                width: 1200.,
                height: 800.,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn the_state_comes_back_from_its_file() {
        let path = std::env::temp_dir().join(format!("bm-window-{}.json", std::process::id()));
        let mut state = at(40., 60.);
        state.mode = Mode::Maximized;
        state.panes.right = 512.;
        state.docs_window = true;
        state.docs_width = Some(640.);
        state.save(&path).unwrap();
        assert_eq!(WindowState::load(&path), state);
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(WindowState::load(&path), WindowState::default());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_frame_is_restored_only_where_its_title_bar_can_be_reached() {
        assert!(at(40., 60.).frame_on(&[DISPLAY]).is_some());
        // Partly off the right edge, with enough of the title bar left to grab.
        assert!(at(1300., 60.).frame_on(&[DISPLAY]).is_some());
        // On a second display that is gone.
        assert!(at(1600., 60.).frame_on(&[DISPLAY]).is_none());
        let second = Rect {
            x: 1512.,
            ..DISPLAY
        };
        assert!(at(1600., 60.).frame_on(&[DISPLAY, second]).is_some());
        // Below the bottom of the screen.
        assert!(at(40., 975.).frame_on(&[DISPLAY]).is_none());
        assert!(WindowState::default().frame_on(&[DISPLAY]).is_none());
    }
}
