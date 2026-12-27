//! Marks and jumps across files: the app shows one file at a time and the engine asks for
//! another with `Effect::Goto`.

use beamarium_vim::{Buf, Effect, Key, Options, View, Vim};
use ropey::Rope;

struct Files {
    vim: Vim,
    texts: Vec<Rope>,
    shown: usize,
    cursor: usize,
}

impl Files {
    fn new(texts: &[&str]) -> Files {
        Files {
            vim: Vim::new(Options::default()),
            texts: texts.iter().map(|t| Rope::from_str(t)).collect(),
            shown: 0,
            cursor: 0,
        }
    }

    fn view(&self) -> View<'_> {
        View {
            buffer: Buf(self.shown as u64),
            text: &self.texts[self.shown],
            cursor: self.cursor,
            selection: self.cursor..self.cursor,
            visible_rows: 0..20,
        }
    }

    /// Shows another file the way the app does when the user opens one.
    fn open(&mut self, file: usize, line: usize) {
        let to = Buf(file as u64);
        let text = self.texts[self.shown].clone();
        let from = View {
            text: &text,
            ..self.view()
        };
        self.vim.switching_file(&from, to);
        self.show(file, line, Some(0));
    }

    fn show(&mut self, file: usize, line: usize, off: Option<usize>) {
        self.shown = file;
        let t = self.texts[file].to_string();
        let start: usize = t.split_inclusive('\n').take(line).map(str::len).sum();
        let line_text = t.split('\n').nth(line).unwrap();
        let off = off.unwrap_or_else(|| line_text.len() - line_text.trim_start().len());
        self.cursor = start + off.min(line_text.len());
    }

    fn keys(&mut self, s: &str) {
        for c in s.chars() {
            let k = match c {
                'O' => Key::Ctrl('o'),
                'I' => Key::Tab,
                c => Key::Char(c),
            };
            let text = self.texts[self.shown].clone();
            let view = View {
                text: &text,
                ..self.view()
            };
            let out = self.vim.handle(k, &view);
            for e in out.effects {
                match e {
                    Effect::Cursor(at) => self.cursor = at,
                    Effect::Goto { buf, line, off } => {
                        let file = buf.0 as usize;
                        let to = Buf(file as u64);
                        let text = self.texts[self.shown].clone();
                        let from = View {
                            text: &text,
                            ..self.view()
                        };
                        self.vim.switching_file(&from, to);
                        self.show(file, line, off);
                    }
                    _ => {}
                }
            }
        }
    }

    fn at(&self) -> (usize, usize) {
        let t = self.texts[self.shown].to_string();
        (self.shown, t[..self.cursor].matches('\n').count())
    }
}

const A: &str = "a0\na1\na2\na3\n";
const B: &str = "b0\nb1\nb2\n";

#[test]
fn ctrl_o_goes_back_to_the_file_left() {
    let mut f = Files::new(&[A, B]);
    f.keys("jj");
    f.open(1, 1);
    f.keys("O");
    assert_eq!(f.at(), (0, 2));
    f.keys("I");
    assert_eq!(f.at(), (1, 1));
}

#[test]
fn ctrl_o_walks_jumps_in_both_files() {
    let mut f = Files::new(&[A, B]);
    f.keys("G");
    f.open(1, 0);
    f.keys("G");
    f.keys("O");
    assert_eq!(f.at(), (1, 0), "back to before G in b");
    f.keys("O");
    assert_eq!(f.at(), (0, 3), "back to a, where it was left");
    f.keys("O");
    assert_eq!(f.at(), (0, 0), "back to before G in a");
    f.keys("II");
    assert_eq!(f.at(), (1, 0));
}

#[test]
fn lowercase_marks_belong_to_one_file() {
    let mut f = Files::new(&[A, B]);
    f.keys("jma");
    f.open(1, 2);
    f.keys("'a");
    assert_eq!(f.at(), (1, 2), "no mark a in b");
    f.keys("O");
    assert_eq!(f.at(), (0, 1));
    f.keys("'a");
    assert_eq!(f.at(), (0, 1));
}

#[test]
fn uppercase_marks_open_their_file() {
    let mut f = Files::new(&[A, B]);
    f.keys("jjmA");
    f.open(1, 1);
    f.keys("'A");
    assert_eq!(f.at(), (0, 2));
    f.keys("O");
    assert_eq!(f.at(), (1, 1), "the mark jump is a jump");
}

#[test]
fn gd_is_a_jump() {
    let mut f = Files::new(&[A, B]);
    f.keys("jgd");
    f.open(1, 2);
    f.keys("O");
    assert_eq!(f.at(), (0, 1));
}
