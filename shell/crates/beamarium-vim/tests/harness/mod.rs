#![allow(dead_code)]

use std::ops::Range;

use beamarium_vim::{Effect, Key, Mode, Options, View, Vim};
use ropey::Rope;

/// A stand-in for the app and its editor: it feeds keys to the engine and applies each
/// outcome the way the app will, including typing unconsumed keys itself.
pub struct Ed {
    pub vim: Vim,
    pub text: Rope,
    pub cursor: usize,
    pub selection: Range<usize>,
    pub rows: Range<usize>,
    pub clipboard: Option<String>,
    /// Every effect other than Edit, Cursor and Select, in order.
    pub log: Vec<Effect>,
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    typing: bool,
}

/// `|` marks the cursor.
pub fn ed(s: &str) -> Ed {
    ed_with(s, Options::default())
}

pub fn ed_with(s: &str, options: Options) -> Ed {
    let cursor = s.find('|').expect("cursor marker");
    let text = Rope::from_str(&s.replacen('|', "", 1));
    Ed {
        vim: Vim::new(options),
        text,
        cursor,
        selection: cursor..cursor,
        rows: 0..0,
        clipboard: None,
        log: Vec::new(),
        undo: Vec::new(),
        redo: Vec::new(),
        typing: false,
    }
}

/// Parses `"d2w"`, `"cwfoo<Esc>"`, `"<C-r>"`. `<lt>` is a literal `<`.
pub fn keys(s: &str) -> Vec<Key> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(end) = rest.find('>')
        {
            let name = &rest[1..end];
            let key = match name {
                "Esc" => Some(Key::Esc),
                "CR" => Some(Key::Enter),
                "BS" => Some(Key::Backspace),
                "Tab" => Some(Key::Tab),
                "Up" => Some(Key::Up),
                "Down" => Some(Key::Down),
                "Left" => Some(Key::Left),
                "Right" => Some(Key::Right),
                "lt" => Some(Key::Char('<')),
                _ => name
                    .strip_prefix("C-")
                    .and_then(|c| c.chars().next())
                    .map(Key::Ctrl),
            };
            if let Some(key) = key {
                out.push(key);
                rest = &rest[end + 1..];
                continue;
            }
        }
        out.push(Key::Char(c));
        rest = &rest[c.len_utf8()..];
    }
    out
}

impl Ed {
    pub fn rows(mut self, rows: Range<usize>) -> Self {
        self.rows = rows;
        self
    }

    pub fn keys(&mut self, s: &str) -> &mut Self {
        for k in keys(s) {
            self.key(k);
        }
        self
    }

    pub fn key(&mut self, k: Key) -> beamarium_vim::Outcome {
        self.vim.set_clipboard(self.clipboard.clone());
        let view = View {
            buffer: beamarium_vim::Buf::default(),
            text: &self.text,
            cursor: self.cursor,
            selection: self.selection.clone(),
            visible_rows: self.rows.clone(),
        };
        let out = self.vim.handle(k, &view);
        if out.consumed {
            self.typing = false;
            let mut moved_by_editor = false;
            for e in out.effects.clone() {
                moved_by_editor |= matches!(e, Effect::Undo | Effect::Redo);
                self.apply(e);
            }
            if moved_by_editor {
                self.editor_moved();
            }
        } else {
            assert!(
                out.effects.is_empty(),
                "unconsumed key with effects: {out:?}"
            );
            self.type_key(k);
        }
        out
    }

    /// The editor moved the cursor itself, as a mouse click would.
    pub fn click(&mut self, at: usize) {
        self.cursor = at;
        self.selection = at..at;
        self.editor_moved();
    }

    fn editor_moved(&mut self) {
        let view = View {
            buffer: beamarium_vim::Buf::default(),
            text: &self.text,
            cursor: self.cursor,
            selection: self.selection.clone(),
            visible_rows: self.rows.clone(),
        };
        if let Some(e) = self.vim.cursor_moved(&view) {
            self.apply(e);
        }
    }

    fn snapshot(&mut self) {
        self.undo.push((self.text.to_string(), self.cursor));
        self.redo.clear();
    }

    fn apply(&mut self, e: Effect) {
        match e {
            Effect::Edit { range, text } => {
                self.snapshot();
                self.text.remove(range.clone());
                self.text.insert(range.start, &text);
                self.cursor = range.start + text.len();
                self.selection = self.cursor..self.cursor;
            }
            Effect::Cursor(c) => {
                self.cursor = c;
                self.selection = c..c;
            }
            Effect::Select { anchor, head } => {
                self.cursor = head;
                self.selection = anchor.min(head)..anchor.max(head);
            }
            Effect::Undo | Effect::Redo => {
                let (from, to) = if e == Effect::Undo {
                    (&mut self.undo, &mut self.redo)
                } else {
                    (&mut self.redo, &mut self.undo)
                };
                if let Some((text, cursor)) = from.pop() {
                    to.push((self.text.to_string(), self.cursor));
                    self.text = Rope::from_str(&text);
                    self.cursor = cursor.min(self.text.len());
                    self.selection = self.cursor..self.cursor;
                }
                self.log.push(e);
            }
            Effect::Squash {
                at,
                len_before,
                ref before,
                ref after,
            } => {
                // As the app does: undo back to the text the command began with, then one
                // edit; if that text is not there, replace the region as it is.
                let held = |t: &Rope| {
                    t.len() == len_before && t.slice(at..at + before.len()) == before.as_str()
                };
                let mut undone = Vec::new();
                while !held(&self.text)
                    && let Some(step) = self.undo.pop()
                {
                    undone.push((self.text.to_string(), self.cursor));
                    self.text = Rope::from_str(&step.0);
                }
                let end = if held(&self.text) {
                    at + before.len()
                } else {
                    while let Some((text, _)) = undone.pop() {
                        self.text = Rope::from_str(&text);
                    }
                    self.text.len() - (len_before - at - before.len())
                };
                self.apply(Effect::Edit {
                    range: at..end,
                    text: after.clone(),
                });
                self.log.push(e);
            }
            Effect::Yank {
                ref text,
                system: true,
                ..
            } => {
                self.clipboard = Some(text.clone());
                self.log.push(e);
            }
            other => self.log.push(other),
        }
    }

    fn type_key(&mut self, k: Key) {
        if !self.typing {
            self.snapshot();
            self.typing = true;
        }
        let c = self.cursor;
        match k {
            Key::Char(ch) => self.insert(&ch.to_string()),
            Key::Enter => self.insert("\n"),
            Key::Tab => self.insert("\t"),
            Key::Backspace if c > 0 => {
                let p = self.text.floor_char_boundary(c - 1);
                self.text.remove(p..c);
                self.cursor = p;
            }
            Key::Left if c > 0 => self.cursor = self.text.floor_char_boundary(c - 1),
            Key::Right if c < self.text.len() => self.cursor = self.text.ceil_char_boundary(c + 1),
            _ => {}
        }
        self.selection = self.cursor..self.cursor;
    }

    fn insert(&mut self, s: &str) {
        self.text.insert(self.cursor, s);
        self.cursor += s.len();
    }

    /// The text with `|` at the cursor.
    pub fn show(&self) -> String {
        let mut s = self.text.to_string();
        s.insert(self.cursor, '|');
        s
    }

    pub fn selected(&self) -> String {
        self.text.slice(self.selection.clone()).to_string()
    }

    pub fn mode(&self) -> Mode {
        self.vim.mode()
    }

    pub fn bells(&self) -> usize {
        self.log.iter().filter(|e| **e == Effect::Bell).count()
    }
}

/// Runs `keys` on `start` and returns the result with `|` at the cursor.
pub fn run(start: &str, k: &str) -> String {
    let mut e = ed(start);
    e.keys(k);
    e.show()
}
