use ropey::Rope;

use crate::parse::{Find, Motion, Obj};
use crate::text::{Class, Text, class, is_word};
use crate::{Ctx, Effect, RevealAt, Search, Vim, search};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

/// The text an operator acts on: a byte range, or whole lines (first and last, inclusive).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Span {
    Chars(std::ops::Range<usize>),
    Lines(usize, usize),
}

impl Vim {
    /// Where `m` goes from the cursor. `op` is true when an operator waits for it, which lets
    /// `l` reach the end of the line. `None` means the motion fails (vim beeps).
    pub(crate) fn motion(
        &mut self,
        ctx: &mut Ctx,
        m: Motion,
        count: Option<usize>,
        op: bool,
    ) -> Option<(usize, Kind)> {
        use Kind::*;
        use Motion::*;
        let n = count.unwrap_or(1);
        let cur = ctx.cursor;
        let t = &ctx.text;
        let line = t.line_of(cur);
        let moved = |p: usize| (p != cur).then_some(p);
        let res = match m {
            Left => {
                let s = t.line_start(line);
                let mut p = cur;
                for _ in 0..n {
                    if p > s {
                        p = t.prev(p);
                    }
                }
                (moved(p)?, Exclusive)
            }
            Right => {
                let end = if op {
                    t.line_end(line)
                } else {
                    t.last_char(line)
                };
                let mut p = cur;
                for _ in 0..n {
                    if p < end {
                        p = t.next(p);
                    }
                }
                if op {
                    (p, Exclusive)
                } else {
                    (moved(p)?, Exclusive)
                }
            }
            Up | Down => {
                let l = if m == Up {
                    line.saturating_sub(n)
                } else {
                    (line + n).min(t.last_line())
                };
                if l == line {
                    return None;
                }
                let col = *self.want_col.get_or_insert_with(|| t.col(cur));
                ctx.vertical = true;
                (t.at_col(l, col), Linewise)
            }
            WordFwd(big) => {
                let mut p = cur;
                for _ in 0..n {
                    p = word_fwd(t, p, big);
                }
                (if op { p } else { moved(t.on_char(p))? }, Exclusive)
            }
            WordBack(big) => {
                let mut p = cur;
                for _ in 0..n {
                    p = word_back(t, p, big);
                }
                (moved(p)?, Exclusive)
            }
            WordEnd(big) => {
                let mut p = cur;
                for _ in 0..n {
                    p = word_end(t, p, big);
                }
                (moved(p)?, Inclusive)
            }
            WordEndBack(big) => {
                let mut p = cur;
                for _ in 0..n {
                    p = word_end_back(t, p, big);
                }
                (moved(p)?, Inclusive)
            }
            LineStart => (t.line_start(line), Exclusive),
            FirstNonBlank => (t.first_nonblank(line), Exclusive),
            LineEnd => {
                self.want_col = Some(usize::MAX);
                ctx.vertical = true;
                (t.last_char((line + n - 1).min(t.last_line())), Inclusive)
            }
            NextLine | PrevLine => {
                let l = if m == NextLine {
                    line + n
                } else {
                    line.checked_sub(n)?
                };
                if l > t.last_line() {
                    return None;
                }
                (t.first_nonblank(l), Linewise)
            }
            FirstLine | LastLine => {
                let l = match count {
                    Some(c) => c.saturating_sub(1).min(t.last_line()),
                    None if m == FirstLine => 0,
                    None => t.last_line(),
                };
                (t.first_nonblank(l), Linewise)
            }
            Find(f, c) => {
                self.last_find = Some((f, c));
                find_char(t, cur, f, c, n, false)?
            }
            RepeatFind { reverse } => {
                let (f, c) = self.last_find?;
                find_char(t, cur, if reverse { f.reversed() } else { f }, c, n, true)?
            }
            Match => match count {
                Some(pct) => {
                    let l = (pct.min(100) * t.line_count()).div_ceil(100).max(1) - 1;
                    (t.first_nonblank(l), Linewise)
                }
                None => {
                    let end = t.line_end(line);
                    let mut p = cur;
                    while p < end && !"()[]{}".contains(t.at(p)) {
                        p = t.next(p);
                    }
                    (match_bracket(t, p)?, Inclusive)
                }
            },
            ParaFwd => {
                let last = t.last_line();
                let mut l = line;
                for _ in 0..n {
                    while l < last && t.is_empty_line(l) {
                        l += 1;
                    }
                    while l < last && !t.is_empty_line(l) {
                        l += 1;
                    }
                }
                let p = if t.is_empty_line(l) {
                    t.line_start(l)
                } else {
                    t.line_end(l)
                };
                (moved(p)?, Exclusive)
            }
            ParaBack => {
                let mut l = line;
                for _ in 0..n {
                    while l > 0 && t.is_empty_line(l) {
                        l -= 1;
                    }
                    while l > 0 && !t.is_empty_line(l) {
                        l -= 1;
                    }
                }
                (moved(t.line_start(l))?, Exclusive)
            }
            ScreenTop | ScreenMid | ScreenBottom => {
                let (top, bottom) = (ctx.rows.start, ctx.rows.end.max(ctx.rows.start + 1) - 1);
                let off = self.options.scroll_off.min((bottom - top) / 2);
                let lo = if top == 0 { 0 } else { top + off };
                let hi = if bottom >= t.last_line() {
                    bottom
                } else {
                    bottom - off
                };
                let l = match m {
                    ScreenTop => (top + n - 1).max(lo).min(bottom),
                    ScreenBottom => bottom.saturating_sub(n - 1).min(hi).max(top),
                    _ => (top + bottom) / 2,
                };
                (t.first_nonblank(l.min(t.last_line())), Linewise)
            }
            HalfDown | HalfUp => {
                let amount = count.unwrap_or((ctx.rows.len() / 2).max(1));
                let (l, top) = if m == HalfDown {
                    let l = (line + amount).min(t.last_line());
                    (l, (ctx.rows.start + amount).min(t.last_line()))
                } else {
                    (
                        line.saturating_sub(amount),
                        ctx.rows.start.saturating_sub(amount),
                    )
                };
                if l == line {
                    return None;
                }
                ctx.effects.push(Effect::Reveal {
                    row: top,
                    at: RevealAt::Top,
                });
                (t.first_nonblank(l), Linewise)
            }
            PageDown | PageUp => {
                let page = ctx.rows.len().saturating_sub(2).max(1) * n;
                let (l, reveal) = if m == PageDown {
                    let top = (ctx.rows.start + page).min(t.last_line());
                    (
                        top.max(line),
                        Effect::Reveal {
                            row: top,
                            at: RevealAt::Top,
                        },
                    )
                } else {
                    let bottom = (ctx.rows.end.max(1) - 1).saturating_sub(page);
                    (
                        bottom.min(line),
                        Effect::Reveal {
                            row: bottom,
                            at: RevealAt::Bottom,
                        },
                    )
                };
                if l == line {
                    return None;
                }
                ctx.effects.push(reveal);
                (t.first_nonblank(l), Linewise)
            }
            SearchNext { reverse } => {
                let s = self.search.as_ref()?;
                self.highlight = true;
                (search::find(t, s, cur, s.forward != reverse, n)?, Exclusive)
            }
            Mark { name, exact } => {
                let p = self.mark(t, name)?;
                if exact {
                    (p, Exclusive)
                } else {
                    (t.first_nonblank(t.line_of(p)), Linewise)
                }
            }
            LastNonBlank => {
                let l = (line + n - 1).min(t.last_line());
                let (s, mut e) = (t.line_start(l), t.line_end(l));
                while e > s && t.at(t.prev(e)).is_whitespace() {
                    e = t.prev(e);
                }
                (if e > s { t.prev(e) } else { s }, Inclusive)
            }
            Star { forward } => {
                let end = t.line_end(line);
                let mut s = cur;
                while s < end && !is_word(t.at(s)) {
                    s = t.next(s);
                }
                if s >= end {
                    return None;
                }
                while s > t.line_start(line) && is_word(t.at(t.prev(s))) {
                    s = t.prev(s);
                }
                let mut e = s;
                while e < end && is_word(t.at(e)) {
                    e = t.next(e);
                }
                let search = Search {
                    pattern: t.string(s..e),
                    forward,
                    whole_word: true,
                    case_sensitive: true,
                };
                let from = if forward { cur } else { s };
                let p = search::find(t, &search, from, forward, n);
                self.search = Some(search);
                self.highlight = true;
                (p?, Exclusive)
            }
        };
        Some(res)
    }

    /// The span a text object covers around the cursor.
    pub(crate) fn text_object(
        t: &Rope,
        cur: usize,
        obj: Obj,
        around: bool,
        n: usize,
    ) -> Option<Span> {
        match obj {
            Obj::Word { big } => Some(word_object(t, cur, big, around, n)),
            Obj::Quote(q) => quote_object(t, cur, q, around),
            Obj::Bracket(open, close) => bracket_object(t, cur, open, close, around, n),
            Obj::Para => Some(para_object(t, cur, around, n)),
        }
    }
}

fn cls(t: &Rope, i: usize, big: bool) -> Class {
    class(t.at(i), big)
}

fn is_empty_line_at(t: &Rope, i: usize) -> bool {
    t.at(i) == '\n' && (i == 0 || t.at(t.prev(i)) == '\n')
}

fn word_fwd(t: &Rope, mut i: usize, big: bool) -> usize {
    let len = t.len();
    let c0 = cls(t, i, big);
    if matches!(c0, Class::Word | Class::Punct) {
        while i < len && cls(t, i, big) == c0 {
            i = t.next(i);
        }
    }
    loop {
        match t.at(i) {
            '\0' => return len,
            '\n' => {
                i = t.next(i);
                if matches!(t.at(i), '\n' | '\0') {
                    return i;
                }
            }
            c if c.is_whitespace() => i = t.next(i),
            _ => return i,
        }
    }
}

fn word_end(t: &Rope, start: usize, big: bool) -> usize {
    let len = t.len();
    let mut i = t.next(start);
    while i < len && t.at(i).is_whitespace() {
        i = t.next(i);
    }
    if i >= len {
        return start;
    }
    let c0 = cls(t, i, big);
    while t.next(i) < len && cls(t, t.next(i), big) == c0 {
        i = t.next(i);
    }
    i
}

fn word_back(t: &Rope, i: usize, big: bool) -> usize {
    if i == 0 {
        return 0;
    }
    let mut i = t.prev(i);
    loop {
        let c = t.at(i);
        if c == '\n' && is_empty_line_at(t, i) {
            return i;
        }
        if !c.is_whitespace() {
            break;
        }
        if i == 0 {
            return 0;
        }
        i = t.prev(i);
    }
    let c0 = cls(t, i, big);
    while i > 0 && cls(t, t.prev(i), big) == c0 {
        i = t.prev(i);
    }
    i
}

fn word_end_back(t: &Rope, mut i: usize, big: bool) -> usize {
    let c0 = cls(t, i, big);
    if matches!(c0, Class::Word | Class::Punct) {
        while i > 0 && cls(t, i, big) == c0 {
            i = t.prev(i);
        }
        if cls(t, i, big) == c0 {
            return 0;
        }
    } else if i == 0 {
        return 0;
    } else {
        i = t.prev(i);
    }
    while i > 0 && t.at(i).is_whitespace() && !is_empty_line_at(t, i) {
        i = t.prev(i);
    }
    i
}

/// `cw` on a word changes to the end of that word, like `ce`, but stays put when the
/// cursor is already on the word's last char.
pub(crate) fn change_word_end(t: &Rope, cur: usize, big: bool, n: usize) -> usize {
    let mut i = cur;
    for k in 0..n {
        let at_end = cls(t, t.next(i), big) != cls(t, i, big);
        if !(k == 0 && at_end) {
            i = word_end(t, i, big);
        }
    }
    i
}

fn find_char(
    t: &Rope,
    cur: usize,
    f: Find,
    c: char,
    n: usize,
    repeat: bool,
) -> Option<(usize, Kind)> {
    let l = t.line_of(cur);
    let (s, e) = (t.line_start(l), t.line_end(l));
    let mut p = cur;
    let skip_adjacent = repeat && matches!(f, Find::Till | Find::TillBack);
    for k in 0..n {
        loop {
            match f {
                Find::To | Find::Till => {
                    p = t.next(p);
                    if p >= e {
                        return None;
                    }
                }
                Find::Back | Find::TillBack => {
                    if p <= s {
                        return None;
                    }
                    p = t.prev(p);
                }
            }
            let adjacent = match f {
                Find::Till => t.next(cur) == p,
                Find::TillBack => t.prev(cur) == p,
                _ => false,
            };
            if t.at(p) == c && !(k == 0 && skip_adjacent && adjacent) {
                break;
            }
        }
    }
    Some(match f {
        Find::To => (p, Kind::Inclusive),
        Find::Till => (t.prev(p), Kind::Inclusive),
        Find::Back => (p, Kind::Exclusive),
        Find::TillBack => (t.next(p), Kind::Exclusive),
    })
}

fn match_bracket(t: &Rope, p: usize) -> Option<usize> {
    let c = t.at(p);
    let (open, close, forward) = match c {
        '(' => ('(', ')', true),
        '[' => ('[', ']', true),
        '{' => ('{', '}', true),
        ')' => ('(', ')', false),
        ']' => ('[', ']', false),
        '}' => ('{', '}', false),
        _ => return None,
    };
    let mut depth = 0usize;
    let mut i = p;
    loop {
        match t.at(i) {
            x if x == open => {
                if forward {
                    depth += 1
                } else {
                    depth -= 1
                }
            }
            x if x == close => {
                if forward {
                    depth -= 1
                } else {
                    depth += 1
                }
            }
            _ => {}
        }
        if depth == 0 {
            return Some(i);
        }
        if forward {
            i = t.next(i);
            if i >= t.len() {
                return None;
            }
        } else {
            if i == 0 {
                return None;
            }
            i = t.prev(i);
        }
    }
}

/// The open bracket that encloses `i` (exclusive), skipping balanced pairs.
fn open_before(t: &Rope, mut i: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    while i > 0 {
        i = t.prev(i);
        match t.at(i) {
            c if c == close => depth += 1,
            c if c == open => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn match_pair(t: &Rope, o: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = o;
    loop {
        match t.at(i) {
            '\0' => return None,
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i = t.next(i);
    }
}

fn bracket_object(
    t: &Rope,
    cur: usize,
    open: char,
    close: char,
    around: bool,
    n: usize,
) -> Option<Span> {
    let mut o = match t.at(cur) {
        c if c == open => cur,
        c if c == close => open_before(t, cur, open, close)?,
        _ => open_before(t, cur, open, close)?,
    };
    for _ in 1..n {
        o = open_before(t, o, open, close)?;
    }
    let c = match_pair(t, o, open, close)?;
    if around {
        return Some(Span::Chars(o..t.next(c)));
    }
    let (lo, lc) = (t.line_of(o), t.line_of(c));
    let starts_line = lc > lo && t.next(o) == t.line_end(lo);
    let close_alone = lc > lo && t.is_blank_line_prefix(lc, c);
    Some(match (starts_line, close_alone) {
        (true, true) if lo < lc - 1 => Span::Lines(lo + 1, lc - 1),
        (true, true) => Span::Chars(t.line_start(lc)..t.line_start(lc)),
        (true, false) => Span::Chars(t.line_start(lo + 1)..c),
        (false, true) => Span::Chars(t.next(o)..t.line_end(lc - 1)),
        (false, false) => Span::Chars(t.next(o)..c),
    })
}

fn quote_object(t: &Rope, cur: usize, q: char, around: bool) -> Option<Span> {
    let l = t.line_of(cur);
    let (s, e) = (t.line_start(l), t.line_end(l));
    let mut quotes = Vec::new();
    let mut i = s;
    while i < e {
        let c = t.at(i);
        if c == '\\' {
            i = t.next(i);
        } else if c == q {
            quotes.push(i);
        }
        i = t.next(i);
    }
    let pairs: Vec<(usize, usize)> = quotes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[o, c]| (o, c))
        .collect();
    let &(o, c) = pairs
        .iter()
        .find(|(o, c)| *o <= cur && cur <= *c)
        .or_else(|| pairs.iter().find(|(o, _)| *o > cur))?;
    if !around {
        return Some(Span::Chars(t.next(o)..c));
    }
    let mut end = t.next(c);
    while end < e && matches!(t.at(end), ' ' | '\t') {
        end = t.next(end);
    }
    let mut start = o;
    if end == t.next(c) {
        while start > s && matches!(t.at(t.prev(start)), ' ' | '\t') {
            start = t.prev(start);
        }
    }
    Some(Span::Chars(start..end))
}

fn word_object(t: &Rope, cur: usize, big: bool, around: bool, n: usize) -> Span {
    let l = t.line_of(cur);
    let (ls, le) = (t.line_start(l), t.line_end(l));
    let run_end = |i: usize| {
        let c0 = cls(t, i, big);
        let mut e = i;
        while e < le && cls(t, e, big) == c0 {
            e = t.next(e);
        }
        e
    };
    let blank = |i: usize| i < le && cls(t, i, big) == Class::Blank;
    let mut s = cur.min(le);
    let c0 = cls(t, s, big);
    while s > ls && cls(t, t.prev(s), big) == c0 {
        s = t.prev(s);
    }
    let mut e = run_end(s);
    if !around {
        for _ in 1..n {
            if e >= le {
                break;
            }
            e = run_end(e);
        }
        return Span::Chars(s..e);
    }
    if blank(s) {
        for _ in 0..n {
            if blank(e) {
                e = run_end(e);
            }
            if e < le {
                e = run_end(e);
            }
        }
        return Span::Chars(s..e);
    }
    for k in 0..n {
        if k > 0 && e < le && !blank(e) {
            e = run_end(e);
        }
        if blank(e) {
            e = run_end(e);
        } else if k == 0 {
            while s > ls && cls(t, t.prev(s), big) == Class::Blank {
                s = t.prev(s);
            }
        }
    }
    Span::Chars(s..e)
}

fn para_object(t: &Rope, cur: usize, around: bool, n: usize) -> Span {
    let last = t.last_line();
    let l = t.line_of(cur);
    let empty = t.is_empty_line(l);
    let mut s = l;
    while s > 0 && t.is_empty_line(s - 1) == empty {
        s -= 1;
    }
    let extend = |f: usize| {
        if f >= last {
            return f;
        }
        let e = t.is_empty_line(f + 1);
        let mut f = f + 1;
        while f < last && t.is_empty_line(f + 1) == e {
            f += 1;
        }
        f
    };
    let mut f = s;
    while f < last && t.is_empty_line(f + 1) == empty {
        f += 1;
    }
    let runs = if around { 2 * n - 1 } else { n - 1 };
    let before = f;
    for _ in 0..runs {
        f = extend(f);
    }
    if around && !empty && f == before {
        while s > 0 && t.is_empty_line(s - 1) {
            s -= 1;
        }
    }
    Span::Lines(s, f)
}
