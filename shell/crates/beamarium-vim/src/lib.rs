//! A vim keymap engine. The app feeds it every key before the editor sees it, together with
//! a [`View`] of the editor, and applies the returned [`Effect`]s. The engine never edits
//! text itself and knows nothing about the UI toolkit.

mod block;
mod exec;
mod help;
mod motion;
mod parse;
mod search;
mod text;

pub use help::{HELP, HelpRow};

use std::collections::HashMap;
use std::ops::Range;

use ropey::Rope;

use parse::{Cmd, Parsed};
use text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Esc,
    Enter,
    Backspace,
    Tab,
    Up,
    Down,
    Left,
    Right,
    Ctrl(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Replace,
    Visual,
    VisualLine,
    VisualBlock,
}

impl Mode {
    pub fn is_visual(self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine | Mode::VisualBlock)
    }
}

/// Which file a view shows. The app picks the numbers; the engine only compares them, so
/// marks and jumps know which file they belong to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Buf(pub u64);

/// What the editor shows right now. Offsets are byte offsets into `text`.
pub struct View<'a> {
    pub buffer: Buf,
    pub text: &'a Rope,
    pub cursor: usize,
    /// The editor's selection; empty means none.
    pub selection: Range<usize>,
    /// The rows on screen, for `H M L` and the paging keys.
    pub visible_rows: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevealAt {
    Top,
    Center,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Replace `range` with `text`. Effects apply in order; each range is in the text as it
    /// stands after the effects before it. A command produces at most one `Edit`, so it is
    /// one undo step in the editor.
    Edit {
        range: Range<usize>,
        text: String,
    },
    /// Collapse the selection to this byte offset.
    Cursor(usize),
    /// Show a selection (visual modes). `head` is where the editor cursor goes.
    Select {
        anchor: usize,
        head: usize,
    },
    Undo,
    Redo,
    /// Text yanked or deleted into a register. `system` says the app should also copy it to
    /// the system clipboard (registers `+` and `*`, or the unnamed register when
    /// [`Options::system_clipboard`] is on).
    Yank {
        text: String,
        linewise: bool,
        system: bool,
    },
    Ex(Ex),
    /// An editor feature vim keys stand for: `gd`, `K`, `gra`.
    Ide(Ide),
    /// Scroll so `row` sits at the top, center, or bottom of the viewport.
    Reveal {
        row: usize,
        at: RevealAt,
    },
    /// Make a block insert or change one undo step. When the command began, the text was
    /// `len_before` bytes long and held `before` at `at`; the same region holds `after`
    /// now, and the text after it is unchanged. The app undoes its own steps back to
    /// that text and applies the whole change as one edit, or, when it cannot get back
    /// there, replaces the region in the text as it is.
    Squash {
        at: usize,
        len_before: usize,
        before: String,
        after: String,
    },
    /// Show file `buf` with the cursor on `line` at byte `off`, clamped to the text there,
    /// or at the line's first non-blank when `off` is `None`. Ctrl-o, Ctrl-i, and
    /// uppercase marks ask for it when the spot is in another file.
    Goto {
        buf: Buf,
        line: usize,
        off: Option<usize>,
    },
    Bell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ide {
    Definition,
    Hover,
    CodeActions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ex {
    Write,
    Quit,
    /// `:q!`: quit and drop unsaved changes.
    ForceQuit,
    WriteQuit,
    NoHighlight,
    Unknown(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// false: the app must let the key reach the editor (typing in Insert mode, arrows in
    /// Insert mode, Ctrl chords the engine does not know). true: the app swallows the key.
    pub consumed: bool,
    pub effects: Vec<Effect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// The unnamed register is the system clipboard.
    pub system_clipboard: bool,
    /// Columns that `>` and `<` shift by.
    pub shift_width: usize,
    /// Indenting, Tab included, inserts `shift_width` spaces; off, a tab character
    /// (vim's `expandtab`).
    pub expand_tab: bool,
    /// Lines kept between the cursor and the top or bottom of the view by `H`, `L`,
    /// Ctrl-e and Ctrl-y (vim's `scrolloff`). Match the editor's own margin, or it scrolls
    /// back to make room.
    pub scroll_off: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            system_clipboard: false,
            shift_width: 2,
            expand_tab: true,
            scroll_off: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Register {
    text: String,
    kind: RegKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RegKind {
    Chars,
    Lines,
    /// One line of text per line of a visual block.
    Block,
}

/// The last change, for `.`: the command plus the keys typed in the Insert or Replace
/// session it started.
#[derive(Clone)]
struct Change {
    cmd: Cmd,
    keys: Vec<Key>,
}

struct Session {
    cmd: Cmd,
    keys: Vec<Key>,
    /// `3ifoo<Esc>` types "foo" three times.
    repeat: usize,
    open_line: bool,
    /// Replace mode: the chars overwritten so far, so Backspace can restore them. `None`
    /// marks a char that was appended rather than overwritten.
    replaced: Vec<Option<char>>,
    /// Started by an arrow key in the middle of an insert; an empty one is not a change.
    resumed: bool,
    /// Started on a visual block: Esc types the same text on its other lines.
    block: Option<block::BlockInsert>,
    /// The text before the command that started this session.
    start: Rope,
    /// Vim made edits of its own during the session or its command, so the editor holds
    /// it as more than one undo step and Esc squashes them into one.
    squash: bool,
}

#[derive(Clone)]
struct Search {
    pattern: String,
    forward: bool,
    whole_word: bool,
    case_sensitive: bool,
}

/// The last `:s`, for `&` and `:&&`.
#[derive(Clone)]
struct Subst {
    search: Search,
    replace: String,
    global: bool,
}

/// A spot that survives edits elsewhere well enough: a line and a byte offset into it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pos {
    buf: Buf,
    line: usize,
    off: usize,
}

struct CommandLine {
    prompt: char,
    text: String,
}

pub struct Vim {
    options: Options,
    mode: Mode,
    pending: Vec<Key>,
    registers: HashMap<char, Register>,
    clipboard: Option<String>,
    last_find: Option<(parse::Find, char)>,
    search: Option<Search>,
    highlight: bool,
    command_line: Option<CommandLine>,
    /// The column `j` and `k` aim for; `usize::MAX` after `$`.
    want_col: Option<usize>,
    last_change: Option<Change>,
    session: Option<Session>,
    anchor: usize,
    head: usize,
    last_visual: Option<(Buf, Mode, usize, usize)>,
    /// The selection last sent with `Effect::Select`, to tell our own selection apart from
    /// one the editor made.
    shown: Option<Range<usize>>,
    /// The file the last view showed.
    buf: Buf,
    /// Uppercase marks are global and keyed by `None`; the rest belong to one file.
    marks: HashMap<(Option<Buf>, char), Pos>,
    jumps: Vec<Pos>,
    /// The file a `Goto` the engine asked for will show, so the switch is not noted as a
    /// new jump.
    going_to: Option<Buf>,
    /// Where Ctrl-o and Ctrl-i are in `jumps`; `jumps.len()` when not walking it.
    jump_at: usize,
    recording: Option<(char, Vec<Key>)>,
    macros: HashMap<char, Vec<Key>>,
    last_macro: Option<char>,
    /// How deep `@` replays are nested, so a macro that calls itself stops.
    playing: usize,
    last_ex: Option<String>,
    last_subst: Option<Subst>,
    /// Insert-mode Ctrl-o: one Normal command, then back to Insert.
    one_shot: bool,
    /// Insert-mode Ctrl-r: the next key names a register to insert.
    insert_register: bool,
}

/// One command's work: a scratch copy of the text that edits apply to, and the effects to
/// report. Every edit widens one dirty span, which becomes the single `Effect::Edit`.
pub(crate) struct Ctx {
    /// The text the command began with.
    orig: Rope,
    text: Rope,
    cursor: usize,
    rows: Range<usize>,
    dirty: Option<Dirty>,
    effects: Vec<Effect>,
    vertical: bool,
}

#[derive(Clone, Copy)]
struct Dirty {
    start: usize,
    old_end: usize,
    new_end: usize,
}

impl Ctx {
    fn new(view: &View, cursor: usize) -> Ctx {
        let text = view.text.clone();
        let cursor = cursor.min(text.len());
        let rows = if view.visible_rows.is_empty() {
            0..text.line_count()
        } else {
            view.visible_rows.start..view.visible_rows.end.min(text.line_count())
        };
        Ctx {
            orig: text.clone(),
            text,
            cursor,
            rows,
            dirty: None,
            effects: Vec::new(),
            vertical: false,
        }
    }

    fn edit(&mut self, r: Range<usize>, s: &str) {
        if r.is_empty() && s.is_empty() {
            return;
        }
        self.text.remove(r.clone());
        self.text.insert(r.start, s);
        let new_end_of_edit = r.start + s.len();
        self.dirty = Some(match self.dirty {
            None => Dirty {
                start: r.start,
                old_end: r.end,
                new_end: new_end_of_edit,
            },
            Some(d) => Dirty {
                start: d.start.min(r.start),
                old_end: d.old_end + r.end.saturating_sub(d.new_end),
                new_end: (d.new_end.max(r.end) + new_end_of_edit) - r.end,
            },
        });
    }

    fn bell(&mut self) {
        self.effects.push(Effect::Bell);
    }
}

impl Vim {
    pub fn new(options: Options) -> Self {
        Vim {
            options,
            mode: Mode::Normal,
            pending: Vec::new(),
            registers: HashMap::new(),
            clipboard: None,
            last_find: None,
            search: None,
            highlight: false,
            command_line: None,
            want_col: None,
            last_change: None,
            session: None,
            anchor: 0,
            head: 0,
            last_visual: None,
            shown: None,
            buf: Buf::default(),
            marks: HashMap::new(),
            going_to: None,
            jumps: Vec::new(),
            jump_at: 0,
            recording: None,
            macros: HashMap::new(),
            last_macro: None,
            playing: 0,
            last_ex: None,
            last_subst: None,
            one_shot: false,
            insert_register: false,
        }
    }

    /// The register a macro is being recorded into.
    pub fn recording(&self) -> Option<char> {
        self.recording.as_ref().map(|(r, _)| *r)
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The app calls this whenever the system clipboard may have changed (before each key
    /// is simplest). Puts from `+`, `*`, or the unnamed register under
    /// [`Options::system_clipboard`] read it.
    pub fn set_clipboard(&mut self, text: Option<String>) {
        self.clipboard = text;
    }

    /// The app calls this when another file is about to be shown, with the view being left
    /// and the file coming, so Ctrl-o can come back. A switch the engine asked for with
    /// [`Effect::Goto`] is not a new jump.
    pub fn switching_file(&mut self, from: &View, to: Buf) {
        if self.going_to.take() == Some(to) || from.buffer == to {
            return;
        }
        self.buf = from.buffer;
        self.push_jump(from.text, from.cursor.min(from.text.len()));
    }

    pub fn handle(&mut self, key: Key, view: &View) -> Outcome {
        self.buf = view.buffer;
        let commanding = self.command_line.is_none()
            && self.pending.is_empty()
            && (self.mode == Mode::Normal || self.mode.is_visual());
        if commanding
            && key == Key::Char('q')
            && self.playing == 0
            && let Some((reg, keys)) = self.recording.take()
        {
            if reg.is_ascii_uppercase() {
                let lower = reg.to_ascii_lowercase();
                self.macros.entry(lower).or_default().extend(keys);
            } else {
                self.macros.insert(reg, keys);
            }
            return Outcome {
                consumed: true,
                effects: Vec::new(),
            };
        }
        if self.playing == 0
            && let Some((_, keys)) = &mut self.recording
        {
            keys.push(key);
        }
        if self.command_line.is_some() {
            return self.command_line_key(key, view);
        }
        match self.mode {
            Mode::Insert => self.insert_key(key, view),
            Mode::Replace => self.replace_key(key, view),
            Mode::Normal | Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                self.command_key(key, view)
            }
        }
    }

    /// Status line text: the mode, the keys of an unfinished command, or the command line.
    pub fn status(&self) -> String {
        if let Some(c) = &self.command_line {
            return format!("{}{}", c.prompt, c.text);
        }
        if self.insert_register {
            return "\"".into();
        }
        if self.one_shot && self.pending.is_empty() {
            return "-- (insert) --".into();
        }
        if !self.pending.is_empty() {
            return self.pending.iter().map(key_label).collect();
        }
        match self.mode {
            Mode::Normal => String::new(),
            Mode::Insert => "-- INSERT --".into(),
            Mode::Replace => "-- REPLACE --".into(),
            Mode::Visual => "-- VISUAL --".into(),
            Mode::VisualLine => "-- VISUAL LINE --".into(),
            Mode::VisualBlock => "-- VISUAL BLOCK --".into(),
        }
    }

    /// The editor moved the cursor by itself (mouse click, go to definition). The app calls
    /// this only for those moves, not after applying the engine's own effects.
    pub fn cursor_moved(&mut self, view: &View) -> Option<Effect> {
        self.buf = view.buffer;
        self.want_col = None;
        let clamped = view.text.on_char(view.cursor.min(view.text.len()));
        match self.mode {
            Mode::Insert | Mode::Replace => None,
            Mode::Normal => (clamped != view.cursor).then_some(Effect::Cursor(clamped)),
            Mode::Visual | Mode::VisualLine | Mode::VisualBlock => {
                if self.shown.as_ref() == Some(&view.selection) {
                    return None;
                }
                self.leave_visual();
                Some(Effect::Cursor(clamped))
            }
        }
    }

    /// In visual block mode, the block's byte range in each of its lines, for the app to
    /// paint; the editor's own selection is only the cursor then.
    pub fn visual_block(&self, text: &Rope) -> Option<Vec<Range<usize>>> {
        (self.mode == Mode::VisualBlock).then(|| self.block(text).ranges(text))
    }

    pub(crate) fn block(&self, t: &Rope) -> block::Block {
        let to_eol = self.want_col == Some(usize::MAX);
        block::Block::new(t, self.anchor.min(t.len()), self.head.min(t.len()), to_eol)
    }

    /// Matches of the current search in the visible rows, while highlighting is on.
    pub fn search_highlights(&self, view: &View) -> Vec<Range<usize>> {
        let Some(search) = self.search.as_ref().filter(|_| self.highlight) else {
            return Vec::new();
        };
        let t = view.text;
        let last = t.last_line();
        let rows = view.visible_rows.start.min(last)..view.visible_rows.end.min(last + 1);
        if rows.is_empty() {
            return Vec::new();
        }
        let start = t.line_start(rows.start);
        let hay = t.string(start..t.line_next(rows.end - 1));
        search::matches(&hay, search)
            .into_iter()
            .map(|r| r.start + start..r.end + start)
            .collect()
    }

    fn command_key(&mut self, key: Key, view: &View) -> Outcome {
        let visual = self.mode != Mode::Normal;
        if let Key::Ctrl(c) = key {
            let known = if visual {
                "dufb[ceyv"
            } else {
                "dufbr[caxoieyv"
            };
            if !known.contains(c) {
                self.pending.clear();
                return Outcome {
                    consumed: false,
                    effects: Vec::new(),
                };
            }
        }
        if matches!(key, Key::Esc | Key::Ctrl('[') | Key::Ctrl('c')) && !self.pending.is_empty() {
            self.pending.clear();
            return Outcome {
                consumed: true,
                effects: Vec::new(),
            };
        }
        self.pending.push(key);
        let cmd = match parse::parse(&self.pending, visual) {
            Parsed::Pending => {
                return Outcome {
                    consumed: true,
                    effects: Vec::new(),
                };
            }
            Parsed::Invalid => {
                self.pending.clear();
                return Outcome {
                    consumed: true,
                    effects: vec![Effect::Bell],
                };
            }
            Parsed::Done(cmd) => cmd,
        };
        self.pending.clear();
        let mut ctx = Ctx::new(view, if visual { self.head } else { view.cursor });
        if visual {
            self.run_visual(cmd, &mut ctx);
        } else {
            self.run_normal(cmd, &mut ctx);
        }
        self.end_one_shot(&ctx.text);
        self.finish(ctx, view, visual)
    }

    /// After the one command Insert-mode Ctrl-o allows, typing goes on where it stopped.
    fn end_one_shot(&mut self, text: &Rope) {
        if !self.one_shot || self.command_line.is_some() {
            return;
        }
        self.one_shot = false;
        if self.mode == Mode::Normal {
            self.mode = Mode::Insert;
            self.resume_session(text);
        }
    }

    fn insert_key(&mut self, key: Key, view: &View) -> Outcome {
        let pass = Outcome {
            consumed: false,
            effects: Vec::new(),
        };
        if self.insert_register {
            self.insert_register = false;
            let mut ctx = Ctx::new(view, view.cursor);
            self.squash_session();
            match key {
                Key::Char(c) => self.insert_register_text(&mut ctx, c),
                _ => {
                    return Outcome {
                        consumed: true,
                        effects: Vec::new(),
                    };
                }
            }
            return self.finish(ctx, view, false);
        }
        match key {
            Key::Esc | Key::Ctrl('[') | Key::Ctrl('c') => {
                let mut ctx = Ctx::new(view, view.cursor);
                self.end_session(&mut ctx);
                self.finish(ctx, view, false)
            }
            Key::Ctrl('o') => {
                self.suspend_session();
                self.mode = Mode::Normal;
                self.one_shot = true;
                Outcome {
                    consumed: true,
                    effects: Vec::new(),
                }
            }
            Key::Ctrl('r') => {
                self.insert_register = true;
                Outcome {
                    consumed: true,
                    effects: Vec::new(),
                }
            }
            Key::Ctrl(c @ ('w' | 'u' | 'h' | 't' | 'd')) => {
                let key = if c == 'h' { Key::Backspace } else { key };
                if let Some(s) = &mut self.session {
                    s.keys.push(key);
                }
                self.squash_session();
                let mut ctx = Ctx::new(view, view.cursor);
                exec::type_key(&mut ctx, key, self.options);
                self.finish(ctx, view, false)
            }
            Key::Char(_) | Key::Enter | Key::Backspace | Key::Tab => {
                if let Some(s) = &mut self.session {
                    s.keys.push(key);
                }
                pass
            }
            Key::Up | Key::Down | Key::Left | Key::Right => {
                self.break_session(view.text);
                pass
            }
            Key::Ctrl(_) => pass,
        }
    }

    fn replace_key(&mut self, key: Key, view: &View) -> Outcome {
        let mut ctx = Ctx::new(view, view.cursor);
        match key {
            Key::Esc | Key::Ctrl('[') | Key::Ctrl('c') => self.end_session(&mut ctx),
            Key::Char(_) | Key::Enter | Key::Backspace | Key::Tab => {
                if let Some(s) = &mut self.session {
                    s.keys.push(key);
                    s.squash = true;
                    exec::overtype(&mut ctx, &mut s.replaced, key);
                }
            }
            Key::Up | Key::Down | Key::Left | Key::Right => {
                self.break_session(view.text);
                return Outcome {
                    consumed: false,
                    effects: Vec::new(),
                };
            }
            Key::Ctrl(_) => {
                return Outcome {
                    consumed: false,
                    effects: Vec::new(),
                };
            }
        }
        self.finish(ctx, view, false)
    }

    fn command_line_key(&mut self, key: Key, view: &View) -> Outcome {
        let Some(mut line) = self.command_line.take() else {
            return Outcome::default();
        };
        match key {
            Key::Esc | Key::Ctrl('[') | Key::Ctrl('c') => {}
            Key::Backspace => {
                if line.text.pop().is_some() {
                    self.command_line = Some(line);
                }
            }
            Key::Ctrl('u') => {
                line.text.clear();
                self.command_line = Some(line);
            }
            Key::Char(c) => {
                line.text.push(c);
                self.command_line = Some(line);
            }
            Key::Enter => {
                let visual = self.mode != Mode::Normal;
                let mut ctx = Ctx::new(view, if visual { self.head } else { view.cursor });
                self.run_command_line(line, &mut ctx);
                self.end_one_shot(&ctx.text);
                return self.finish(ctx, view, visual);
            }
            _ => self.command_line = Some(line),
        }
        Outcome {
            consumed: true,
            effects: Vec::new(),
        }
    }

    /// Ends a command: the dirty span becomes one `Edit`, then the cursor or selection.
    fn finish(&mut self, mut ctx: Ctx, view: &View, was_visual: bool) -> Outcome {
        if self.mode == Mode::Normal {
            ctx.cursor = ctx.text.on_char(ctx.cursor);
        }
        if !ctx.vertical {
            self.want_col = None;
        }
        // A squash rewrites the text, so it goes first and the cursor after it.
        let (mut effects, others): (Vec<_>, Vec<_>) = ctx
            .effects
            .drain(..)
            .partition(|e| matches!(e, Effect::Squash { .. }));
        ctx.effects = others;
        let squashed = !effects.is_empty();
        if let Some(d) = ctx.dirty {
            let pos = self.pos(&ctx.text, d.start);
            self.set_mark('.', pos);
            let text = ctx.text.string(d.start..d.new_end);
            effects.push(Effect::Edit {
                range: d.start..d.old_end,
                text,
            });
        }
        match self.mode {
            Mode::VisualBlock => {
                self.head = ctx.text.on_char(ctx.cursor);
                self.anchor = self.anchor.min(ctx.text.len());
                let head = self.head;
                self.shown = Some(head..head);
                effects.push(Effect::Select { anchor: head, head });
            }
            Mode::Visual | Mode::VisualLine => {
                self.head = ctx.text.on_char(ctx.cursor);
                self.anchor = self.anchor.min(ctx.text.len());
                let (anchor, head) = self.selection(&ctx.text);
                self.shown = Some(anchor.min(head)..anchor.max(head));
                effects.push(Effect::Select { anchor, head });
            }
            _ => {
                self.shown = None;
                if ctx.dirty.is_some() || squashed || ctx.cursor != view.cursor || was_visual {
                    effects.push(Effect::Cursor(ctx.cursor));
                }
            }
        }
        effects.append(&mut ctx.effects);
        Outcome {
            consumed: true,
            effects,
        }
    }

    /// The editor selection for the visual selection: vim's is inclusive of the char under
    /// the head, the editor's is not.
    fn selection(&self, t: &Rope) -> (usize, usize) {
        let (a, h) = (self.anchor, self.head);
        if self.mode == Mode::VisualLine {
            let (la, lh) = (t.line_of(a), t.line_of(h));
            if lh >= la {
                (t.line_start(la), t.line_end(lh))
            } else {
                (t.line_end(la), t.line_start(lh))
            }
        } else if h >= a {
            (a, t.next(h))
        } else {
            (t.next(a), h)
        }
    }

    fn leave_visual(&mut self) {
        if self.mode.is_visual() {
            self.last_visual = Some((self.buf, self.mode, self.anchor, self.head));
            self.mode = Mode::Normal;
            self.shown = None;
        }
    }
}

fn key_label(k: &Key) -> String {
    match k {
        Key::Char(c) => c.to_string(),
        Key::Esc => "<Esc>".into(),
        Key::Enter => "<CR>".into(),
        Key::Backspace => "<BS>".into(),
        Key::Tab => "<Tab>".into(),
        Key::Up => "<Up>".into(),
        Key::Down => "<Down>".into(),
        Key::Left => "<Left>".into(),
        Key::Right => "<Right>".into(),
        Key::Ctrl(c) => format!("^{}", c.to_ascii_uppercase()),
    }
}
