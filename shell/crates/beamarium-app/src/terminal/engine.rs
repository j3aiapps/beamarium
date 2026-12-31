//! The terminal itself: what a program printed, turned into rows of styled text, and what
//! the user pressed, turned into the bytes a program expects. Ghostty's library does both.
//! This is the only file that uses it.

use std::time::Duration;

use ghostty_vt::key::{self, KittyKeyFlags, Mods, OptionAsAlt};
use ghostty_vt::render::{CellIterator, CursorVisualStyle, Dirty, RenderState, RowIterator};
use ghostty_vt::screen::{CellWide, Screen as Which};
use ghostty_vt::selection::gesture::{DragEvent, Geometry, Gesture, PressEvent, ReleaseEvent};
use ghostty_vt::selection::{FormatOptions, Selection};
use ghostty_vt::style::{Palette, PaletteIndex, RgbColor, Underline};
use ghostty_vt::terminal::{ClipboardLocation, Mode, Point, PointCoordinate, ScrollViewport};
use ghostty_vt::{Error, Event, Terminal, TerminalOptions, focus, mouse, paste};

use super::pty::Size;

/// The most scrollback a terminal keeps, in bytes.
const SCROLLBACK: usize = 32 * 1024 * 1024;

/// A cell's side in the units positions reach the library in, so that a cell's real width
/// need not be a whole number.
const UNIT: f64 = 100.;

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `self` with `part` of `other` in it, from 0 to 1.
    pub fn mix(self, other: Rgb, part: f32) -> Rgb {
        let of = |a: u8, b: u8| (f32::from(a) * (1. - part) + f32::from(b) * part).round() as u8;
        Rgb(
            of(self.0, other.0),
            of(self.1, other.1),
            of(self.2, other.2),
        )
    }
}

impl From<RgbColor> for Rgb {
    fn from(c: RgbColor) -> Self {
        Rgb(c.r, c.g, c.b)
    }
}

impl From<Rgb> for RgbColor {
    fn from(c: Rgb) -> Self {
        RgbColor {
            r: c.0,
            g: c.1,
            b: c.2,
        }
    }
}

/// The colors a program gets unless it asks for its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    pub named: [Rgb; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Line {
    #[default]
    None,
    Straight,
    Wavy,
}

/// How a run of text looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    pub color: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: Line,
    pub strike: bool,
}

/// Text that starts at a column. Every character of a `plain` run is one cell wide. Any
/// other run is one character, however wide.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub col: u16,
    pub text: String,
    pub look: Look,
    pub plain: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    pub runs: Vec<Run>,
    /// Backgrounds that are not the terminal's own: a column, how many cells, the color.
    pub fills: Vec<(u16, u16, Rgb)>,
    /// The first and last selected column.
    pub selected: Option<(u16, u16)>,
}

impl Row {
    #[cfg(any(test, debug_assertions))]
    pub fn text(&self) -> String {
        let mut text = String::new();
        let mut at = 0;
        for run in &self.runs {
            text.extend(std::iter::repeat_n(' ', run.col.saturating_sub(at).into()));
            text += &run.text;
            at = run.col
                + match run.plain {
                    true => run.text.chars().count() as u16,
                    false => 1,
                };
        }
        text.trim_end().to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Block,
    Hollow,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub shape: Shape,
    pub color: Rgb,
}

/// What to draw.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Screen {
    pub rows: Vec<Row>,
    pub background: Rgb,
    pub cursor: Option<Cursor>,
}

/// What a program's output asks of the app.
#[derive(Debug, PartialEq, Eq)]
pub enum Ask {
    /// Send these bytes to the program.
    Reply(Vec<u8>),
    Title(String),
    /// Put this text on the clipboard.
    Copy(String),
}

/// A key press, by gpui's names.
#[derive(Debug, Clone, Copy)]
pub struct Press<'a> {
    pub key: &'a str,
    /// What it types without Control.
    pub text: Option<&'a str>,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub held: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    Down(Button),
    Up(Button),
    Move(Option<Button>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

/// A place on the terminal, in cells from its top left corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct At {
    pub x: f64,
    pub y: f64,
}

pub struct Engine {
    term: Terminal,
    size: Size,
    render: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    keys: key::Encoder,
    mouse: mouse::Encoder,
    gesture: Gesture,
    screen: Screen,
}

impl Engine {
    pub fn new(size: Size, colors: &Colors) -> Result<Self> {
        let mut term = Terminal::new(TerminalOptions {
            cols: size.cols,
            rows: size.rows,
            max_scrollback: SCROLLBACK,
        })?;
        term.set_xtversion(Some(format!("Beamarium {}", env!("CARGO_PKG_VERSION"))));
        let mut engine = Engine {
            term,
            size,
            render: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            keys: key::Encoder::new()?,
            mouse: mouse::Encoder::new()?,
            gesture: Gesture::new()?,
            screen: Screen::default(),
        };
        engine.set_colors(colors)?;
        engine.resize(size)?;
        Ok(engine)
    }

    pub fn set_colors(&mut self, colors: &Colors) -> Result<()> {
        let mut palette = Palette::default();
        for (i, color) in colors.named.iter().enumerate() {
            palette.set(PaletteIndex(i as u8), (*color).into());
        }
        self.term
            .set_default_fg_color(Some(colors.foreground.into()))?
            .set_default_bg_color(Some(colors.background.into()))?
            .set_default_cursor_color(Some(colors.cursor.into()))?
            .set_default_color_palette(Some(palette))?;
        Ok(())
    }

    pub fn resize(&mut self, size: Size) -> Result<()> {
        self.size = size;
        let (width, height) = (size.cell.0.max(1).into(), size.cell.1.max(1).into());
        self.term.resize(size.cols, size.rows, width, height)
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// The rows last read.
    #[cfg(debug_assertions)]
    pub fn shown(&self) -> &Screen {
        &self.screen
    }

    /// Takes in what a program printed.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Ask> {
        self.term.vt_write(bytes);
        self.term.events().filter_map(ask).collect()
    }

    /// Whether the program is part way through a picture that it wants shown whole.
    pub fn held(&self) -> bool {
        self.term.mode(Mode::SYNC_OUTPUT).unwrap_or(false)
    }

    /// Shows what there is of a picture that takes too long.
    pub fn stop_holding(&mut self) {
        let _ = self.term.set_mode(Mode::SYNC_OUTPUT, false);
    }

    /// The rows on screen, read again where they changed. While a picture is held, these
    /// are the ones from before it.
    pub fn screen(&mut self) -> &Screen {
        let wait = self.held() && !self.screen.rows.is_empty();
        if !wait && let Err(e) = self.read_screen() {
            eprintln!("beamarium: cannot read the terminal: {e}");
        }
        &self.screen
    }

    fn read_screen(&mut self) -> Result<()> {
        let snapshot = self.render.update(&self.term)?;
        let count = usize::from(snapshot.rows()?);
        let colors = snapshot.colors()?;
        let dirty = snapshot.dirty()?;
        let all = dirty == Dirty::Full || self.screen.rows.len() != count;
        self.screen.rows.resize_with(count, Row::default);
        self.screen.background = colors.background.into();
        let shown = snapshot.cursor()?;
        self.screen.cursor = match shown.viewport {
            Some(at) if shown.visible => Some(Cursor {
                // On the second half of a wide character, the cursor covers all of it.
                col: at.x - u16::from(at.at_wide_tail),
                row: at.y,
                shape: match shown.visual_style {
                    CursorVisualStyle::Bar => Shape::Bar,
                    CursorVisualStyle::Underline => Shape::Underline,
                    CursorVisualStyle::BlockHollow => Shape::Hollow,
                    _ => Shape::Block,
                },
                color: colors.cursor.unwrap_or(colors.foreground).into(),
            }),
            _ => None,
        };
        if all || dirty != Dirty::Clean {
            let mut rows = self.rows.update(&snapshot)?;
            let mut n = 0;
            while let Some(row) = rows.next() {
                let Some(out) = self.screen.rows.get_mut(n) else {
                    break;
                };
                n += 1;
                if !all && !row.dirty()? {
                    continue;
                }
                let base = (colors.foreground.into(), colors.background.into());
                *out = read_row(&mut self.cells, row, base)?;
            }
        }
        snapshot.clean()
    }

    /// The bytes a key press sends, or `None` when what it types should come as text, so
    /// that an input method can have it first.
    pub fn press(&mut self, press: Press, option_is_alt: bool) -> Option<Vec<u8>> {
        let types = press.text.is_some_and(|t| !t.chars().any(char::is_control));
        let named = named_key(press.key);
        let alt = press.alt && (option_is_alt || named.is_some());
        let every_key = || {
            self.term
                .kitty_keyboard_flags()
                .is_ok_and(|flags| flags.contains(KittyKeyFlags::REPORT_ALL))
        };
        if types && !press.control && !alt && named.is_none() && !every_key() {
            return None;
        }
        let mut mods = Mods::empty();
        mods.set(Mods::SHIFT, press.shift);
        mods.set(Mods::CTRL, press.control);
        mods.set(Mods::ALT, alt);
        let letter = Some(press.key).filter(|k| k.chars().count() == 1);
        // With Option as Alt, the key's own letter counts, not the symbol Option makes.
        let text = match letter {
            Some(letter) if alt || press.text.is_none() => Some(match press.shift {
                true => letter.to_uppercase(),
                false => letter.to_string(),
            }),
            Some(_) => press.text.filter(|_| types).map(str::to_string),
            None => (press.key == "space").then(|| " ".to_string()),
        };
        let mut event = key::Event::new().ok()?;
        event
            .set_action(match press.held {
                true => key::Action::Repeat,
                false => key::Action::Press,
            })
            .set_key(
                named
                    .or_else(|| letter_key(press.key))
                    .unwrap_or(key::Key::Unidentified),
            )
            .set_mods(mods)
            .set_utf8(text);
        if let Some(c) = letter.and_then(|k| k.chars().next()) {
            event.set_unshifted_codepoint(c);
        }
        let mut bytes = Vec::new();
        self.keys
            .set_options_from_terminal(&self.term)
            .set_macos_option_as_alt(match option_is_alt {
                true => OptionAsAlt::True,
                false => OptionAsAlt::False,
            })
            .encode_to_vec(&event, &mut bytes)
            .ok()?;
        Some(bytes)
    }

    /// The bytes that paste `text`.
    pub fn paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self.term.mode(Mode::BRACKETED_PASTE).unwrap_or(false);
        let mut data = text.replace("\r\n", "\n").into_bytes();
        let mut out = vec![0; data.len() + 16];
        match paste::encode(&mut data, bracketed, &mut out) {
            Ok(n) => {
                out.truncate(n);
                out
            }
            Err(_) => Vec::new(),
        }
    }

    /// The bytes that tell the program it got or lost the keyboard, when it wants to know.
    pub fn focus(&self, focused: bool) -> Option<Vec<u8>> {
        if !self.term.mode(Mode::FOCUS_EVENT).unwrap_or(false) {
            return None;
        }
        let event = match focused {
            true => focus::Event::Gained,
            false => focus::Event::Lost,
        };
        let mut out = [0; 8];
        let n = event.encode(&mut out).ok()?;
        Some(out[..n].to_vec())
    }

    /// Whether the program wants the mouse for itself.
    pub fn wants_mouse(&self) -> bool {
        self.term.is_mouse_tracking().unwrap_or(false)
    }

    /// The bytes that tell the program what the mouse did.
    pub fn pointer(
        &mut self,
        pointer: Pointer,
        at: At,
        shift: bool,
        alt: bool,
        ctrl: bool,
    ) -> Vec<u8> {
        let (cell_width, cell_height) = (
            u32::from(self.size.cell.0.max(1)),
            u32::from(self.size.cell.1.max(1)),
        );
        let (action, button) = match pointer {
            Pointer::Down(button) => (mouse::Action::Press, Some(button)),
            Pointer::Up(button) => (mouse::Action::Release, Some(button)),
            Pointer::Move(button) => (mouse::Action::Motion, button),
        };
        let mut mods = Mods::empty();
        mods.set(Mods::SHIFT, shift);
        mods.set(Mods::ALT, alt);
        mods.set(Mods::CTRL, ctrl);
        let mut bytes = Vec::new();
        let Ok(mut event) = mouse::Event::new() else {
            return bytes;
        };
        event
            .set_action(action)
            .set_button(button.map(|b| match b {
                Button::Left => mouse::Button::Left,
                Button::Middle => mouse::Button::Middle,
                Button::Right => mouse::Button::Right,
                Button::WheelUp => mouse::Button::Four,
                Button::WheelDown => mouse::Button::Five,
            }))
            .set_mods(mods)
            .set_position(mouse::Position {
                x: (at.x * f64::from(cell_width)) as f32,
                y: (at.y * f64::from(cell_height)) as f32,
            });
        let _ = self
            .mouse
            .set_options_from_terminal(&self.term)
            .set_size(mouse::EncoderSize {
                screen_width: cell_width * u32::from(self.size.cols),
                screen_height: cell_height * u32::from(self.size.rows),
                cell_width,
                cell_height,
                padding_top: 0,
                padding_bottom: 0,
                padding_right: 0,
                padding_left: 0,
            })
            .set_any_button_pressed(button.is_some())
            .set_track_last_cell(true)
            .encode_to_vec(&event, &mut bytes);
        bytes
    }

    /// Scrolls by `rows`, up when negative. A full-screen program has no scrollback, so it
    /// gets arrow keys instead, which this returns.
    pub fn scroll(&mut self, rows: isize) -> Vec<u8> {
        let full_screen = self.term.active_screen() == Ok(Which::Alternate);
        if !full_screen {
            self.term.scroll_viewport(ScrollViewport::Delta(rows));
            return Vec::new();
        }
        if !self.term.mode(Mode::ALT_SCROLL).unwrap_or(false) {
            return Vec::new();
        }
        let press = Press {
            key: if rows < 0 { "up" } else { "down" },
            text: None,
            shift: false,
            control: false,
            alt: false,
            held: false,
        };
        let one = self.press(press, false).unwrap_or_default();
        one.repeat(rows.unsigned_abs())
    }

    /// Goes back to where the program prints.
    pub fn scroll_to_end(&mut self) {
        self.term.scroll_viewport(ScrollViewport::Bottom);
    }

    /// How far down the rows on screen are among all rows, and what part of them they are,
    /// from 0 to 1. `None` at the end, where there is nothing to say.
    pub fn scrolled(&self) -> Option<(f32, f32)> {
        if self.term.is_viewport_active().unwrap_or(true) {
            return None;
        }
        let bar = self.term.scrollbar().ok()?;
        let total = bar.total.max(1) as f32;
        Some((bar.offset as f32 / total, bar.len as f32 / total))
    }

    fn point(&self, at: At) -> Point {
        let clamp = |v: f64, n: u16| v.clamp(0., f64::from(n.saturating_sub(1))) as u16;
        Point::Viewport(PointCoordinate {
            x: clamp(at.x, self.size.cols),
            y: clamp(at.y, self.size.rows).into(),
        })
    }

    /// Starts a selection. A second press selects a word and a third a line, when `time`,
    /// which counts from any fixed moment, is soon after the last.
    pub fn select_from(&mut self, at: At, time: Duration, double_click: Duration) -> Result<()> {
        let cell = self.term.grid_ref(self.point(at))?;
        let mut event = PressEvent::new()?;
        event
            .set_position(at.x * UNIT, at.y * UNIT)?
            .set_repeat_distance(UNIT)?
            .set_time(time)?
            .set_repeat_interval(double_click)?;
        let selection = event.apply(&mut self.gesture, &self.term, cell)?;
        self.term.set_selection(selection.as_ref())?;
        Ok(())
    }

    pub fn select_to(&mut self, at: At, block: bool) -> Result<()> {
        let cell = self.term.grid_ref(self.point(at))?;
        let mut event = DragEvent::new()?;
        event
            .set_position(at.x * UNIT, at.y * UNIT)?
            .set_rectangle(block)?;
        let geometry = Geometry {
            columns: self.size.cols.into(),
            cell_width: UNIT as u32,
            padding_left: 0,
            screen_height: u32::from(self.size.rows) * UNIT as u32,
        };
        let selection = event.apply(&mut self.gesture, &self.term, cell, geometry)?;
        self.term.set_selection(selection.as_ref())?;
        Ok(())
    }

    pub fn select_done(&mut self) -> Result<()> {
        ReleaseEvent::new()?.apply(&mut self.gesture, &self.term, None)
    }

    pub fn select_all(&mut self) -> Result<()> {
        let all: Option<Selection> = self.term.select_all()?;
        self.term.set_selection(all.as_ref())?;
        Ok(())
    }

    pub fn select_none(&mut self) {
        let _ = self.term.set_selection(None);
    }

    /// The selected text, with a line that wrapped as one line.
    pub fn selected(&self) -> Option<String> {
        let options = FormatOptions::new().with_unwrap(true).with_trim(true);
        let bytes = self.term.format_selection_alloc(options).ok()??;
        Some(String::from_utf8_lossy(&bytes).into_owned()).filter(|text| !text.is_empty())
    }

    /// Drops what was printed so far, and returns the bytes that ask the shell for a new
    /// prompt. A full-screen program keeps its screen.
    pub fn clear(&mut self) -> Vec<u8> {
        if self.term.active_screen() == Ok(Which::Alternate) {
            return Vec::new();
        }
        self.select_none();
        self.term.vt_write(b"\x1b[H\x1b[2J\x1b[3J");
        vec![0x0c]
    }
}

fn ask(event: Event) -> Option<Ask> {
    match event {
        Event::PtyWrite(bytes) => Some(Ask::Reply(bytes)),
        Event::TitleChanged(title) => Some(Ask::Title(title)),
        Event::ClipboardWrite(write) if write.location == ClipboardLocation::Standard => write
            .contents
            .into_iter()
            .find(|c| c.mime.starts_with("text/plain"))
            .and_then(|c| String::from_utf8(c.data).ok())
            .filter(|text| !text.is_empty())
            .map(Ask::Copy),
        _ => None,
    }
}

fn read_row(
    cells: &mut CellIterator,
    row: &ghostty_vt::render::RowIteration,
    (foreground, background): (Rgb, Rgb),
) -> Result<Row> {
    let mut out = Row {
        selected: row.selection()?.map(|s| (s.start_x, s.end_x)),
        ..Row::default()
    };
    let mut cells = cells.update(row)?;
    let mut col = 0u16;
    while let Some(cell) = cells.next() {
        let at = col;
        col += 1;
        let style = cell.style()?;
        let mut front = cell.fg_color()?.map_or(foreground, Rgb::from);
        let mut back = cell.bg_color()?.map(Rgb::from);
        if style.inverse {
            (front, back) = (back.unwrap_or(background), Some(front));
        }
        if style.faint {
            front = front.mix(back.unwrap_or(background), 0.4);
        }
        if let Some(back) = back.filter(|b| *b != background) {
            match out.fills.last_mut() {
                Some((from, n, color)) if *color == back && *from + *n == at => *n += 1,
                _ => out.fills.push((at, 1, back)),
            }
        }
        if matches!(
            cell.raw_cell()?.wide()?,
            CellWide::SpacerTail | CellWide::SpacerHead
        ) {
            continue;
        }
        let look = Look {
            color: front,
            bold: style.bold,
            italic: style.italic,
            underline: match style.underline {
                Underline::None => Line::None,
                Underline::Curly => Line::Wavy,
                _ => Line::Straight,
            },
            strike: style.strikethrough,
        };
        let chars = match style.invisible {
            true => Vec::new(),
            false => cell.graphemes()?,
        };
        let lined = look.underline != Line::None || look.strike;
        let text: String = match chars.is_empty() {
            true if lined => " ".into(),
            true => {
                // A gap inside a run stays in it, and one after it ends it.
                if let Some(run) = out.runs.last_mut()
                    && run.plain
                    && run.col + run.text.len() as u16 == at
                    && run.look.underline == Line::None
                    && !run.look.strike
                {
                    run.text.push(' ');
                }
                continue;
            }
            false => chars.into_iter().collect(),
        };
        let plain = text.len() == 1 && text.is_ascii();
        match out.runs.last_mut() {
            Some(run)
                if plain
                    && run.plain
                    && run.look == look
                    && run.col + run.text.len() as u16 == at =>
            {
                run.text += &text
            }
            _ => out.runs.push(Run {
                col: at,
                text,
                look,
                plain,
            }),
        }
    }
    for run in out.runs.iter_mut().filter(|r| r.plain) {
        if run.look.underline == Line::None && !run.look.strike {
            run.text.truncate(run.text.trim_end().len());
        }
    }
    out.runs.retain(|run| !run.text.is_empty());
    Ok(out)
}

/// The keys that do something other than type a character.
fn named_key(key: &str) -> Option<key::Key> {
    use key::Key::*;
    Some(match key {
        "enter" => Enter,
        "tab" => Tab,
        "escape" => Escape,
        "backspace" => Backspace,
        "delete" => Delete,
        "insert" => Insert,
        "up" => ArrowUp,
        "down" => ArrowDown,
        "left" => ArrowLeft,
        "right" => ArrowRight,
        "home" => Home,
        "end" => End,
        "pageup" => PageUp,
        "pagedown" => PageDown,
        "f1" => F1,
        "f2" => F2,
        "f3" => F3,
        "f4" => F4,
        "f5" => F5,
        "f6" => F6,
        "f7" => F7,
        "f8" => F8,
        "f9" => F9,
        "f10" => F10,
        "f11" => F11,
        "f12" => F12,
        _ => return None,
    })
}

/// The key a character is on, on a US keyboard.
fn letter_key(key: &str) -> Option<key::Key> {
    use key::Key::*;
    const LETTERS: [key::Key; 26] = [
        A, B, C, D, E, F, G, H, I, J, K, L, M, N, O, P, Q, R, S, T, U, V, W, X, Y, Z,
    ];
    const DIGITS: [key::Key; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    if key == "space" {
        return Some(Space);
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    Some(match c.to_ascii_lowercase() {
        c @ 'a'..='z' => LETTERS[usize::from(c as u8 - b'a')],
        c @ '0'..='9' => DIGITS[usize::from(c as u8 - b'0')],
        '`' => Backquote,
        '\\' => Backslash,
        '[' => BracketLeft,
        ']' => BracketRight,
        ',' => Comma,
        '=' => Equal,
        '-' => Minus,
        '.' => Period,
        '\'' => Quote,
        ';' => Semicolon,
        '/' => Slash,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: Colors = Colors {
        foreground: Rgb(200, 200, 200),
        background: Rgb(20, 20, 20),
        cursor: Rgb(255, 255, 255),
        named: [Rgb(1, 2, 3); 16],
    };

    fn engine() -> Engine {
        let size = Size {
            cols: 20,
            rows: 4,
            cell: (8, 16),
        };
        Engine::new(size, &COLORS).unwrap()
    }

    fn text(engine: &mut Engine) -> Vec<String> {
        engine.screen().rows.iter().map(Row::text).collect()
    }

    fn press<'a>(key: &'a str, text: Option<&'a str>, control: bool, alt: bool) -> Press<'a> {
        Press {
            key,
            text,
            shift: false,
            control,
            alt,
            held: false,
        }
    }

    /// The crate would link an older release: `.cargo/config.toml` names this one.
    #[test]
    fn the_library_is_the_release_the_build_names() {
        assert_eq!(ghostty_vt::build_info::version_string(), Ok("1.1.0"));
    }

    #[test]
    fn output_becomes_rows_of_styled_text() {
        let mut e = engine();
        assert!(
            e.feed(b"plain \x1b[1;31mred\x1b[0m\r\n\x1b[7mswap\x1b[0m")
                .is_empty()
        );
        let screen = e.screen();
        assert_eq!(screen.rows[0].text(), "plain red");
        let red = &screen.rows[0].runs[1];
        assert_eq!(
            (red.col, red.text.as_str(), red.look.bold),
            (6, "red", true)
        );
        assert_eq!(red.look.color, COLORS.named[1]);
        assert_eq!(screen.rows[1].fills, [(0, 4, COLORS.foreground)]);
        assert_eq!(screen.rows[1].runs[0].look.color, COLORS.background);
        let cursor = screen.cursor.unwrap();
        assert_eq!((cursor.col, cursor.row), (4, 1));
        // Only the changed row is read again, and the others keep what they had.
        e.feed(b"!");
        assert_eq!(text(&mut e)[..2], ["plain red", "swap!"]);
    }

    #[test]
    fn a_wide_character_takes_two_cells() {
        let mut e = engine();
        e.feed("a你b".as_bytes());
        let runs: Vec<_> = e.screen().rows[0]
            .runs
            .iter()
            .map(|r| (r.col, r.text.clone(), r.plain))
            .collect();
        assert_eq!(
            runs,
            [
                (0, "a".to_string(), true),
                (1, "你".to_string(), false),
                (3, "b".to_string(), true)
            ]
        );
    }

    #[test]
    fn keys_become_what_a_program_expects() {
        let mut e = engine();
        let mut send = |p| e.press(p, true).map(|b| String::from_utf8(b).unwrap());
        assert_eq!(send(press("a", Some("a"), false, false)), None);
        assert_eq!(send(press("enter", None, false, false)).unwrap(), "\r");
        assert_eq!(send(press("tab", None, false, false)).unwrap(), "\t");
        assert_eq!(
            send(press("backspace", None, false, false)).unwrap(),
            "\x7f"
        );
        assert_eq!(send(press("escape", None, false, false)).unwrap(), "\x1b");
        assert_eq!(send(press("up", None, false, false)).unwrap(), "\x1b[A");
        assert_eq!(send(press("c", None, true, false)).unwrap(), "\x03");
        assert_eq!(send(press("d", Some("d"), true, false)).unwrap(), "\x04");
        assert_eq!(send(press("space", Some(" "), true, false)).unwrap(), "\0");
        assert_eq!(send(press("_", Some("_"), true, false)).unwrap(), "\x1f");
        assert_eq!(send(press("b", Some("∫"), false, true)).unwrap(), "\x1bb");
        assert_eq!(send(press("space", Some(" "), false, false)), None);
        // Option types its symbol where it is not Alt.
        assert_eq!(e.press(press("b", Some("∫"), false, true), false), None);
        // A program such as vim asks for other arrow keys.
        e.feed(b"\x1b[?1h");
        let up = e.press(press("up", None, false, false), true);
        assert_eq!(up.unwrap(), b"\x1bOA");
    }

    #[test]
    fn a_paste_is_marked_when_the_program_asks() {
        let mut e = engine();
        assert_eq!(e.paste("a\nb"), b"a\rb");
        e.feed(b"\x1b[?2004h");
        assert_eq!(e.paste("a\nb"), b"\x1b[200~a\nb\x1b[201~");
        // Pasted text cannot end the paste early.
        assert!(!e.paste("\x1b[201~x")[6..].starts_with(b"\x1b[201~"));
    }

    #[test]
    fn questions_get_answers_and_titles_are_told() {
        let mut e = engine();
        assert_eq!(
            e.feed(b"\x1b[6n\x1b]2;name\x07"),
            [Ask::Reply(b"\x1b[1;1R".to_vec()), Ask::Title("name".into())]
        );
        assert_eq!(e.feed(b"\x1b]52;c;aGk=\x07"), [Ask::Copy("hi".into())]);
        // Reading the clipboard is not allowed.
        assert_eq!(e.feed(b"\x1b]52;c;?\x07"), []);
    }

    #[test]
    fn a_selection_is_copied_without_its_line_wraps() {
        let mut e = engine();
        e.feed(b"0123456789012345678901234\r\nnext one");
        let second = Duration::from_secs(1);
        let at = |x, y| At { x, y };
        e.select_from(at(17.1, 0.5), second, second / 2).unwrap();
        e.select_to(at(3.0, 1.5), false).unwrap();
        e.select_done().unwrap();
        assert_eq!(e.selected().as_deref(), Some("789012"));
        assert_eq!(e.screen().rows[0].selected, Some((17, 19)));
        // Two presses close together take a word.
        e.select_from(at(6.2, 2.5), second * 10, second / 2)
            .unwrap();
        e.select_done().unwrap();
        let soon = second * 10 + second / 10;
        e.select_from(at(6.2, 2.5), soon, second / 2).unwrap();
        assert_eq!(e.selected().as_deref(), Some("one"));
        e.select_none();
        assert_eq!(e.selected(), None);
        assert!(e.screen().rows.iter().all(|r| r.selected.is_none()));
    }

    #[test]
    fn scrolling_shows_older_rows_and_moves_a_full_screen_program() {
        let mut e = engine();
        for n in 0..10 {
            e.feed(format!("line {n}\r\n").as_bytes());
        }
        assert_eq!(text(&mut e)[0], "line 7");
        assert_eq!(e.scrolled(), None);
        assert!(e.scroll(-3).is_empty());
        assert_eq!(text(&mut e)[0], "line 4");
        assert!(e.scrolled().is_some());
        e.scroll_to_end();
        assert_eq!(text(&mut e)[0], "line 7");
        e.feed(b"\x1b[?1049h\x1b[?1007h");
        assert_eq!(e.scroll(2), b"\x1b[B\x1b[B");
        assert!(e.clear().is_empty());
        e.feed(b"\x1b[?1049l");
        assert_eq!(e.clear(), [0x0c]);
        assert_eq!(text(&mut e), ["", "", "", ""]);
    }

    #[test]
    fn a_program_that_wants_the_mouse_is_told_the_cell() {
        let mut e = engine();
        assert!(!e.wants_mouse());
        e.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(e.wants_mouse());
        let at = At { x: 2.5, y: 1.5 };
        let down = e.pointer(Pointer::Down(Button::Left), at, false, false, false);
        assert_eq!(down, b"\x1b[<0;3;2M");
        let wheel = e.pointer(Pointer::Down(Button::WheelUp), at, false, false, false);
        assert_eq!(wheel, b"\x1b[<64;3;2M");
    }

    #[test]
    fn a_picture_is_held_until_it_is_whole() {
        let mut e = engine();
        e.feed(b"old");
        assert_eq!(text(&mut e)[0], "old");
        e.feed(b"\x1b[?2026h\r\x1b[Kha");
        assert!(e.held());
        assert_eq!(text(&mut e)[0], "old");
        e.feed(b"lf\x1b[?2026l");
        assert_eq!(text(&mut e)[0], "half");
        e.feed(b"\x1b[?2026h\r\x1b[Klate");
        e.stop_holding();
        assert_eq!(text(&mut e)[0], "late");
    }
}
