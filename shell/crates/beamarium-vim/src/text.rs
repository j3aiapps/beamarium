use std::ops::Range;

use ropey::{LineType, Rope};

const LINES: LineType = LineType::LF_CR;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Newline,
    Blank,
    Word,
    Punct,
}

pub(crate) fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(crate) fn class(c: char, big: bool) -> Class {
    if c == '\n' || c == '\0' {
        Class::Newline
    } else if c.is_whitespace() {
        Class::Blank
    } else if big || is_word(c) {
        Class::Word
    } else {
        Class::Punct
    }
}

/// Byte-offset helpers over a rope. A line's "end" is the offset of its line break (or the
/// end of the text); the break itself is not part of the line's content.
pub(crate) trait Text {
    fn at(&self, i: usize) -> char;
    fn next(&self, i: usize) -> usize;
    fn prev(&self, i: usize) -> usize;
    fn line_of(&self, i: usize) -> usize;
    fn line_count(&self) -> usize;
    fn line_start(&self, l: usize) -> usize;
    fn line_next(&self, l: usize) -> usize;
    fn line_end(&self, l: usize) -> usize;
    fn string(&self, r: Range<usize>) -> String;

    fn last_line(&self) -> usize {
        self.line_count() - 1
    }

    /// The text ends with a line break, so its last line is whole and nothing follows it.
    fn ends_with_newline(&self) -> bool;

    fn is_empty_line(&self, l: usize) -> bool {
        self.line_start(l) == self.line_end(l)
    }

    /// The last char of the line, or the line start when the line is empty.
    fn last_char(&self, l: usize) -> usize {
        let (s, e) = (self.line_start(l), self.line_end(l));
        if e > s { self.prev(e) } else { s }
    }

    fn indent_end(&self, l: usize) -> usize {
        let e = self.line_end(l);
        let mut i = self.line_start(l);
        while i < e && matches!(self.at(i), ' ' | '\t') {
            i = self.next(i);
        }
        i
    }

    /// First non-blank char, or the last char when the line is blank.
    fn first_nonblank(&self, l: usize) -> usize {
        let i = self.indent_end(l);
        if i < self.line_end(l) {
            i
        } else {
            self.last_char(l)
        }
    }

    /// Normal mode keeps the cursor on a char, never on the line break.
    fn on_char(&self, i: usize) -> usize {
        let l = self.line_of(i).min(self.last_line());
        i.min(self.last_char(l))
    }

    fn col(&self, i: usize) -> usize {
        let mut c = 0;
        let mut j = self.line_start(self.line_of(i));
        while j < i {
            j = self.next(j);
            c += 1;
        }
        c
    }

    fn at_col(&self, l: usize, col: usize) -> usize {
        let last = self.last_char(l);
        let mut i = self.line_start(l);
        for _ in 0..col {
            if i >= last {
                break;
            }
            i = self.next(i);
        }
        i
    }

    fn is_blank_line_prefix(&self, l: usize, until: usize) -> bool {
        let mut i = self.line_start(l);
        while i < until {
            if !matches!(self.at(i), ' ' | '\t') {
                return false;
            }
            i = self.next(i);
        }
        true
    }
}

impl Text for Rope {
    fn at(&self, i: usize) -> char {
        if i < self.len() { self.char(i) } else { '\0' }
    }

    fn next(&self, i: usize) -> usize {
        if i < self.len() {
            i + self.char(i).len_utf8()
        } else {
            self.len()
        }
    }

    fn prev(&self, i: usize) -> usize {
        if i == 0 {
            0
        } else {
            self.floor_char_boundary(i.min(self.len()) - 1)
        }
    }

    fn line_of(&self, i: usize) -> usize {
        self.byte_to_line_idx(i.min(self.len()), LINES)
    }

    /// Lines as vim counts them: the empty "line" after a final line break is not one.
    fn line_count(&self) -> usize {
        let n = self.len_lines(LINES);
        if n > 1 && self.ends_with_newline() {
            n - 1
        } else {
            n
        }
    }

    fn ends_with_newline(&self) -> bool {
        self.len() > 0 && self.byte(self.len() - 1) == b'\n'
    }

    fn line_start(&self, l: usize) -> usize {
        self.line_to_byte_idx(l.min(self.len_lines(LINES) - 1), LINES)
    }

    fn line_next(&self, l: usize) -> usize {
        if l + 1 >= self.len_lines(LINES) {
            self.len()
        } else {
            self.line_to_byte_idx(l + 1, LINES)
        }
    }

    fn line_end(&self, l: usize) -> usize {
        let (s, mut e) = (self.line_start(l), self.line_next(l));
        if e > s && self.byte(e - 1) == b'\n' {
            e -= 1;
        }
        if e > s && self.byte(e - 1) == b'\r' {
            e -= 1;
        }
        e
    }

    fn string(&self, r: Range<usize>) -> String {
        self.slice(r).to_string()
    }
}
