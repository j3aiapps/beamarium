use ropey::Rope;

use crate::block::{Block, BlockInsert, col_offset, line_width};
use crate::motion::{Kind, Span, change_word_end};
use crate::parse::{Act, Cmd, InsertAt, Motion, Op, Target};
use crate::text::{Class, Text, class};
use crate::{
    Buf, Change, CommandLine, Ctx, Effect, Ex, Key, Mode, Options, Pos, RegKind, Register,
    RevealAt, Search, Session, Subst, View, Vim, search,
};

impl Vim {
    pub(crate) fn run_normal(&mut self, cmd: Cmd, ctx: &mut Ctx) {
        let n = cmd.count.unwrap_or(1);
        let mut change = true;
        match cmd.act {
            Act::Move(m) => {
                change = false;
                if let Motion::Mark { name, exact } = m
                    && let Some(p) = self.get_mark(name)
                    && p.buf != self.buf
                {
                    self.push_jump(&ctx.text, ctx.cursor);
                    self.goto(ctx, p, exact);
                    return;
                }
                match self.motion(ctx, m, cmd.count, false) {
                    Some((p, _)) => {
                        if m.is_jump() {
                            self.push_jump(&ctx.text, ctx.cursor);
                        }
                        ctx.cursor = p;
                    }
                    None => ctx.bell(),
                }
            }
            Act::Op(
                op,
                Target::Block {
                    height,
                    width,
                    to_eol,
                },
            ) => {
                let b = Block::at(&ctx.text, ctx.cursor, height, width, to_eol);
                self.block_op(ctx, cmd.reg, op, b);
                return;
            }
            Act::Op(op, target) => {
                change = op != Op::Yank;
                match self.op_span(ctx, op, target, cmd.count) {
                    Some(span) => self.apply(ctx, op, cmd.reg, span, 1),
                    None => {
                        ctx.bell();
                        return;
                    }
                }
            }
            Act::Put { before, after } => self.put(ctx, cmd.reg, before, after, n),
            Act::Insert(at) => self.start_insert(ctx, at),
            Act::ReplaceMode => self.mode = Mode::Replace,
            Act::ReplaceChar(c) => replace_chars(ctx, c, n),
            Act::ToggleCase => {
                let t = &ctx.text;
                let end = t.line_end(t.line_of(ctx.cursor));
                let mut e = ctx.cursor;
                for _ in 0..n {
                    if e < end {
                        e = t.next(e);
                    }
                }
                let s = case(&t.string(ctx.cursor..e), Op::Toggle);
                ctx.edit(ctx.cursor..e, &s);
                ctx.cursor = e;
            }
            Act::Join { spaces } => {
                let l = ctx.text.line_of(ctx.cursor);
                if l == ctx.text.last_line() {
                    ctx.bell();
                    return;
                }
                join(ctx, l, n.max(2) - 1, spaces);
            }
            Act::Undo | Act::Redo => {
                change = false;
                let e = if cmd.act == Act::Undo {
                    Effect::Undo
                } else {
                    Effect::Redo
                };
                ctx.effects.extend(std::iter::repeat_n(e, n));
            }
            Act::Repeat => {
                change = false;
                self.repeat(ctx, cmd.count);
            }
            Act::Visual(mode) => {
                change = false;
                self.mode = mode;
                self.anchor = ctx.cursor;
            }
            Act::Reselect => {
                change = false;
                match self.last_visual.filter(|v| v.0 == self.buf) {
                    Some((_, mode, a, h)) => {
                        self.mode = mode;
                        self.anchor = a.min(ctx.text.len());
                        ctx.cursor = h.min(ctx.text.len());
                    }
                    None => ctx.bell(),
                }
            }
            Act::Scroll(at) => {
                change = false;
                let row = ctx.text.line_of(ctx.cursor);
                ctx.effects.push(Effect::Reveal { row, at });
            }
            Act::CommandLine(prompt) => {
                change = false;
                self.command_line = Some(CommandLine {
                    prompt,
                    text: String::new(),
                });
            }
            Act::Cancel => change = false,
            Act::Increment { up } => increment(ctx, if up { n as i64 } else { -(n as i64) }),
            Act::RepeatSubst => match self.last_subst.clone() {
                Some(sub) => {
                    let l = ctx.text.line_of(ctx.cursor);
                    let once = Subst {
                        global: false,
                        ..sub
                    };
                    if !substitute(ctx, l, l, &once) {
                        ctx.bell();
                    }
                }
                None => ctx.bell(),
            },
            Act::SetMark(c) => {
                change = false;
                let pos = self.pos(&ctx.text, ctx.cursor);
                self.set_mark(c, pos);
            }
            Act::Record(c) => {
                change = false;
                self.recording = Some((c, Vec::new()));
            }
            Act::Play(c) => {
                change = false;
                self.play(ctx, c, n);
            }
            Act::Jump { back } => {
                change = false;
                self.walk_jumps(ctx, back, n);
            }
            Act::ScrollLines { down } => {
                change = false;
                scroll_lines(ctx, down, n, self.options.scroll_off);
            }
            Act::Quit { write } => {
                change = false;
                let ex = if write { Ex::WriteQuit } else { Ex::ForceQuit };
                ctx.effects.push(Effect::Ex(ex));
            }
            Act::Ide(ide) => {
                change = false;
                if ide == crate::Ide::Definition {
                    self.push_jump(&ctx.text, ctx.cursor);
                }
                ctx.effects.push(Effect::Ide(ide));
            }
            Act::SelectObject { .. }
            | Act::VisualOp { .. }
            | Act::VisualPut
            | Act::VisualJoin { .. }
            | Act::VisualReplace(_)
            | Act::SwapEnds { .. }
            | Act::VisualInsert { .. } => change = false,
        }
        if change {
            self.record(ctx, cmd, n);
        }
    }

    /// A change either is complete now, or opens an Insert/Replace session that `.` replays
    /// together with what gets typed in it.
    fn record(&mut self, ctx: &Ctx, cmd: Cmd, n: usize) {
        if matches!(self.mode, Mode::Insert | Mode::Replace) {
            let counted = matches!(cmd.act, Act::Insert(_) | Act::ReplaceMode);
            self.session = Some(Session {
                cmd,
                keys: Vec::new(),
                repeat: if counted { n } else { 1 },
                open_line: matches!(cmd.act, Act::Insert(InsertAt::Below | InsertAt::Above)),
                replaced: Vec::new(),
                resumed: false,
                block: None,
                start: ctx.orig.clone(),
                squash: ctx.dirty.is_some(),
            });
        } else {
            self.last_change = Some(Change {
                cmd,
                keys: Vec::new(),
            });
        }
    }

    pub(crate) fn run_visual(&mut self, cmd: Cmd, ctx: &mut Ctx) {
        let n = cmd.count.unwrap_or(1);
        match cmd.act {
            Act::Move(m) => match self.motion(ctx, m, cmd.count, false) {
                Some((p, _)) => ctx.cursor = p,
                None => ctx.bell(),
            },
            Act::SelectObject { .. } if self.mode == Mode::VisualBlock => ctx.bell(),
            Act::SelectObject { obj, around } => {
                match Vim::text_object(&ctx.text, ctx.cursor, obj, around, n) {
                    Some(Span::Chars(r)) if !r.is_empty() => {
                        self.anchor = r.start;
                        ctx.cursor = ctx.text.prev(r.end);
                    }
                    Some(Span::Lines(a, b)) => {
                        self.mode = Mode::VisualLine;
                        self.anchor = ctx.text.line_start(a);
                        ctx.cursor = ctx.text.line_start(b);
                    }
                    _ => ctx.bell(),
                }
            }
            Act::VisualOp { op, lines }
                if self.mode == Mode::VisualBlock
                    && !(lines && matches!(op, Op::Yank | Op::ShiftLeft | Op::ShiftRight)) =>
            {
                let mut b = self.block_at(ctx);
                b.to_eol |= lines;
                self.leave_visual();
                self.block_op(ctx, cmd.reg, op, b);
            }
            Act::VisualOp { op, lines } => {
                let span = self.visual_span(&ctx.text, lines);
                self.leave_visual();
                let times = if matches!(op, Op::ShiftLeft | Op::ShiftRight) {
                    n
                } else {
                    1
                };
                let again = repeat_cmd(&ctx.text, cmd.reg, op, &span);
                self.apply(ctx, op, cmd.reg, span, times);
                if op != Op::Yank {
                    self.record(ctx, again, 1);
                }
            }
            Act::VisualPut if self.mode == Mode::VisualBlock => {
                let b = self.block_at(ctx);
                self.leave_visual();
                let Some(r) = self.register(cmd.reg) else {
                    ctx.bell();
                    return;
                };
                let old = b.text(&ctx.text);
                for range in b.ranges(&ctx.text).into_iter().rev() {
                    ctx.edit(range, "");
                }
                self.store(ctx, None, old, RegKind::Block, false);
                ctx.cursor = col_offset(&ctx.text, b.top, b.left);
                self.put_text(ctx, &r, true, false, 1);
            }
            Act::VisualPut => {
                let span = self.visual_span(&ctx.text, false);
                self.leave_visual();
                self.put_over(ctx, cmd.reg, span);
            }
            Act::VisualJoin { spaces } => {
                let Span::Lines(a, b) = self.visual_span(&ctx.text, true) else {
                    return;
                };
                self.leave_visual();
                if a == ctx.text.last_line() {
                    ctx.bell();
                    return;
                }
                join(ctx, a, (b - a).max(1), spaces);
            }
            Act::SwapEnds { horizontal } if horizontal && self.mode == Mode::VisualBlock => {
                let t = &ctx.text;
                let (a, h) = (self.anchor, ctx.cursor);
                self.anchor = col_offset(t, t.line_of(a), t.col(h));
                ctx.cursor = col_offset(t, t.line_of(h), t.col(a));
            }
            Act::SwapEnds { .. } => std::mem::swap(&mut self.anchor, &mut ctx.cursor),
            Act::VisualInsert { append } => {
                let b = self.block_at(ctx);
                let mode = self.mode;
                self.leave_visual();
                if mode != Mode::VisualBlock {
                    let (lo, hi) = (self.anchor.min(self.head), self.anchor.max(self.head));
                    ctx.cursor = if append { ctx.text.next(hi) } else { lo };
                    ctx.cursor = ctx.cursor.min(ctx.text.len());
                    self.mode = Mode::Insert;
                    self.record(ctx, cmd, 1);
                    return;
                }
                self.block_insert(ctx, cmd, b, append);
            }
            Act::VisualReplace(c) if self.mode == Mode::VisualBlock => {
                let b = self.block_at(ctx);
                self.leave_visual();
                for range in b.ranges(&ctx.text).into_iter().rev() {
                    let new: String = ctx.text.string(range.clone()).chars().map(|_| c).collect();
                    ctx.edit(range, &new);
                }
                ctx.cursor = col_offset(&ctx.text, b.top, b.left);
            }
            Act::VisualReplace(c) => {
                let span = self.visual_span(&ctx.text, false);
                self.leave_visual();
                let t = &ctx.text;
                let r = match span {
                    Span::Chars(r) => r,
                    Span::Lines(a, b) => t.line_start(a)..t.line_end(b),
                };
                let new: String = t
                    .string(r.clone())
                    .chars()
                    .map(|x| if x == '\n' { x } else { c })
                    .collect();
                ctx.edit(r.clone(), &new);
                ctx.cursor = r.start;
            }
            Act::ScrollLines { down } => scroll_lines(ctx, down, n, self.options.scroll_off),
            Act::Visual(mode) => {
                if self.mode == mode {
                    self.leave_visual();
                } else {
                    self.mode = mode;
                }
            }
            Act::Cancel => self.leave_visual(),
            Act::CommandLine(prompt) => {
                let mut text = String::new();
                if prompt == ':' {
                    self.leave_visual();
                    text.push_str("'<,'>");
                }
                self.command_line = Some(CommandLine { prompt, text });
            }
            Act::Scroll(at) => {
                let row = ctx.text.line_of(ctx.cursor);
                ctx.effects.push(Effect::Reveal { row, at });
            }
            _ => ctx.bell(),
        }
    }

    fn visual_span(&self, t: &Rope, lines: bool) -> Span {
        let (lo, hi) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if lines || self.mode == Mode::VisualLine {
            Span::Lines(t.line_of(lo), t.line_of(hi))
        } else {
            Span::Chars(lo..t.next(hi))
        }
    }

    fn op_span(
        &mut self,
        ctx: &mut Ctx,
        op: Op,
        target: Target,
        count: Option<usize>,
    ) -> Option<Span> {
        let t = &ctx.text;
        let cur = ctx.cursor;
        let n = count.unwrap_or(1);
        match target {
            Target::Lines => {
                let l = t.line_of(cur);
                Some(Span::Lines(l, (l + n - 1).min(t.last_line())))
            }
            Target::Block { .. } => None,
            Target::Chars(k) => {
                let mut e = cur;
                for _ in 0..k {
                    e = t.next(e);
                }
                Some(Span::Chars(cur..e))
            }
            Target::Object { obj, around } => Vim::text_object(t, cur, obj, around, n),
            Target::Motion(Motion::WordFwd(big))
                if op == Op::Change
                    && class(t.at(cur), big) != Class::Blank
                    && class(t.at(cur), big) != Class::Newline =>
            {
                let e = change_word_end(t, cur, big, n);
                Some(Span::Chars(cur..t.next(e)))
            }
            Target::Motion(m) => {
                let (pos, kind) = self.motion(ctx, m, count, true)?;
                let t = &ctx.text;
                let (s, mut e) = (cur.min(pos), cur.max(pos));
                let (ls, le) = (t.line_of(s), t.line_of(e));
                Some(match kind {
                    Kind::Linewise => Span::Lines(ls, le),
                    Kind::Inclusive => {
                        Span::Chars(s..if e < t.line_end(le) { t.next(e) } else { e })
                    }
                    Kind::Exclusive if le > ls && matches!(m, Motion::WordFwd(_)) => {
                        Span::Chars(s..t.line_end(le - 1).max(s))
                    }
                    Kind::Exclusive if le > ls && e == t.line_start(le) => {
                        if s <= t.indent_end(ls) {
                            Span::Lines(ls, le - 1)
                        } else {
                            e = t.line_end(le - 1);
                            Span::Chars(s..e)
                        }
                    }
                    Kind::Exclusive => Span::Chars(s..e),
                })
            }
        }
    }

    pub(crate) fn apply(
        &mut self,
        ctx: &mut Ctx,
        op: Op,
        reg: Option<char>,
        span: Span,
        times: usize,
    ) {
        let cur = ctx.cursor;
        match span {
            Span::Chars(r) => {
                let t = &ctx.text;
                match op {
                    Op::Delete | Op::Change | Op::Yank => {
                        if !r.is_empty() {
                            let s = t.string(r.clone());
                            self.store(ctx, reg, s, RegKind::Chars, op == Op::Yank);
                        }
                        if op != Op::Yank {
                            ctx.edit(r.clone(), "");
                        }
                        if op == Op::Change {
                            self.mode = Mode::Insert;
                        }
                        ctx.cursor = r.start;
                    }
                    Op::ShiftRight | Op::ShiftLeft => {
                        let last = t.line_of(t.prev(r.end).max(r.start));
                        let first = t.line_of(r.start);
                        shift(ctx, first, last, op == Op::ShiftRight, self.options, times);
                    }
                    Op::Lower | Op::Upper | Op::Toggle => {
                        let s = case(&t.string(r.clone()), op);
                        ctx.edit(r.clone(), &s);
                        ctx.cursor = r.start;
                    }
                }
            }
            Span::Lines(a, b) => {
                let t = &ctx.text;
                let b = b.min(t.last_line());
                let stay = if t.line_of(cur) > a {
                    t.at_col(a, t.col(cur))
                } else {
                    cur
                };
                match op {
                    Op::Delete | Op::Change | Op::Yank => {
                        let mut s = t.string(t.line_start(a)..t.line_next(b));
                        if !s.ends_with('\n') {
                            s.push('\n');
                        }
                        self.store(ctx, reg, s, RegKind::Lines, op == Op::Yank);
                        let t = &ctx.text;
                        match op {
                            Op::Delete => {
                                let r = if b == t.last_line() && a > 0 && !t.ends_with_newline() {
                                    t.line_end(a - 1)..t.len()
                                } else {
                                    t.line_start(a)..t.line_next(b)
                                };
                                ctx.edit(r, "");
                                let l = a.min(ctx.text.last_line());
                                ctx.cursor = ctx.text.first_nonblank(l);
                            }
                            Op::Change => {
                                let r = t.indent_end(a)..t.line_end(b);
                                ctx.edit(r.clone(), "");
                                ctx.cursor = r.start;
                                self.mode = Mode::Insert;
                            }
                            _ => ctx.cursor = stay,
                        }
                    }
                    Op::ShiftRight | Op::ShiftLeft => {
                        shift(ctx, a, b, op == Op::ShiftRight, self.options, times)
                    }
                    Op::Lower | Op::Upper | Op::Toggle => {
                        let r = t.line_start(a)..t.line_end(b);
                        let s = case(&t.string(r.clone()), op);
                        ctx.edit(r, &s);
                        ctx.cursor = stay;
                    }
                }
            }
        }
    }

    /// Writes a yank or delete to its register. `"_` drops it; any other write also sets the
    /// unnamed register, and a yank with no register named also sets `"0`.
    fn store(&mut self, ctx: &mut Ctx, reg: Option<char>, text: String, kind: RegKind, yank: bool) {
        let name = reg.unwrap_or('"');
        if name == '_' {
            return;
        }
        let key = match name {
            '*' => '+',
            c => c.to_ascii_lowercase(),
        };
        let value = match self.registers.get(&key) {
            Some(old) if name.is_ascii_uppercase() => Register {
                text: old.text.clone() + &text,
                kind: if old.kind == RegKind::Lines {
                    RegKind::Lines
                } else {
                    kind
                },
            },
            _ => Register { text, kind },
        };
        let system = key == '+' || (key == '"' && self.options.system_clipboard);
        ctx.effects.push(Effect::Yank {
            text: value.text.clone(),
            linewise: value.kind == RegKind::Lines,
            system,
        });
        if yank && reg.is_none() {
            self.registers.insert('0', value.clone());
        }
        self.registers.insert('"', value.clone());
        self.registers.insert(key, value);
    }

    /// The register a put reads. The system clipboard wins over our own copy when it holds
    /// something else, so text copied in another app pastes.
    fn register(&self, reg: Option<char>) -> Option<Register> {
        let key = match reg.unwrap_or('"') {
            '*' => '+',
            c => c.to_ascii_lowercase(),
        };
        let own = self.registers.get(&key);
        let system = key == '+' || (key == '"' && self.options.system_clipboard);
        if let Some(clip) = self.clipboard.as_ref().filter(|_| system)
            && own.is_none_or(|o| &o.text != clip)
        {
            return Some(Register {
                text: clip.clone(),
                kind: if clip.ends_with('\n') {
                    RegKind::Lines
                } else {
                    RegKind::Chars
                },
            });
        }
        own.cloned()
    }

    fn put(&mut self, ctx: &mut Ctx, reg: Option<char>, before: bool, after: bool, n: usize) {
        let Some(r) = self.register(reg).filter(|r| !r.text.is_empty()) else {
            ctx.bell();
            return;
        };
        self.put_text(ctx, &r, before, after, n);
    }

    fn put_text(&mut self, ctx: &mut Ctx, r: &Register, before: bool, after: bool, n: usize) {
        let t = &ctx.text;
        let cur = ctx.cursor;
        let l = t.line_of(cur);
        if r.kind == RegKind::Block {
            let col = if before || cur >= t.line_end(l) {
                t.col(cur)
            } else {
                t.col(cur) + 1
            };
            put_block(ctx, &r.text, l, col, n);
            ctx.cursor = col_offset(&ctx.text, l, col);
            return;
        }
        let text = r.text.repeat(n);
        if r.kind == RegKind::Lines {
            let lines = text.matches('\n').count();
            if before {
                let at = t.line_start(l);
                ctx.edit(at..at, &text);
                ctx.cursor = ctx.text.first_nonblank(l);
                if after {
                    ctx.cursor = ctx.text.line_start((l + lines).min(ctx.text.last_line()));
                }
            } else if l == t.last_line() && !t.ends_with_newline() {
                let at = t.len();
                ctx.edit(
                    at..at,
                    &format!("\n{}", text.strip_suffix('\n').unwrap_or(&text)),
                );
                ctx.cursor = ctx.text.first_nonblank(l + 1);
            } else {
                let at = t.line_next(l);
                ctx.edit(at..at, &text);
                ctx.cursor = ctx.text.first_nonblank(l + 1);
                if after {
                    ctx.cursor = ctx
                        .text
                        .line_start((l + 1 + lines).min(ctx.text.last_line()));
                }
            }
        } else {
            let at = if before || cur >= t.line_end(l) {
                cur
            } else {
                t.next(cur)
            };
            ctx.edit(at..at, &text);
            ctx.cursor = if after {
                at + text.len()
            } else if text.contains('\n') {
                at
            } else {
                ctx.text.prev(at + text.len())
            };
        }
    }

    /// Visual `p`: the selection is replaced by the register and goes to the unnamed register.
    fn put_over(&mut self, ctx: &mut Ctx, reg: Option<char>, span: Span) {
        let Some(r) = self.register(reg) else {
            ctx.bell();
            return;
        };
        let t = &ctx.text;
        let (range, old, linewise) = match span {
            Span::Chars(r) => (r.clone(), t.string(r), false),
            Span::Lines(a, b) => {
                let mut old = t.string(t.line_start(a)..t.line_next(b));
                if !old.ends_with('\n') {
                    old.push('\n');
                }
                (t.line_start(a)..t.line_end(b), old, true)
            }
        };
        let reg_lines = r.kind == RegKind::Lines;
        let new = match (linewise, reg_lines) {
            (false, true) => format!("\n{}", r.text),
            (true, true) => r.text.strip_suffix('\n').unwrap_or(&r.text).to_string(),
            _ => r.text.clone(),
        };
        let kind = if linewise {
            RegKind::Lines
        } else {
            RegKind::Chars
        };
        self.store(ctx, None, old, kind, false);
        ctx.edit(range.clone(), &new);
        ctx.cursor = if reg_lines {
            let l = ctx.text.line_of(range.start) + usize::from(!linewise);
            ctx.text.first_nonblank(l.min(ctx.text.last_line()))
        } else {
            ctx.text.prev(range.start + new.len())
        };
    }

    fn start_insert(&mut self, ctx: &mut Ctx, at: InsertAt) {
        let t = &ctx.text;
        let l = t.line_of(ctx.cursor);
        match at {
            InsertAt::Before => {}
            InsertAt::After => ctx.cursor = t.next(ctx.cursor).min(t.line_end(l)),
            InsertAt::LineStart => ctx.cursor = t.indent_end(l),
            InsertAt::LineEnd => ctx.cursor = t.line_end(l),
            InsertAt::Below => open_line(ctx, true),
            InsertAt::Above => open_line(ctx, false),
            InsertAt::LastInsert => {
                if let Some(p) = self.get_mark('^') {
                    ctx.cursor = self.resolve(t, p);
                }
            }
        }
        self.mode = Mode::Insert;
    }

    /// Esc in Insert or Replace mode: repeat what was typed for a count, step back onto the
    /// last char typed, and remember the change for `.`.
    pub(crate) fn end_session(&mut self, ctx: &mut Ctx) {
        let replacing = self.mode == Mode::Replace;
        self.mode = Mode::Normal;
        let Some(s) = self.session.take() else { return };
        for _ in 1..s.repeat {
            if replacing {
                let mut replaced = Vec::new();
                for &k in &s.keys {
                    overtype(ctx, &mut replaced, k);
                }
            } else {
                if s.open_line {
                    open_line(ctx, true);
                }
                for &k in &s.keys {
                    type_key(ctx, k, self.options);
                }
            }
        }
        if let Some(b) = &s.block {
            if !s.keys.contains(&Key::Enter) {
                for &l in &b.lines {
                    let w = line_width(&ctx.text, l);
                    ctx.cursor = if b.eol {
                        ctx.text.line_end(l)
                    } else {
                        let end = ctx.text.line_end(l);
                        ctx.edit(end..end, &" ".repeat(b.col.saturating_sub(w)));
                        col_offset(&ctx.text, l, b.col)
                    };
                    for &k in &s.keys {
                        type_key(ctx, k, self.options);
                    }
                }
            }
            // Past the block's first char, so the step back below lands on it.
            ctx.cursor = ctx.text.next(b.start);
        }
        if s.squash || s.block.is_some() || s.repeat > 1 {
            if let Some(e) = squash(&s.start, &ctx.text) {
                ctx.effects.push(e);
            }
            ctx.dirty = None;
        }
        let here = self.pos(&ctx.text, ctx.cursor);
        self.set_mark('^', here);
        if !s.keys.is_empty() {
            self.set_mark('.', here);
        }
        if ctx.cursor > ctx.text.line_start(ctx.text.line_of(ctx.cursor)) {
            ctx.cursor = ctx.text.prev(ctx.cursor);
        }
        if !(s.resumed && s.keys.is_empty()) {
            self.last_change = Some(Change {
                cmd: s.cmd,
                keys: s.keys,
            });
        }
    }

    /// An arrow key in Insert mode: what was typed so far becomes the change for `.`, and
    /// typing after the arrow starts a fresh one.
    pub(crate) fn break_session(&mut self, text: &Rope) {
        if self.session.is_some() {
            self.suspend_session();
            self.resume_session(text);
        }
    }

    /// Vim is about to edit in the middle of an insert itself.
    pub(crate) fn squash_session(&mut self) {
        if let Some(s) = &mut self.session {
            s.squash = true;
        }
    }

    /// Ends the typing so far as a change for `.`, without leaving Insert mode.
    pub(crate) fn suspend_session(&mut self) {
        let Some(s) = self.session.take() else { return };
        let mut cmd = s.cmd;
        if matches!(cmd.act, Act::Insert(_) | Act::ReplaceMode) {
            cmd.count = None;
        }
        if !(s.resumed && s.keys.is_empty()) {
            self.last_change = Some(Change { cmd, keys: s.keys });
        }
    }

    /// Typing after an arrow key or Insert-mode Ctrl-o is a change of its own.
    pub(crate) fn resume_session(&mut self, text: &Rope) {
        let act = if self.mode == Mode::Replace {
            Act::ReplaceMode
        } else {
            Act::Insert(InsertAt::Before)
        };
        self.session = Some(Session {
            cmd: Cmd {
                reg: None,
                count: None,
                act,
            },
            keys: Vec::new(),
            repeat: 1,
            open_line: false,
            replaced: Vec::new(),
            resumed: true,
            block: None,
            start: text.clone(),
            squash: false,
        });
    }

    fn repeat(&mut self, ctx: &mut Ctx, count: Option<usize>) {
        let Some(change) = self.last_change.clone() else {
            ctx.bell();
            return;
        };
        let mut cmd = change.cmd;
        if count.is_some() {
            cmd.count = count;
        }
        self.run_normal(cmd, ctx);
        if let Some(s) = &mut self.session {
            s.keys = change.keys.clone();
            for &k in &change.keys {
                if self.mode == Mode::Replace {
                    overtype(ctx, &mut s.replaced, k);
                } else {
                    type_key(ctx, k, self.options);
                }
            }
            self.end_session(ctx);
        }
    }

    pub(crate) fn run_command_line(&mut self, line: CommandLine, ctx: &mut Ctx) {
        if line.prompt == ':' {
            return self.ex(line.text.trim(), ctx);
        }
        let forward = line.prompt == '/';
        let search = if line.text.is_empty() {
            match &self.search {
                Some(s) => Search {
                    forward,
                    ..s.clone()
                },
                None => return ctx.bell(),
            }
        } else {
            Search::typed(line.text, forward)
        };
        self.highlight = true;
        match search::find(&ctx.text, &search, ctx.cursor, forward, 1) {
            Some(p) => {
                if self.mode == Mode::Normal {
                    self.push_jump(&ctx.text, ctx.cursor);
                }
                ctx.cursor = p;
            }
            None => ctx.bell(),
        }
        self.search = Some(search);
    }

    fn ex(&mut self, cmd: &str, ctx: &mut Ctx) {
        if cmd.is_empty() {
            return;
        }
        self.last_ex = Some(cmd.to_string());
        let ex = match cmd {
            "w" | "w!" | "write" => Ex::Write,
            "q" | "quit" => Ex::Quit,
            "q!" | "quit!" => Ex::ForceQuit,
            "wq" | "wq!" | "x" | "x!" | "xit" => Ex::WriteQuit,
            "noh" | "nohl" | "nohlsearch" => {
                self.highlight = false;
                Ex::NoHighlight
            }
            _ => match self.ex_range(cmd, ctx) {
                Some(done) => {
                    if !done {
                        ctx.bell();
                    }
                    return;
                }
                None => Ex::Unknown(cmd.to_string()),
            },
        };
        ctx.effects.push(Effect::Ex(ex));
    }

    /// `[range]` followed by nothing (go to the line), `s`, `&`, `d`, or `y`. `None` when
    /// `cmd` is none of these; otherwise whether it worked.
    fn ex_range(&mut self, cmd: &str, ctx: &mut Ctx) -> Option<bool> {
        let cur = ctx.text.line_of(ctx.cursor);
        let (range, rest) = self.parse_range(cmd, ctx)?;
        let rest = rest.trim_start();
        let (a, b) = range.unwrap_or((cur, cur));
        let last = ctx.text.last_line();
        let (a, b) = (a.min(last), b.min(last));
        match rest {
            "" => {
                let r = range?;
                self.push_jump(&ctx.text, ctx.cursor);
                ctx.cursor = ctx.text.first_nonblank(r.1.min(last));
                Some(true)
            }
            "d" | "de" | "del" | "delete" => {
                self.apply(ctx, Op::Delete, None, Span::Lines(a, b), 1);
                Some(true)
            }
            "y" | "ya" | "yank" => {
                self.apply(ctx, Op::Yank, None, Span::Lines(a, b), 1);
                Some(true)
            }
            "&" | "&&" | "s" => {
                let mut sub = self.last_subst.clone()?;
                if rest != "&&" {
                    sub.global = false;
                }
                Some(substitute(ctx, a, b, &sub))
            }
            _ => {
                let body = rest
                    .strip_prefix("substitute")
                    .or_else(|| rest.strip_prefix('s'))?;
                let delim = body.chars().next()?;
                if delim.is_alphanumeric() || delim == ' ' || delim == '\\' {
                    return None;
                }
                let sub = self.parse_subst(&body[delim.len_utf8()..], delim)?;
                self.search = Some(sub.search.clone());
                self.highlight = true;
                self.last_subst = Some(sub.clone());
                Some(substitute(ctx, a, b, &sub))
            }
        }
    }

    /// `%`, or one or two addresses joined by `,` or `;`.
    fn parse_range<'a>(
        &self,
        cmd: &'a str,
        ctx: &Ctx,
    ) -> Option<(Option<(usize, usize)>, &'a str)> {
        if let Some(rest) = cmd.strip_prefix('%') {
            return Some((Some((0, ctx.text.last_line())), rest));
        }
        let (a, rest) = self.address(cmd, ctx)?;
        let Some(a) = a else {
            return Some((None, rest));
        };
        let Some(after) = rest.strip_prefix([',', ';']) else {
            return Some((Some((a, a)), rest));
        };
        let (b, rest) = self.address(after, ctx)?;
        let b = b?;
        Some((Some((a.min(b), a.max(b))), rest))
    }

    /// One line address: `.`, `$`, a number, or `'x`, then any `+n`/`-n`.
    fn address<'a>(&self, s: &'a str, ctx: &Ctx) -> Option<(Option<usize>, &'a str)> {
        let t = &ctx.text;
        let cur = t.line_of(ctx.cursor);
        let mut rest = s;
        let mut line = if let Some(r) = rest.strip_prefix('.') {
            rest = r;
            Some(cur as i64)
        } else if let Some(r) = rest.strip_prefix('$') {
            rest = r;
            Some(t.last_line() as i64)
        } else if let Some(r) = rest.strip_prefix('\'') {
            let name = r.chars().next()?;
            rest = &r[name.len_utf8()..];
            let p = self.mark(t, name)?;
            Some(t.line_of(p) as i64)
        } else {
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits > 0 {
                let n: i64 = rest[..digits].parse().ok()?;
                rest = &rest[digits..];
                Some((n - 1).max(0))
            } else {
                None
            }
        };
        while let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
            rest = &rest[1..];
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let n: i64 = if digits == 0 {
                1
            } else {
                rest[..digits].parse().ok()?
            };
            rest = &rest[digits..];
            let base = line.unwrap_or(cur as i64);
            line = Some(if sign == '+' { base + n } else { base - n });
        }
        Some((line.map(|l| l.max(0) as usize), rest))
    }

    /// `pat/rep/flags` after `s/`. An empty pattern reuses the last search.
    fn parse_subst(&self, body: &str, delim: char) -> Option<Subst> {
        let mut parts = vec![String::new()];
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some(d) if d == delim => parts.last_mut()?.push(d),
                    Some(d) => {
                        let part = parts.last_mut()?;
                        part.push('\\');
                        part.push(d);
                    }
                    None => parts.last_mut()?.push('\\'),
                }
            } else if c == delim && parts.len() < 3 {
                parts.push(String::new());
            } else {
                parts.last_mut()?.push(c);
            }
        }
        let pattern = parts.first().cloned().unwrap_or_default();
        let replace = parts.get(1).cloned().unwrap_or_default();
        let flags = parts.get(2).cloned().unwrap_or_default();
        let mut search = if pattern.is_empty() {
            self.search.clone()?
        } else {
            let (word, pat) = match pattern
                .strip_prefix("\\<")
                .and_then(|p| p.strip_suffix("\\>"))
            {
                Some(p) => (true, p.to_string()),
                None => (false, pattern),
            };
            Search {
                pattern: pat,
                forward: true,
                whole_word: word,
                case_sensitive: true,
            }
        };
        if flags.contains('i') {
            search.case_sensitive = false;
        }
        if flags.contains('I') {
            search.case_sensitive = true;
        }
        Some(Subst {
            search,
            replace,
            global: flags.contains('g'),
        })
    }

    /// Replays a macro `n` times against the scratch text, as the keys would have run one
    /// by one, so the whole replay is one edit and one undo step.
    fn play(&mut self, ctx: &mut Ctx, reg: char, n: usize) {
        if reg == ':' {
            let Some(cmd) = self.last_ex.clone() else {
                return ctx.bell();
            };
            for _ in 0..n {
                self.ex(&cmd, ctx);
            }
            return;
        }
        let reg = match reg {
            '@' => match self.last_macro {
                Some(r) => r,
                None => return ctx.bell(),
            },
            r => r.to_ascii_lowercase(),
        };
        let Some(keys) = self.macros.get(&reg).cloned() else {
            return ctx.bell();
        };
        self.last_macro = Some(reg);
        if self.playing > 20 {
            return ctx.bell();
        }
        self.playing += 1;
        'times: for _ in 0..n {
            for &k in &keys {
                if !self.play_key(ctx, k) {
                    ctx.bell();
                    break 'times;
                }
            }
        }
        self.playing -= 1;
    }

    /// One key of a macro. false stops the replay, as an error stops one in vim.
    fn play_key(&mut self, ctx: &mut Ctx, k: Key) -> bool {
        let text = ctx.text.clone();
        let view = View {
            buffer: self.buf,
            text: &text,
            cursor: ctx.cursor,
            selection: self.shown.clone().unwrap_or(ctx.cursor..ctx.cursor),
            visible_rows: ctx.rows.clone(),
        };
        let out = self.handle(k, &view);
        if !out.consumed {
            if matches!(self.mode, Mode::Insert | Mode::Replace) {
                match k {
                    Key::Left => {
                        let s = ctx.text.line_start(ctx.text.line_of(ctx.cursor));
                        if ctx.cursor > s {
                            ctx.cursor = ctx.text.prev(ctx.cursor);
                        }
                    }
                    Key::Right => {
                        let e = ctx.text.line_end(ctx.text.line_of(ctx.cursor));
                        if ctx.cursor < e {
                            ctx.cursor = ctx.text.next(ctx.cursor);
                        }
                    }
                    k => type_key(ctx, k, self.options),
                }
            }
            return true;
        }
        for e in out.effects {
            match e {
                Effect::Edit { range, text } => {
                    ctx.cursor = range.start + text.len();
                    ctx.edit(range, &text);
                }
                Effect::Cursor(c) => ctx.cursor = c,
                Effect::Select { .. } => ctx.cursor = self.head,
                Effect::Undo | Effect::Redo | Effect::Bell => return false,
                other => ctx.effects.push(other),
            }
        }
        true
    }

    /// Ctrl-r in Insert mode: the register's text goes in as if typed.
    pub(crate) fn insert_register_text(&mut self, ctx: &mut Ctx, reg: char) {
        let Some(r) = self.register(Some(reg)) else {
            return ctx.bell();
        };
        let at = ctx.cursor;
        ctx.edit(at..at, &r.text);
        ctx.cursor = at + r.text.len();
        if let Some(s) = &mut self.session {
            s.keys.extend(r.text.chars().map(|c| match c {
                '\n' => Key::Enter,
                c => Key::Char(c),
            }));
        }
    }

    pub(crate) fn pos(&self, t: &Rope, at: usize) -> Pos {
        let line = t.line_of(at);
        Pos {
            buf: self.buf,
            line,
            off: at - t.line_start(line),
        }
    }

    /// Where `p` is in `t`, the text of the file it belongs to.
    pub(crate) fn resolve(&self, t: &Rope, p: Pos) -> usize {
        let l = p.line.min(t.last_line());
        let at = (t.line_start(l) + p.off).min(t.line_end(l));
        t.floor_char_boundary(at)
    }

    fn mark_key(&self, name: char) -> (Option<Buf>, char) {
        let name = if name == '`' { '\'' } else { name };
        let buf = (!name.is_ascii_uppercase()).then_some(self.buf);
        (buf, name)
    }

    pub(crate) fn set_mark(&mut self, name: char, p: Pos) {
        self.marks.insert(self.mark_key(name), p);
    }

    pub(crate) fn get_mark(&self, name: char) -> Option<Pos> {
        self.marks.get(&self.mark_key(name)).copied()
    }

    /// Where mark `name` is now in this file, if it is set here.
    pub(crate) fn mark(&self, t: &Rope, name: char) -> Option<usize> {
        match name {
            '<' | '>' => {
                let (buf, _, a, h) = self.last_visual?;
                if buf != self.buf {
                    return None;
                }
                let p = if name == '<' { a.min(h) } else { a.max(h) };
                Some(p.min(t.len()))
            }
            _ => {
                let p = self.get_mark(name).filter(|p| p.buf == self.buf)?;
                Some(self.resolve(t, p))
            }
        }
    }

    /// Before a jump: remember where it started, for `''` and Ctrl-o.
    pub(crate) fn push_jump(&mut self, t: &Rope, from: usize) {
        let p = self.pos(t, from);
        self.set_mark('\'', p);
        self.jumps.retain(|j| (j.buf, j.line) != (p.buf, p.line));
        self.jumps.push(p);
        if self.jumps.len() > 100 {
            self.jumps.remove(0);
        }
        self.jump_at = self.jumps.len();
    }

    /// Moves to `p`, asking the app to show its file when it is another one.
    fn goto(&mut self, ctx: &mut Ctx, p: Pos, exact: bool) {
        if p.buf == self.buf {
            let at = self.resolve(&ctx.text, p);
            ctx.cursor = if exact {
                at
            } else {
                ctx.text.first_nonblank(ctx.text.line_of(at))
            };
        } else {
            self.going_to = Some(p.buf);
            ctx.effects.push(Effect::Goto {
                buf: p.buf,
                line: p.line,
                off: exact.then_some(p.off),
            });
        }
    }

    /// The visual block, with the cursor as its moving corner.
    fn block_at(&mut self, ctx: &Ctx) -> Block {
        self.head = ctx.cursor;
        self.block(&ctx.text)
    }

    /// An operator on a visual block, or `.` repeating one.
    fn block_op(&mut self, ctx: &mut Ctx, reg: Option<char>, op: Op, b: Block) {
        let again = Cmd {
            reg,
            count: None,
            act: Act::Op(
                op,
                Target::Block {
                    height: b.height(),
                    width: b.width(),
                    to_eol: b.to_eol,
                },
            ),
        };
        let top_left = |ctx: &Ctx| col_offset(&ctx.text, b.top, b.left);
        match op {
            Op::Delete | Op::Change | Op::Yank => {
                let text = b.text(&ctx.text);
                self.store(ctx, reg, text, RegKind::Block, op == Op::Yank);
                let reached: Vec<usize> = (b.top + 1..)
                    .zip(b.ranges(&ctx.text).into_iter().skip(1))
                    .filter(|(_, r)| !r.is_empty())
                    .map(|(l, _)| l)
                    .collect();
                if op != Op::Yank {
                    for r in b.ranges(&ctx.text).into_iter().rev() {
                        ctx.edit(r, "");
                    }
                }
                ctx.cursor = top_left(ctx);
                if op == Op::Change {
                    self.mode = Mode::Insert;
                    self.record(ctx, again, 1);
                    if let Some(s) = self.session.as_mut() {
                        s.block = Some(BlockInsert {
                            start: ctx.cursor,
                            lines: reached,
                            col: b.left,
                            eol: false,
                        });
                    }
                    return;
                }
            }
            Op::ShiftLeft | Op::ShiftRight => {
                let right = op == Op::ShiftRight;
                shift(ctx, b.top, b.bottom, right, self.options, 1);
                ctx.cursor = ctx.text.first_nonblank(b.top);
            }
            Op::Lower | Op::Upper | Op::Toggle => {
                for r in b.ranges(&ctx.text).into_iter().rev() {
                    let s = case(&ctx.text.string(r.clone()), op);
                    ctx.edit(r, &s);
                }
                ctx.cursor = top_left(ctx);
            }
        }
        if op != Op::Yank {
            self.record(ctx, again, 1);
        }
    }

    /// Block `I` and `A`: type on the first line, and Esc types the same on the others.
    fn block_insert(&mut self, ctx: &mut Ctx, cmd: Cmd, b: Block, append: bool) {
        let eol = append && b.to_eol;
        let col = if append { b.right + 1 } else { b.left };
        let l = b.top;
        ctx.cursor = if eol {
            ctx.text.line_end(l)
        } else {
            let w = line_width(&ctx.text, l);
            if append && w < col {
                let end = ctx.text.line_end(l);
                ctx.edit(end..end, &" ".repeat(col - w));
            }
            col_offset(&ctx.text, l, col)
        };
        self.mode = Mode::Insert;
        let cmd = Cmd {
            act: Act::Insert(InsertAt::Before),
            ..cmd
        };
        let last = ctx.text.last_line();
        let lines = (b.top + 1..=b.bottom.min(last))
            .filter(|&l| append || line_width(&ctx.text, l) > col)
            .collect();
        self.record(ctx, cmd, 1);
        if let Some(s) = self.session.as_mut() {
            s.block = Some(BlockInsert {
                start: ctx.cursor,
                lines,
                col,
                eol,
            });
        }
    }

    fn walk_jumps(&mut self, ctx: &mut Ctx, back: bool, n: usize) {
        if back && self.jump_at >= self.jumps.len() {
            let here = self.pos(&ctx.text, ctx.cursor);
            self.jumps
                .retain(|j| (j.buf, j.line) != (here.buf, here.line));
            self.jumps.push(here);
            self.jump_at = self.jumps.len() - 1;
        }
        let to = if back {
            self.jump_at.checked_sub(n)
        } else {
            Some(self.jump_at + n).filter(|&i| i < self.jumps.len())
        };
        match to {
            Some(i) => {
                self.jump_at = i;
                self.goto(ctx, self.jumps[i], true);
            }
            None => ctx.bell(),
        }
    }
}

/// Replaces matches line by line from `a` to `b`. false when nothing matched.
fn substitute(ctx: &mut Ctx, a: usize, b: usize, sub: &Subst) -> bool {
    let t = &ctx.text;
    let region = t.line_start(a)..t.line_end(b);
    let old = t.string(region.clone());
    let mut new = String::with_capacity(old.len());
    let mut last_changed = None;
    for (i, line) in old.split('\n').enumerate() {
        if i > 0 {
            new.push('\n');
        }
        let mut found = search::matches(line, &sub.search);
        if !sub.global {
            found.truncate(1);
        }
        if found.is_empty() {
            new.push_str(line);
            continue;
        }
        let mut at = 0;
        for m in found {
            new.push_str(&line[at..m.start]);
            new.push_str(&replacement(&sub.replace, &line[m.clone()]));
            at = m.end;
        }
        new.push_str(&line[at..]);
        last_changed = Some(a + new.matches('\n').count());
    }
    let Some(l) = last_changed else {
        return false;
    };
    ctx.edit(region, &new);
    ctx.cursor = ctx.text.first_nonblank(l.min(ctx.text.last_line()));
    true
}

/// The replacement text of `:s` for one match: `&` is the match, `\&` a literal `&`,
/// `\n` and `\r` a line break.
fn replacement(rep: &str, matched: &str) -> String {
    let mut out = String::new();
    let mut chars = rep.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => out.push_str(matched),
            '\\' => match chars.next() {
                Some('n' | 'r') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(d) => out.push(d),
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// Ctrl-a / Ctrl-x: the number under or after the cursor on this line, plus `delta`.
fn increment(ctx: &mut Ctx, delta: i64) {
    let t = &ctx.text;
    let l = t.line_of(ctx.cursor);
    let (ls, le) = (t.line_start(l), t.line_end(l));
    let line = t.string(ls..le);
    let off = ctx.cursor - ls;
    let bytes = line.as_bytes();
    let mut s = off;
    while s > 0 && bytes[s - 1].is_ascii_digit() && bytes.get(s).is_some_and(u8::is_ascii_digit) {
        s -= 1;
    }
    while s < bytes.len() && !bytes[s].is_ascii_digit() {
        s += 1;
    }
    if s >= bytes.len() {
        return ctx.bell();
    }
    while s > 0 && bytes[s - 1].is_ascii_digit() {
        s -= 1;
    }
    let mut e = s;
    while e < bytes.len() && bytes[e].is_ascii_digit() {
        e += 1;
    }
    let negative = s > 0 && bytes[s - 1] == b'-';
    let start = if negative { s - 1 } else { s };
    let Ok(value) = line[start..e].parse::<i64>() else {
        return ctx.bell();
    };
    let width = e - s;
    let next = value.saturating_add(delta);
    let mut digits = next.unsigned_abs().to_string();
    if line[s..e].starts_with('0') && width > 1 && digits.len() < width {
        digits = format!("{digits:0>width$}");
    }
    let text = if next < 0 {
        format!("-{digits}")
    } else {
        digits
    };
    ctx.edit(ls + start..ls + e, &text);
    ctx.cursor = ls + start + text.len() - 1;
}

/// Ctrl-e / Ctrl-y: the view moves by lines, and the cursor stays on screen.
fn scroll_lines(ctx: &mut Ctx, down: bool, n: usize, scroll_off: usize) {
    let t = &ctx.text;
    let height = ctx.rows.len().max(1);
    let last = t.last_line();
    let top = if down {
        (ctx.rows.start + n).min(last)
    } else {
        ctx.rows.start.saturating_sub(n)
    };
    if top == ctx.rows.start {
        return ctx.bell();
    }
    let line = t.line_of(ctx.cursor);
    let off = scroll_off.min(height.saturating_sub(1) / 2);
    let lo = if top == 0 { 0 } else { top + off };
    let bottom = top + height - 1;
    let hi = if bottom >= last { last } else { bottom - off };
    if line < lo {
        ctx.cursor = t.first_nonblank(lo.min(last));
    } else if line > hi {
        ctx.cursor = t.first_nonblank(hi);
    }
    ctx.effects.push(Effect::Reveal {
        row: top,
        at: RevealAt::Top,
    });
}

/// The normal-mode command that `.` uses to repeat a Visual change on the same amount of
/// text at the cursor.
fn repeat_cmd(t: &Rope, reg: Option<char>, op: Op, span: &Span) -> Cmd {
    let (count, target) = match span {
        Span::Lines(a, b) => (Some(b - a + 1), Target::Lines),
        Span::Chars(r) => (None, Target::Chars(t.slice(r.clone()).chars().count())),
    };
    Cmd {
        reg,
        count,
        act: Act::Op(op, target),
    }
}

fn case(s: &str, op: Op) -> String {
    match op {
        Op::Lower => s.to_lowercase(),
        Op::Upper => s.to_uppercase(),
        _ => s
            .chars()
            .map(|c| {
                if c.is_uppercase() {
                    c.to_lowercase().collect::<String>()
                } else {
                    c.to_uppercase().collect()
                }
            })
            .collect(),
    }
}

/// Shifts lines `a..=b` by `levels` indent levels.
fn shift(ctx: &mut Ctx, a: usize, b: usize, right: bool, options: Options, levels: usize) {
    let width = options.shift_width * levels;
    for l in (a..=b).rev() {
        let t = &ctx.text;
        let s = t.line_start(l);
        if right {
            if !t.is_empty_line(l) {
                ctx.edit(s..s, &indent_unit(options).repeat(levels));
            }
        } else {
            let (mut e, mut cols) = (s, 0);
            while cols < width {
                match t.at(e) {
                    ' ' => cols += 1,
                    '\t' => cols += options.shift_width,
                    _ => break,
                }
                e = t.next(e);
            }
            ctx.edit(s..e, "");
        }
    }
    ctx.cursor = ctx.text.first_nonblank(a);
}

fn join(ctx: &mut Ctx, l: usize, joins: usize, spaces: bool) {
    for _ in 0..joins {
        let t = &ctx.text;
        if l >= t.last_line() {
            break;
        }
        let e = t.line_end(l);
        let mut k = t.line_next(l);
        if spaces {
            while matches!(t.at(k), ' ' | '\t') {
                k = t.next(k);
            }
        }
        let next_empty = k == t.line_end(l + 1);
        let ends_blank = e == t.line_start(l) || t.at(t.prev(e)).is_whitespace();
        let sep = if !spaces || next_empty || ends_blank || t.at(k) == ')' {
            ""
        } else {
            " "
        };
        ctx.edit(e..k, sep);
        ctx.cursor = e;
    }
}

fn replace_chars(ctx: &mut Ctx, c: char, n: usize) {
    let t = &ctx.text;
    let end = t.line_end(t.line_of(ctx.cursor));
    let mut e = ctx.cursor;
    for _ in 0..n {
        if e >= end {
            return ctx.bell();
        }
        e = t.next(e);
    }
    let start = ctx.cursor;
    if c == '\n' {
        ctx.edit(start..e, "\n");
        ctx.cursor = start + 1;
    } else {
        ctx.edit(start..e, &c.to_string().repeat(n));
        ctx.cursor = start + (n - 1) * c.len_utf8();
    }
}

fn open_line(ctx: &mut Ctx, below: bool) {
    let t = &ctx.text;
    let l = t.line_of(ctx.cursor);
    let indent = t.string(t.line_start(l)..t.indent_end(l));
    if below {
        let at = t.line_end(l);
        ctx.edit(at..at, &format!("\n{indent}"));
        ctx.cursor = at + 1 + indent.len();
    } else {
        let at = t.line_start(l);
        ctx.edit(at..at, &format!("{indent}\n"));
        ctx.cursor = at + indent.len();
    }
}

/// Types one Insert-mode key into the scratch text, as the editor would have, for `.` and
/// counted inserts.
/// One level of indent: `shift_width` spaces, or a tab without `expand_tab`.
fn indent_unit(options: Options) -> String {
    if options.expand_tab {
        " ".repeat(options.shift_width)
    } else {
        "\t".into()
    }
}

pub(crate) fn type_key(ctx: &mut Ctx, k: Key, options: Options) {
    let cur = ctx.cursor;
    let t = &ctx.text;
    if let Key::Ctrl(c @ ('t' | 'd')) = k {
        let l = t.line_of(cur);
        let (start, old_indent) = (t.line_start(l), t.indent_end(l));
        if c == 't' && t.is_empty_line(l) {
            ctx.edit(start..start, &indent_unit(options));
        } else {
            shift(ctx, l, l, c == 't', options, 1);
        }
        let new_indent = ctx.text.indent_end(l);
        ctx.cursor = if cur >= old_indent {
            cur + new_indent - old_indent
        } else {
            start.max(new_indent.min(cur))
        };
        return;
    }
    let (range, text) = match k {
        Key::Char(c) => (cur..cur, c.to_string()),
        Key::Enter => (cur..cur, "\n".into()),
        Key::Tab => (cur..cur, indent_unit(options)),
        Key::Backspace => (t.prev(cur)..cur, String::new()),
        Key::Ctrl('u') => (t.line_start(t.line_of(cur))..cur, String::new()),
        Key::Ctrl('w') => {
            let s = t.line_start(t.line_of(cur));
            let mut i = cur;
            while i > s && matches!(t.at(t.prev(i)), ' ' | '\t') {
                i = t.prev(i);
            }
            if i > s {
                let c0 = class(t.at(t.prev(i)), false);
                while i > s && class(t.at(t.prev(i)), false) == c0 {
                    i = t.prev(i);
                }
            }
            (i..cur, String::new())
        }
        _ => return,
    };
    ctx.cursor = range.start + text.len();
    ctx.edit(range, &text);
}

/// One Replace-mode key: overwrite the char under the cursor, or restore it on Backspace.
pub(crate) fn overtype(ctx: &mut Ctx, replaced: &mut Vec<Option<char>>, k: Key) {
    let cur = ctx.cursor;
    let t = &ctx.text;
    let c = match k {
        Key::Char(c) => c,
        Key::Tab => '\t',
        Key::Enter => {
            ctx.edit(cur..cur, "\n");
            replaced.push(None);
            ctx.cursor = cur + 1;
            return;
        }
        Key::Backspace => {
            match replaced.pop() {
                Some(old) => {
                    let p = t.prev(cur);
                    ctx.edit(p..cur, &old.map(String::from).unwrap_or_default());
                    ctx.cursor = p;
                }
                None if cur > t.line_start(t.line_of(cur)) => ctx.cursor = t.prev(cur),
                None => {}
            }
            return;
        }
        _ => return,
    };
    let end = t.line_end(t.line_of(cur));
    if cur < end {
        replaced.push(Some(t.at(cur)));
        ctx.edit(cur..t.next(cur), &c.to_string());
    } else {
        replaced.push(None);
        ctx.edit(cur..cur, &c.to_string());
    }
    ctx.cursor = cur + c.len_utf8();
}

/// Puts a block register at char column `col` of line `l` and the lines below, adding
/// lines at the end of the text when it runs out.
fn put_block(ctx: &mut Ctx, text: &str, l: usize, col: usize, n: usize) {
    let pieces: Vec<&str> = text.split('\n').collect();
    let width = pieces.iter().map(|p| p.chars().count()).max().unwrap_or(0);
    for (i, piece) in pieces.iter().enumerate() {
        let line = l + i;
        let mut piece = piece.to_string();
        let pad = width - piece.chars().count();
        if line > ctx.text.last_line() {
            let end = ctx.text.len();
            let new = format!("{}{}", " ".repeat(col), piece.repeat(n));
            if ctx.text.ends_with_newline() {
                ctx.edit(end..end, &format!("{new}\n"));
            } else {
                ctx.edit(end..end, &format!("\n{new}"));
            }
            continue;
        }
        let w = line_width(&ctx.text, line);
        let end = ctx.text.line_end(line);
        if w < col {
            ctx.edit(end..end, &" ".repeat(col - w));
        } else if w > col {
            piece.push_str(&" ".repeat(pad));
        }
        let at = col_offset(&ctx.text, line, col);
        ctx.edit(at..at, &piece.repeat(n));
    }
}

/// The change from `before` to `after` as one [`Effect::Squash`] over the span between
/// their common start and common end; `None` when they are the same.
fn squash(before: &Rope, after: &Rope) -> Option<Effect> {
    let (b, a) = (before.to_string(), after.to_string());
    if a == b {
        return None;
    }
    let mut at = b.bytes().zip(a.bytes()).take_while(|(x, y)| x == y).count();
    while !b.is_char_boundary(at) || !a.is_char_boundary(at) {
        at -= 1;
    }
    let room = b.len().min(a.len()) - at;
    let mut tail = b
        .bytes()
        .rev()
        .zip(a.bytes().rev())
        .take(room)
        .take_while(|(x, y)| x == y)
        .count();
    while !b.is_char_boundary(b.len() - tail) || !a.is_char_boundary(a.len() - tail) {
        tail -= 1;
    }
    Some(Effect::Squash {
        at,
        len_before: b.len(),
        before: b[at..b.len() - tail].to_string(),
        after: a[at..a.len() - tail].to_string(),
    })
}
