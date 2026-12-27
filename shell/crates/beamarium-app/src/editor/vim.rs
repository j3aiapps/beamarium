//! Vim mode: keys reach the [`beamarium_vim`] engine before the editor, and its edits go
//! through the buffer store like any other, so servers and saves see them.

use std::ops::Range;
use std::path::{Path, PathBuf};

use beamarium_buffers::{Edit, Origin};
use beamarium_vim::{Buf, Effect, Ex, Ide, Key, Mode, Options, RevealAt, View, Vim};
use gpui::Focusable as _;
use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, EntityId, Hsla, Keystroke, SharedString, Window,
    fill, size,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{
    EditorState, GoToDefinition, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
    Redo, ShowHover, ToggleCodeActions, Undo,
};

use super::{EditorPane, Spot};
use crate::appearance::Prefs;

/// The engine and what the pane last showed of it.
pub struct VimLayer {
    engine: Vim,
    /// Search matches painted in one editor, cleared when another tab takes them.
    highlights: Option<(EntityId, RangeDecorationCollection)>,
    /// The top row vim last scrolled to, with the scroll offset before and the one asked
    /// for. Keys that come before the editor lays out again start from that row, not from
    /// the old frame, unless something else has scrolled since.
    scrolled: Option<(usize, f64, f64)>,
    /// The files vim has seen; a file's [`Buf`] is its index here, so marks and jumps
    /// outlive its tab.
    files: Vec<PathBuf>,
}

impl VimLayer {
    pub fn new(cx: &App) -> VimLayer {
        VimLayer {
            engine: Vim::new(options(cx)),
            highlights: None,
            scrolled: None,
            files: Vec::new(),
        }
    }

    fn buf(&mut self, path: &Path) -> Buf {
        let ix = match self.files.iter().position(|p| p == path) {
            Some(ix) => ix,
            None => {
                self.files.push(path.to_path_buf());
                self.files.len() - 1
            }
        };
        Buf(ix as u64)
    }

    /// The rows on screen, counting a scroll vim made that no frame has shown yet.
    fn rows(&self, s: &EditorState) -> Range<usize> {
        let rows = s.visible_row_range().unwrap_or(0..1);
        match self.scrolled {
            Some((top, before, target)) if [before, target].contains(&s.scroll_y_f64()) => {
                top..top + rows.len()
            }
            _ => rows,
        }
    }

    pub fn recording(&self) -> Option<char> {
        self.engine.recording()
    }

    /// Paints the engine's search matches and visual block over `state`, or clears them.
    fn paint_highlights(&mut self, state: &Entity<EditorState>, cx: &mut App) {
        let (ranges, block) = {
            let s = state.read(cx);
            let text = s.text().clone();
            let block = self.engine.visual_block(&text).unwrap_or_default();
            let ranges = self.engine.search_highlights(&View {
                buffer: Buf::default(),
                text: &text,
                cursor: s.cursor(),
                selection: s.selected_range(),
                visible_rows: 0..usize::MAX,
            });
            (ranges, block)
        };
        if let Some((id, old)) = &self.highlights
            && *id != state.entity_id()
        {
            old.clear(cx);
            self.highlights = None;
        }
        let found = cx.theme().warning.opacity(0.3);
        let selected = cx.theme().selection;
        let fill = |r: Range<usize>, color: Hsla| {
            RangeDecoration::new(r)
                .with_style(RangeDecorationStyle::Fill)
                .with_color(color)
        };
        let decorations: Vec<RangeDecoration> = ranges
            .into_iter()
            .map(|r| fill(r, found))
            .chain(
                block
                    .into_iter()
                    .filter(|r| !r.is_empty())
                    .map(|r| fill(r, selected)),
            )
            .collect();
        match &self.highlights {
            Some((_, c)) => c.set(decorations, cx),
            None if decorations.is_empty() => {}
            None => {
                let c = state.update(cx, |s, cx| {
                    s.create_range_decorations_collection(decorations, cx)
                });
                self.highlights = Some((state.entity_id(), c));
            }
        }
    }

    fn clear_highlights(&mut self, cx: &mut App) {
        if let Some((_, c)) = self.highlights.take() {
            c.clear(cx);
        }
    }

    pub fn mode(&self) -> Mode {
        self.engine.mode()
    }

    pub fn status(&self) -> String {
        self.engine.status()
    }

    /// Normal and visual modes show a block over the character under the cursor.
    pub fn block_cursor(&self) -> bool {
        self.mode() == Mode::Normal || self.mode().is_visual()
    }
}

fn options(cx: &App) -> Options {
    Options {
        system_clipboard: Prefs::get(cx).vim.system_clipboard,
        shift_width: Prefs::get(cx).editor.tab_size,
        expand_tab: Prefs::get(cx).editor.insert_spaces,
        // The editor keeps the cursor this many lines from the edges (its default margin).
        scroll_off: 3,
    }
}

/// The engine's key for a keystroke, or `None` for one the editor and the app's own
/// bindings keep: anything with Cmd or Option.
pub fn key(ks: &Keystroke) -> Option<Key> {
    let m = &ks.modifiers;
    if m.platform || m.alt || m.function {
        return None;
    }
    if m.control {
        return match ks.key.as_str() {
            "[" => Some(Key::Esc),
            k if k.chars().count() == 1 => k.chars().next().map(Key::Ctrl),
            _ => None,
        };
    }
    match ks.key.as_str() {
        "escape" => Some(Key::Esc),
        "enter" => Some(Key::Enter),
        "backspace" => Some(Key::Backspace),
        "tab" if !m.shift => Some(Key::Tab),
        "up" => Some(Key::Up),
        "down" => Some(Key::Down),
        "left" => Some(Key::Left),
        "right" => Some(Key::Right),
        "space" => Some(Key::Char(' ')),
        _ => {
            let text = ks.key_char.as_deref().unwrap_or(ks.key.as_str());
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_control() => Some(Key::Char(c)),
                _ => None,
            }
        }
    }
}

fn view(
    state: &EditorState,
    layer: &VimLayer,
) -> (beamarium_buffers::Rope, usize, Range<usize>, Range<usize>) {
    (
        state.text().clone(),
        state.cursor(),
        state.selected_range(),
        layer.rows(state),
    )
}

impl EditorPane {
    /// Turns vim mode on or off to match the preferences.
    pub fn vim_prefs_changed(&mut self, cx: &mut App) {
        let enabled = Prefs::get(cx).vim.enabled;
        match (&mut self.vim, enabled) {
            (None, true) => self.vim = Some(VimLayer::new(cx)),
            (Some(layer), false) => {
                layer.clear_highlights(cx);
                self.vim = None;
            }
            (Some(layer), true) => {
                if layer.engine.mode() == Mode::Normal {
                    layer.engine = Vim::new(options(cx));
                }
            }
            (None, false) => {}
        }
    }

    /// Runs before key bindings and the editor see a keystroke, so vim gets Enter and
    /// Escape too. Returns whether vim took it. Keys typed anywhere but the focused editor
    /// pass by.
    pub fn vim_keystroke(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(key) = key(keystroke) else {
            return false;
        };
        let (Some(state), Some(path)) = (
            self.active_state().cloned(),
            self.active_path().map(Path::to_path_buf),
        ) else {
            return false;
        };
        if !state.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let Some(layer) = self.vim.as_mut() else {
            return false;
        };
        let buffer = layer.buf(&path);
        // An open completion menu keeps its own keys; Esc closes it and a second Esc
        // leaves insert mode.
        let menu_open = state.read(cx).completion_menu_state().open;
        if menu_open
            && matches!(layer.engine.mode(), Mode::Insert)
            && matches!(key, Key::Esc | Key::Enter | Key::Up | Key::Down | Key::Tab)
        {
            return false;
        }
        if Prefs::get(cx).vim.system_clipboard {
            let clip = cx.read_from_clipboard().and_then(|c| c.text());
            layer.engine.set_clipboard(clip);
        }
        let (text, cursor, selection, visible_rows) = view(state.read(cx), layer);
        let outcome = layer.engine.handle(
            key,
            &View {
                buffer,
                text: &text,
                cursor,
                selection,
                visible_rows: visible_rows.clone(),
            },
        );
        if cfg!(debug_assertions) && std::env::var_os("BEAMARIUM_VIM_TRACE").is_some() {
            eprintln!(
                "vim: {key:?} cursor={cursor} rows={visible_rows:?} y={} scrolled={:?} -> consumed={} mode={:?} {:?}",
                state.read(cx).scroll_y_f64(),
                layer.scrolled,
                outcome.consumed,
                layer.engine.mode(),
                outcome.effects
            );
        }
        self.vim_effects(outcome.effects, &state, window, cx);
        if let Some(layer) = self.vim.as_mut() {
            layer.paint_highlights(&state, cx);
        }
        cx.notify();
        outcome.consumed
    }

    /// After a click moved the cursor, keeps it on a character in normal mode.
    pub fn vim_cursor_moved(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(path)) = (
            self.active_state().cloned(),
            self.active_path().map(Path::to_path_buf),
        ) else {
            return;
        };
        let Some(layer) = self.vim.as_mut() else {
            return;
        };
        let buffer = layer.buf(&path);
        let (text, cursor, selection, visible_rows) = view(state.read(cx), layer);
        let effect = layer.engine.cursor_moved(&View {
            buffer,
            text: &text,
            cursor,
            selection,
            visible_rows,
        });
        if let Some(Effect::Cursor(at)) = effect {
            state.update(cx, |s, cx| s.set_selected_range(at..at, cx));
        }
        cx.notify();
    }

    /// Before the tab showing `to` takes over, so Ctrl-o can come back to where the
    /// current one was left.
    pub(super) fn vim_switching_file(&mut self, to: &Path, cx: &App) {
        let (Some(state), Some(path)) = (
            self.active_state().cloned(),
            self.active_path().map(Path::to_path_buf),
        ) else {
            return;
        };
        let Some(layer) = self.vim.as_mut() else {
            return;
        };
        let (from, to) = (layer.buf(&path), layer.buf(to));
        let (text, cursor, selection, visible_rows) = view(state.read(cx), layer);
        layer.engine.switching_file(
            &View {
                buffer: from,
                text: &text,
                cursor,
                selection,
                visible_rows,
            },
            to,
        );
    }

    fn vim_effects(
        &mut self,
        effects: Vec<Effect>,
        state: &gpui::Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut effects = effects.into_iter();
        while let Some(effect) = effects.next() {
            match effect {
                Effect::Edit { range, text } => {
                    if let Err(e) = self.vim_edit(range, text, window, cx) {
                        self.set_notice(format!("Vim: {e}"));
                        break;
                    }
                }
                Effect::Cursor(at) => state.update(cx, |s, cx| s.set_selected_range(at..at, cx)),
                Effect::Select { anchor, head } => state.update(cx, |s, cx| {
                    let reversed = head < anchor;
                    let range = anchor.min(head)..anchor.max(head);
                    s.set_selected_range_with_direction(range, reversed, cx)
                }),
                Effect::Undo => window.dispatch_action(Box::new(Undo), cx),
                Effect::Redo => window.dispatch_action(Box::new(Redo), cx),
                Effect::Yank { text, system, .. } => {
                    if system {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }
                Effect::Ex(ex) => self.vim_ex(ex, window, cx),
                Effect::Ide(ide) => {
                    let action: Box<dyn gpui::Action> = match ide {
                        Ide::Definition => Box::new(GoToDefinition),
                        Ide::Hover => Box::new(ShowHover),
                        Ide::CodeActions => Box::new(ToggleCodeActions),
                    };
                    window.dispatch_action(action, cx);
                }
                Effect::Reveal { row, at } => {
                    if let Some(layer) = self.vim.as_mut() {
                        let rows = layer.rows(state.read(cx));
                        layer.scrolled = state.update(cx, |s, cx| reveal(s, rows, row, at, cx));
                    }
                }
                Effect::Squash {
                    at,
                    len_before,
                    before,
                    after,
                } => {
                    let range = squash_range(state, at, len_before, &before, window, cx);
                    // The store hears of the undos only once this update ends, so the edit
                    // and what follows it wait until then.
                    let rest: Vec<Effect> = effects.collect();
                    let state = state.clone();
                    cx.defer_in(window, move |pane, window, cx| {
                        if let Err(e) = pane.vim_edit(range, after, window, cx) {
                            pane.set_notice(format!("Vim: {e}"));
                            return;
                        }
                        pane.vim_effects(rest, &state, window, cx);
                        cx.notify();
                    });
                    return;
                }
                Effect::Goto { buf, line, off } => {
                    let Some(path) = self.vim.as_ref().and_then(|l| l.files.get(buf.0 as usize))
                    else {
                        continue;
                    };
                    let path = path.clone();
                    let spot = Spot::Line { line, off };
                    match self.tabs.iter().position(|t| t.path == path) {
                        Some(ix) => {
                            self.activate(ix, window, cx);
                            self.place_cursor(ix, spot, window, cx);
                        }
                        None => {
                            self.reveal = Some((path.clone(), spot));
                            self.open(path, window, cx);
                        }
                    }
                    // The rest of the effects were for the file left.
                    break;
                }
                Effect::Bell => {}
            }
        }
    }

    fn vim_edit(
        &mut self,
        range: Range<usize>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let path = self.active_path().ok_or("no file is open")?.to_path_buf();
        if self.locked.contains(&path) {
            return Err("this file is read-only".into());
        }
        let buffer = self.store.get(&path).ok_or("no buffer")?;
        let applied = self
            .store
            .edit(
                &path,
                buffer.version(),
                vec![Edit { range, text }],
                Origin::Typing,
            )
            .map_err(|e| format!("{e:?}"))?;
        self.apply(&path, &applied, window, cx);
        Ok(())
    }

    fn vim_ex(&mut self, ex: Ex, window: &mut Window, cx: &mut Context<Self>) {
        match ex {
            Ex::Write => self.save(window, cx),
            Ex::Quit | Ex::ForceQuit | Ex::WriteQuit => self.vim_quit(ex, window, cx),
            Ex::NoHighlight => {}
            Ex::Unknown(cmd) => self.set_notice(format!("Vim: not an editor command: {cmd}")),
        }
    }

    /// `:q` closes the tab unless it has unsaved edits, `:q!` closes it anyway, and `:wq`
    /// saves first and closes once the save lands.
    fn vim_quit(&mut self, ex: Ex, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_path().map(Path::to_path_buf) else {
            return;
        };
        let dirty = self.store.get(&path).is_some_and(|b| b.is_dirty());
        match ex {
            Ex::Quit if dirty => {
                self.set_notice("E37: No write since last change (add ! to override)".into())
            }
            Ex::WriteQuit if dirty => self.save_and_close(path, window, cx),
            _ => self.close(&path, window, cx),
        }
    }

    /// Paints the normal-mode block over the character under the cursor.
    pub fn paint_vim_cursor(&self, window: &mut Window, cx: &App) {
        let Some(layer) = self.vim.as_ref().filter(|l| l.block_cursor()) else {
            return;
        };
        let Some(state) = self.active_state() else {
            return;
        };
        let state = state.read(cx);
        let text = state.text();
        let at = if matches!(layer.mode(), Mode::Normal | Mode::VisualBlock) {
            state.cursor()
        } else {
            // In visual modes the editor's head sits one past vim's cursor character.
            let r = state.selected_range();
            if state.is_selection_reversed() {
                r.start
            } else {
                prev_char(text, r.end)
            }
        };
        let next = next_char(text, at);
        let on_char = next > at && text.byte(at) != b'\n';
        let bounds = if on_char {
            state.range_to_bounds(&(at..next))
        } else {
            state
                .range_to_bounds(&(at..at))
                .map(|b| Bounds::new(b.origin, size(b.size.height * 0.55, b.size.height)))
        };
        if let Some(bounds) = bounds {
            let color: Hsla = cx.theme().caret.opacity(0.45);
            window.paint_quad(fill(bounds, color));
        }
    }

    fn set_notice(&mut self, text: String) {
        self.notice = Some((SharedString::from(text), std::time::Instant::now()));
    }
}

/// For [`Effect::Squash`]: undoes the editor's own steps until its text is the one the
/// command began with, and returns the region to replace there. When that text never
/// comes back, redoes what it undid and returns the region in the text as it is.
fn squash_range(
    state: &Entity<EditorState>,
    at: usize,
    len_before: usize,
    before: &str,
    window: &mut Window,
    cx: &mut App,
) -> Range<usize> {
    let held = |cx: &App| {
        let t = state.read(cx).text();
        t.len() == len_before && t.slice(at..at + before.len()) == before
    };
    let focus = state.read(cx).focus_handle(cx);
    let mut undone = 0;
    while !held(cx) && undone < 64 {
        let was = state.read(cx).text().clone();
        focus.dispatch_action(&Undo, window, cx);
        if state.read(cx).text().slice(..) == was {
            break;
        }
        undone += 1;
    }
    if held(cx) {
        return at..at + before.len();
    }
    for _ in 0..undone {
        focus.dispatch_action(&Redo, window, cx);
    }
    let len = state.read(cx).text().len();
    at..len - (len_before - at - before.len())
}

/// The byte offset of `off` into `line`, or of its first non-blank, clamped to the text.
pub(super) fn line_offset(
    text: &beamarium_buffers::Rope,
    line: usize,
    off: Option<usize>,
) -> usize {
    use gpui_component::input::RopeExt as _;
    let line = line.min(text.lines_len().saturating_sub(1));
    let start = text.line_start_offset(line);
    let content = text.slice_line(line).to_string();
    let content = content.trim_end_matches(['\n', '\r']);
    let off = off.unwrap_or(content.len() - content.trim_start().len());
    let mut at = off.min(content.len());
    while !content.is_char_boundary(at) {
        at -= 1;
    }
    start + at
}

/// Scrolls so buffer line `row` sits at the top, middle, or bottom of the view, moving by
/// the difference from `rows` so the editor's own padding does not matter. The editor
/// applies it at its next layout, after any scroll to the cursor it was asked for, which
/// uses the same slot.
fn reveal(
    s: &mut EditorState,
    rows: Range<usize>,
    row: usize,
    at: RevealAt,
    cx: &mut Context<EditorState>,
) -> Option<(usize, f64, f64)> {
    let lh = f64::from(f32::from(s.line_height()?));
    let height = rows.len().max(1);
    let top = match at {
        RevealAt::Top => row,
        RevealAt::Center => row.saturating_sub(height / 2),
        RevealAt::Bottom => row.saturating_sub(height - 1),
    };
    let before = s.scroll_y_f64();
    let target = (before - (top as f64 - rows.start as f64) * lh).min(0.0);
    s.set_scroll_y_f64(target, cx);
    Some((top, before, target))
}

fn next_char(text: &beamarium_buffers::Rope, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    let ch = text.slice(at..).chars().next();
    at + ch.map_or(0, char::len_utf8)
}

fn prev_char(text: &beamarium_buffers::Rope, at: usize) -> usize {
    if at == 0 {
        return 0;
    }
    let mut i = at - 1;
    while i > 0 && text.byte(i) & 0xC0 == 0x80 {
        i -= 1;
    }
    i
}
