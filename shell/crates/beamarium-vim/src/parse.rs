//! Turns the keys typed so far in Normal or Visual mode into a command, or says more keys
//! are needed.

use crate::{Ide, Key, Mode, RevealAt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Find {
    To,
    Back,
    Till,
    TillBack,
}

impl Find {
    pub(crate) fn reversed(self) -> Find {
        match self {
            Find::To => Find::Back,
            Find::Back => Find::To,
            Find::Till => Find::TillBack,
            Find::TillBack => Find::Till,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordFwd(bool),
    WordBack(bool),
    WordEnd(bool),
    WordEndBack(bool),
    LineStart,
    FirstNonBlank,
    LineEnd,
    NextLine,
    PrevLine,
    FirstLine,
    LastLine,
    Find(Find, char),
    RepeatFind {
        reverse: bool,
    },
    Match,
    ParaFwd,
    ParaBack,
    ScreenTop,
    ScreenMid,
    ScreenBottom,
    HalfDown,
    HalfUp,
    PageDown,
    PageUp,
    SearchNext {
        reverse: bool,
    },
    Star {
        forward: bool,
    },
    /// `'a` goes to the line (linewise), `` `a `` to the exact spot.
    Mark {
        name: char,
        exact: bool,
    },
    /// `g_`: the last non-blank char of the line.
    LastNonBlank,
}

impl Motion {
    /// Motions that leave a spot `''` and Ctrl-o come back to.
    pub(crate) fn is_jump(self) -> bool {
        matches!(
            self,
            Motion::FirstLine
                | Motion::LastLine
                | Motion::Match
                | Motion::ParaFwd
                | Motion::ParaBack
                | Motion::ScreenTop
                | Motion::ScreenMid
                | Motion::ScreenBottom
                | Motion::SearchNext { .. }
                | Motion::Star { .. }
                | Motion::Mark { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Op {
    Delete,
    Change,
    Yank,
    ShiftRight,
    ShiftLeft,
    Lower,
    Upper,
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Obj {
    Word { big: bool },
    Quote(char),
    Bracket(char, char),
    Para,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Motion(Motion),
    Object {
        obj: Obj,
        around: bool,
    },
    /// `dd`, `cc`, `yy`: the count is the number of lines.
    Lines,
    /// Repeating a charwise Visual change: this many chars from the cursor.
    Chars(usize),
    /// Repeating a block Visual change: a block this size from the cursor.
    Block {
        height: usize,
        width: usize,
        to_eol: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InsertAt {
    Before,
    After,
    LineStart,
    LineEnd,
    Below,
    Above,
    /// `gi`: where Insert mode was last left.
    LastInsert,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Act {
    Move(Motion),
    Op(Op, Target),
    /// `gp`/`gP` (`after`) leave the cursor just past the new text.
    Put {
        before: bool,
        after: bool,
    },
    Insert(InsertAt),
    ReplaceMode,
    ReplaceChar(char),
    ToggleCase,
    Join {
        spaces: bool,
    },
    Undo,
    Redo,
    Repeat,
    /// `v`, `V`, Ctrl-v: start that Visual mode, or switch to it.
    Visual(Mode),
    Reselect,
    Scroll(RevealAt),
    CommandLine(char),
    Cancel,
    // Visual mode only.
    SelectObject {
        obj: Obj,
        around: bool,
    },
    VisualOp {
        op: Op,
        lines: bool,
    },
    VisualPut,
    VisualJoin {
        spaces: bool,
    },
    /// `o`; `O` in block mode swaps only the columns.
    SwapEnds {
        horizontal: bool,
    },
    /// `I` and `A` in Visual mode.
    VisualInsert {
        append: bool,
    },
    VisualReplace(char),
    SetMark(char),
    /// `q{reg}`: start recording a macro.
    Record(char),
    /// `@{reg}`; `@` replays the last one, `:` the last command line.
    Play(char),
    /// `Ctrl-a` / `Ctrl-x`: add the count to the number at or after the cursor.
    Increment {
        up: bool,
    },
    /// `Ctrl-o` / `Ctrl-i`: walk the jump list.
    Jump {
        back: bool,
    },
    /// `Ctrl-e` / `Ctrl-y`: scroll the view by lines.
    ScrollLines {
        down: bool,
    },
    /// `&`: repeat the last `:s` on this line.
    RepeatSubst,
    /// `ZZ` / `ZQ`.
    Quit {
        write: bool,
    },
    Ide(Ide),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cmd {
    pub reg: Option<char>,
    pub count: Option<usize>,
    pub act: Act,
}

pub(crate) enum Parsed {
    Pending,
    Invalid,
    Done(Cmd),
}

enum Fail {
    Pending,
    Invalid,
}

struct Reader<'a> {
    keys: &'a [Key],
    i: usize,
    count: Option<usize>,
}

impl Reader<'_> {
    fn peek(&self) -> Result<Key, Fail> {
        self.keys.get(self.i).copied().ok_or(Fail::Pending)
    }

    fn take(&mut self) -> Result<Key, Fail> {
        let k = self.peek()?;
        self.i += 1;
        Ok(k)
    }

    fn take_count(&mut self) -> Result<(), Fail> {
        let mut n: Option<usize> = None;
        while let Key::Char(c @ '0'..='9') = self.peek()? {
            if c == '0' && n.is_none() {
                break;
            }
            self.i += 1;
            let d = c as usize - '0' as usize;
            n = Some(
                n.unwrap_or(0)
                    .saturating_mul(10)
                    .saturating_add(d)
                    .min(999_999),
            );
        }
        if let Some(n) = n {
            self.count = Some(self.count.unwrap_or(1).saturating_mul(n).min(999_999));
        }
        Ok(())
    }

    fn take_char(&mut self) -> Result<char, Fail> {
        match self.take()? {
            Key::Char(c) => Ok(c),
            Key::Enter => Ok('\n'),
            Key::Tab => Ok('\t'),
            _ => Err(Fail::Invalid),
        }
    }
}

pub(crate) fn parse(keys: &[Key], visual: bool) -> Parsed {
    let mut r = Reader {
        keys,
        i: 0,
        count: None,
    };
    match command(&mut r, visual) {
        Ok((reg, act)) => Parsed::Done(Cmd {
            reg,
            count: r.count,
            act,
        }),
        Err(Fail::Pending) => Parsed::Pending,
        Err(Fail::Invalid) => Parsed::Invalid,
    }
}

fn command(r: &mut Reader, visual: bool) -> Result<(Option<char>, Act), Fail> {
    r.take_count()?;
    let mut reg = None;
    if r.peek()? == Key::Char('"') {
        r.i += 1;
        match r.take()? {
            Key::Char(c) if c.is_ascii_alphanumeric() || "\"_+*".contains(c) => reg = Some(c),
            _ => return Err(Fail::Invalid),
        }
        r.take_count()?;
    }
    let k = r.take()?;
    let act = if visual {
        visual_act(r, k)?
    } else {
        normal_act(r, k)?
    };
    Ok((reg, act))
}

fn normal_act(r: &mut Reader, k: Key) -> Result<Act, Fail> {
    use Motion::*;
    let op = |op: Op, m: Motion| Ok(Act::Op(op, Target::Motion(m)));
    let Key::Char(c) = k else {
        return match k {
            Key::Esc | Key::Ctrl('[') | Key::Ctrl('c') => Ok(Act::Cancel),
            Key::Ctrl('r') => Ok(Act::Redo),
            Key::Ctrl('a') => Ok(Act::Increment { up: true }),
            Key::Ctrl('x') => Ok(Act::Increment { up: false }),
            Key::Ctrl('o') => Ok(Act::Jump { back: true }),
            Key::Ctrl('v') => Ok(Act::Visual(Mode::VisualBlock)),
            Key::Ctrl('i') | Key::Tab => Ok(Act::Jump { back: false }),
            Key::Ctrl('e') => Ok(Act::ScrollLines { down: true }),
            Key::Ctrl('y') => Ok(Act::ScrollLines { down: false }),
            _ => motion(r, k)?.map(Act::Move).ok_or(Fail::Invalid),
        };
    };
    match c {
        'd' => operator(r, Op::Delete, 'd'),
        'c' => operator(r, Op::Change, 'c'),
        'y' => operator(r, Op::Yank, 'y'),
        '>' => operator(r, Op::ShiftRight, '>'),
        '<' => operator(r, Op::ShiftLeft, '<'),
        'x' => op(Op::Delete, Right),
        'X' => op(Op::Delete, Left),
        's' => op(Op::Change, Right),
        'D' => op(Op::Delete, LineEnd),
        'C' => op(Op::Change, LineEnd),
        'S' => Ok(Act::Op(Op::Change, Target::Lines)),
        'Y' => Ok(Act::Op(Op::Yank, Target::Lines)),
        'p' => Ok(Act::Put {
            before: false,
            after: false,
        }),
        'P' => Ok(Act::Put {
            before: true,
            after: false,
        }),
        'm' => match r.take_char()? {
            c if c.is_ascii_alphabetic() || "'`".contains(c) => Ok(Act::SetMark(c)),
            _ => Err(Fail::Invalid),
        },
        'q' => match r.take_char()? {
            c if c.is_ascii_alphanumeric() || c == '"' => Ok(Act::Record(c)),
            _ => Err(Fail::Invalid),
        },
        '@' => match r.take_char()? {
            c if c.is_ascii_alphanumeric() || "\"@:".contains(c) => Ok(Act::Play(c)),
            _ => Err(Fail::Invalid),
        },
        '&' => Ok(Act::RepeatSubst),
        'K' => Ok(Act::Ide(Ide::Hover)),
        'Z' => match r.take()? {
            Key::Char('Z') => Ok(Act::Quit { write: true }),
            Key::Char('Q') => Ok(Act::Quit { write: false }),
            _ => Err(Fail::Invalid),
        },
        'J' => Ok(Act::Join { spaces: true }),
        'r' => Ok(Act::ReplaceChar(r.take_char()?)),
        '~' => Ok(Act::ToggleCase),
        'i' => Ok(Act::Insert(InsertAt::Before)),
        'a' => Ok(Act::Insert(InsertAt::After)),
        'I' => Ok(Act::Insert(InsertAt::LineStart)),
        'A' => Ok(Act::Insert(InsertAt::LineEnd)),
        'o' => Ok(Act::Insert(InsertAt::Below)),
        'O' => Ok(Act::Insert(InsertAt::Above)),
        'R' => Ok(Act::ReplaceMode),
        'u' => Ok(Act::Undo),
        '.' => Ok(Act::Repeat),
        'v' => Ok(Act::Visual(Mode::Visual)),
        'V' => Ok(Act::Visual(Mode::VisualLine)),
        ':' | '/' | '?' => Ok(Act::CommandLine(c)),
        'z' => scroll(r),
        'g' => match r.take()? {
            Key::Char('u') => operator(r, Op::Lower, 'u'),
            Key::Char('U') => operator(r, Op::Upper, 'U'),
            Key::Char('~') => operator(r, Op::Toggle, '~'),
            Key::Char('J') => Ok(Act::Join { spaces: false }),
            Key::Char('v') => Ok(Act::Reselect),
            Key::Char('i') => Ok(Act::Insert(InsertAt::LastInsert)),
            Key::Char('p') => Ok(Act::Put {
                before: false,
                after: true,
            }),
            Key::Char('P') => Ok(Act::Put {
                before: true,
                after: true,
            }),
            Key::Char('d' | 'D') => Ok(Act::Ide(Ide::Definition)),
            Key::Char('r') => match r.take()? {
                Key::Char('a') => Ok(Act::Ide(Ide::CodeActions)),
                _ => Err(Fail::Invalid),
            },
            k => Ok(Act::Move(g_motion(k)?)),
        },
        _ => motion(r, k)?.map(Act::Move).ok_or(Fail::Invalid),
    }
}

fn visual_act(r: &mut Reader, k: Key) -> Result<Act, Fail> {
    let vop = |op, lines| Ok(Act::VisualOp { op, lines });
    let Key::Char(c) = k else {
        return match k {
            Key::Esc | Key::Ctrl('[') | Key::Ctrl('c') => Ok(Act::Cancel),
            Key::Ctrl('v') => Ok(Act::Visual(Mode::VisualBlock)),
            Key::Ctrl('e') => Ok(Act::ScrollLines { down: true }),
            Key::Ctrl('y') => Ok(Act::ScrollLines { down: false }),
            _ => motion(r, k)?.map(Act::Move).ok_or(Fail::Invalid),
        };
    };
    match c {
        'r' => Ok(Act::VisualReplace(r.take_char()?)),
        'd' | 'x' => vop(Op::Delete, false),
        'X' | 'D' => vop(Op::Delete, true),
        'c' | 's' => vop(Op::Change, false),
        'C' | 'S' | 'R' => vop(Op::Change, true),
        'y' => vop(Op::Yank, false),
        'Y' => vop(Op::Yank, true),
        '>' => vop(Op::ShiftRight, true),
        '<' => vop(Op::ShiftLeft, true),
        '~' => vop(Op::Toggle, false),
        'u' => vop(Op::Lower, false),
        'U' => vop(Op::Upper, false),
        'J' => Ok(Act::VisualJoin { spaces: true }),
        'p' | 'P' => Ok(Act::VisualPut),
        'o' => Ok(Act::SwapEnds { horizontal: false }),
        'O' => Ok(Act::SwapEnds { horizontal: true }),
        'I' => Ok(Act::VisualInsert { append: false }),
        'A' => Ok(Act::VisualInsert { append: true }),
        'v' => Ok(Act::Visual(Mode::Visual)),
        'V' => Ok(Act::Visual(Mode::VisualLine)),
        ':' | '/' | '?' => Ok(Act::CommandLine(c)),
        'i' | 'a' => {
            let obj = object(r.take()?)?;
            Ok(Act::SelectObject {
                obj,
                around: c == 'a',
            })
        }
        'z' => scroll(r),
        'g' => match r.take()? {
            Key::Char('u') => vop(Op::Lower, false),
            Key::Char('U') => vop(Op::Upper, false),
            Key::Char('~') => vop(Op::Toggle, false),
            Key::Char('J') => Ok(Act::VisualJoin { spaces: false }),
            Key::Char('v') => Ok(Act::Reselect),
            k => Ok(Act::Move(g_motion(k)?)),
        },
        _ => motion(r, k)?.map(Act::Move).ok_or(Fail::Invalid),
    }
}

fn scroll(r: &mut Reader) -> Result<Act, Fail> {
    match r.take()? {
        Key::Char('t') => Ok(Act::Scroll(RevealAt::Top)),
        Key::Char('z') => Ok(Act::Scroll(RevealAt::Center)),
        Key::Char('b') => Ok(Act::Scroll(RevealAt::Bottom)),
        _ => Err(Fail::Invalid),
    }
}

/// After an operator key: a doubled key (`dd`, `gUU`, `gUgU`) means whole lines, `i`/`a`
/// start a text object, anything else must be a motion.
fn operator(r: &mut Reader, op: Op, double: char) -> Result<Act, Fail> {
    let g_op = matches!(op, Op::Lower | Op::Upper | Op::Toggle);
    r.take_count()?;
    let k = r.take()?;
    let target = match k {
        Key::Char(c) if c == double => Target::Lines,
        Key::Char('g') if g_op => match r.take()? {
            Key::Char(c) if c == double => Target::Lines,
            k => Target::Motion(g_motion(k)?),
        },
        Key::Char('g') => Target::Motion(g_motion(r.take()?)?),
        Key::Char(c @ ('i' | 'a')) => Target::Object {
            obj: object(r.take()?)?,
            around: c == 'a',
        },
        k => Target::Motion(motion(r, k)?.ok_or(Fail::Invalid)?),
    };
    Ok(Act::Op(op, target))
}

fn object(k: Key) -> Result<Obj, Fail> {
    let Key::Char(c) = k else {
        return Err(Fail::Invalid);
    };
    Ok(match c {
        'w' => Obj::Word { big: false },
        'W' => Obj::Word { big: true },
        '"' | '\'' | '`' => Obj::Quote(c),
        '(' | ')' | 'b' => Obj::Bracket('(', ')'),
        '[' | ']' => Obj::Bracket('[', ']'),
        '{' | '}' | 'B' => Obj::Bracket('{', '}'),
        '<' | '>' => Obj::Bracket('<', '>'),
        'p' => Obj::Para,
        _ => return Err(Fail::Invalid),
    })
}

fn g_motion(k: Key) -> Result<Motion, Fail> {
    match k {
        Key::Char('g') => Ok(Motion::FirstLine),
        Key::Char('e') => Ok(Motion::WordEndBack(false)),
        Key::Char('E') => Ok(Motion::WordEndBack(true)),
        Key::Char('_') => Ok(Motion::LastNonBlank),
        _ => Err(Fail::Invalid),
    }
}

fn motion(r: &mut Reader, k: Key) -> Result<Option<Motion>, Fail> {
    use Motion::*;
    let find = |r: &mut Reader, f| Ok(Some(Find(f, r.take_char()?)));
    Ok(Some(match k {
        Key::Char('h') | Key::Left | Key::Backspace => Left,
        Key::Char('l') | Key::Right | Key::Char(' ') => Right,
        Key::Char('j') | Key::Down => Down,
        Key::Char('k') | Key::Up => Up,
        Key::Char('w') => WordFwd(false),
        Key::Char('W') => WordFwd(true),
        Key::Char('b') => WordBack(false),
        Key::Char('B') => WordBack(true),
        Key::Char('e') => WordEnd(false),
        Key::Char('E') => WordEnd(true),
        Key::Char('0') => LineStart,
        Key::Char('^') => FirstNonBlank,
        Key::Char('$') => LineEnd,
        Key::Char('+') | Key::Enter => NextLine,
        Key::Char('-') => PrevLine,
        Key::Char('G') => LastLine,
        Key::Char('f') => return find(r, self::Find::To),
        Key::Char('F') => return find(r, self::Find::Back),
        Key::Char('t') => return find(r, self::Find::Till),
        Key::Char('T') => return find(r, self::Find::TillBack),
        Key::Char(';') => RepeatFind { reverse: false },
        Key::Char(',') => RepeatFind { reverse: true },
        Key::Char('%') => Match,
        Key::Char('}') => ParaFwd,
        Key::Char('{') => ParaBack,
        Key::Char('H') => ScreenTop,
        Key::Char('M') => ScreenMid,
        Key::Char('L') => ScreenBottom,
        Key::Ctrl('d') => HalfDown,
        Key::Ctrl('u') => HalfUp,
        Key::Ctrl('f') => PageDown,
        Key::Ctrl('b') => PageUp,
        Key::Char('n') => SearchNext { reverse: false },
        Key::Char('N') => SearchNext { reverse: true },
        Key::Char('*') => Star { forward: true },
        Key::Char('#') => Star { forward: false },
        Key::Char(c @ ('\'' | '`')) => match r.take_char()? {
            name if name.is_ascii_alphabetic() || "'`.^<>".contains(name) => Mark {
                name,
                exact: c == '`',
            },
            _ => return Err(Fail::Invalid),
        },
        _ => return Ok(None),
    }))
}
