//! Visual block mode: a rectangle of lines and char columns. Columns count chars from the
//! line start, so a tab is one column.

use std::ops::Range;

use ropey::Rope;

use crate::text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub top: usize,
    pub bottom: usize,
    pub left: usize,
    /// Inclusive; ignored when `to_eol`.
    pub right: usize,
    /// After `$`: every line to its end, however long.
    pub to_eol: bool,
}

/// Where the text an Insert typed on the block's first line is typed again on the others.
#[derive(Clone, Debug)]
pub(crate) struct BlockInsert {
    /// Where the insert began on the block's first line; the cursor goes back there.
    pub start: usize,
    /// The lines below the first that get the text: those the block reached into for `I`
    /// and `c`, all of them for `A`.
    pub lines: Vec<usize>,
    pub col: usize,
    /// `$A`: each line's own end.
    pub eol: bool,
}

impl Block {
    /// The block with corners `anchor` and `head`.
    pub fn new(t: &Rope, anchor: usize, head: usize, to_eol: bool) -> Block {
        let (la, lh) = (t.line_of(anchor), t.line_of(head));
        let (ca, ch) = (t.col(anchor), t.col(head));
        Block {
            top: la.min(lh),
            bottom: la.max(lh),
            left: ca.min(ch),
            right: ca.max(ch),
            to_eol,
        }
    }

    /// A block of the same size with its top left corner at `at`, for `.`.
    pub fn at(t: &Rope, at: usize, height: usize, width: usize, to_eol: bool) -> Block {
        let top = t.line_of(at);
        let left = t.col(at);
        Block {
            top,
            bottom: (top + height - 1).min(t.last_line()),
            left,
            right: left + width - 1,
            to_eol,
        }
    }

    pub fn height(&self) -> usize {
        self.bottom - self.top + 1
    }

    pub fn width(&self) -> usize {
        self.right - self.left + 1
    }

    /// The byte range of the block in each line, top to bottom. A line that ends before
    /// `left` has an empty range at its end.
    pub fn ranges(&self, t: &Rope) -> Vec<Range<usize>> {
        (self.top..=self.bottom.min(t.last_line()))
            .map(|l| {
                let start = col_offset(t, l, self.left);
                let end = if self.to_eol {
                    t.line_end(l)
                } else {
                    col_offset(t, l, self.right + 1)
                };
                start..end.max(start)
            })
            .collect()
    }

    /// The block's text: one line of it per line, joined by newlines.
    pub fn text(&self, t: &Rope) -> String {
        self.ranges(t)
            .into_iter()
            .map(|r| t.string(r))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The offset of char column `col` in line `l`, or the line's end when it is shorter.
pub(crate) fn col_offset(t: &Rope, l: usize, col: usize) -> usize {
    let end = t.line_end(l);
    let mut i = t.line_start(l);
    for _ in 0..col {
        if i >= end {
            break;
        }
        i = t.next(i);
    }
    i
}

/// How many chars line `l` has, not counting its newline.
pub(crate) fn line_width(t: &Rope, l: usize) -> usize {
    t.col(t.line_end(l))
}
