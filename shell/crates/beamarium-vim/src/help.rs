//! The vim keys the engine knows, for the shortcuts screen. A test runs each row's
//! `example` through the engine, so a row that stops working fails it.

#[derive(Clone, Copy, Debug)]
pub struct HelpRow {
    pub keys: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    /// Keys that use the row, in the test harness's notation, run in Normal mode.
    #[doc(hidden)]
    pub example: &'static str,
}

const fn row(
    group: &'static str,
    keys: &'static str,
    label: &'static str,
    example: &'static str,
) -> HelpRow {
    HelpRow {
        keys,
        label,
        group,
        example,
    }
}

const MODES: &str = "Vim: modes";
const MOTIONS: &str = "Vim: motions";
const OPERATORS: &str = "Vim: operators";
const OBJECTS: &str = "Vim: text objects";
const EDITING: &str = "Vim: editing";
const VISUAL: &str = "Vim: visual";
const SEARCH: &str = "Vim: search";
const REGISTERS: &str = "Vim: registers and macros";
const JUMPS: &str = "Vim: marks and jumps";
const SCROLL: &str = "Vim: scrolling";
const INSERT: &str = "Vim: insert mode";
const EX: &str = "Vim: command line";
const IDE: &str = "Vim: code";

pub const HELP: &[HelpRow] = &[
    row(
        MODES,
        "i a",
        "Insert before, after the cursor",
        "ix<Esc>ay<Esc>",
    ),
    row(MODES, "I A", "Insert at line start, end", "Ix<Esc>Ay<Esc>"),
    row(MODES, "o O", "Open a line below, above", "ox<Esc>Oy<Esc>"),
    row(
        MODES,
        "gi",
        "Insert where insert last stopped",
        "ix<Esc>gi<Esc>",
    ),
    row(MODES, "R", "Replace mode", "Rxy<Esc>"),
    row(
        MODES,
        "v V ⌃V",
        "Visual, visual line, visual block",
        "v<Esc>V<Esc><C-v><Esc>",
    ),
    row(MODES, "Esc ⌃[", "Back to Normal mode", "i<Esc>i<C-[>"),
    row(MOTIONS, "h j k l", "Left, down, up, right", "jlkh"),
    row(
        MOTIONS,
        "w b e ge",
        "Word forward, back, to end, to previous end",
        "wbege",
    ),
    row(
        MOTIONS,
        "W B E gE",
        "The same by WORD (spaces only)",
        "WBEgE",
    ),
    row(
        MOTIONS,
        "0 ^ $ g_",
        "Line start, first non-blank, end, last non-blank",
        "$0^g_",
    ),
    row(
        MOTIONS,
        "gg G 5G",
        "First line, last line, line 5",
        "Gggj2G",
    ),
    row(
        MOTIONS,
        "f F t T",
        "To or till a character, forward or back",
        "fdFft)Tf",
    ),
    row(MOTIONS, "; ,", "Repeat the last f F t T, reversed", "f ;,"),
    row(MOTIONS, "%", "Matching bracket", "f(%"),
    row(MOTIONS, "{ }", "Paragraph back, forward", "}{"),
    row(MOTIONS, "H M L", "Top, middle, bottom of the screen", "LMH"),
    row(
        MOTIONS,
        "+ - Enter",
        "Next, previous line's first non-blank",
        "+-<CR>",
    ),
    row(
        OPERATORS,
        "d c y",
        "Delete, change, yank with a motion",
        "dwcwx<Esc>yw",
    ),
    row(
        OPERATORS,
        "dd cc yy",
        "Delete, change, yank lines",
        "yyddccx<Esc>",
    ),
    row(OPERATORS, "> < >> <<", "Shift right, left", ">j<<"),
    row(
        OPERATORS,
        "gu gU g~",
        "Lowercase, uppercase, toggle case",
        "gUwguwg~w",
    ),
    row(
        OPERATORS,
        "3dw d3w",
        "Counts before or after the operator",
        "2dw",
    ),
    row(
        OBJECTS,
        "iw aw iW aW",
        "A word, with or without spaces",
        "diwdaw",
    ),
    row(OBJECTS, "i\" a\" i' i`", "Inside or around quotes", "jdi\""),
    row(
        OBJECTS,
        "i( ib i[ i{ iB i<",
        "Inside brackets (a for around)",
        "f[di[F(da(",
    ),
    row(OBJECTS, "ip ap", "A paragraph", "yipdap"),
    row(
        EDITING,
        "x X",
        "Delete the character under, before the cursor",
        "lxX",
    ),
    row(
        EDITING,
        "s S",
        "Change a character, the line",
        "sx<Esc>Sy<Esc>",
    ),
    row(
        EDITING,
        "D C Y",
        "Delete, change to line end, yank the line",
        "lDCx<Esc>Y",
    ),
    row(
        EDITING,
        "p P gp gP",
        "Put after, before (g: cursor after the text)",
        "yypPgpgP",
    ),
    row(
        EDITING,
        "r ~",
        "Replace a character, toggle its case",
        "rx~",
    ),
    row(EDITING, "J gJ", "Join lines with, without a space", "JgJ"),
    row(
        EDITING,
        "⌃A ⌃X",
        "Increment, decrement the number",
        "4j<C-a><C-x>",
    ),
    row(EDITING, "u ⌃R", "Undo, redo", "xu<C-r>"),
    row(EDITING, ".", "Repeat the last change", "x."),
    row(
        VISUAL,
        "o",
        "Go to the other end of the selection",
        "vjo<Esc>",
    ),
    row(
        VISUAL,
        "d c y",
        "Delete, change, yank the selection",
        "vlyvldvlcx<Esc>",
    ),
    row(
        VISUAL,
        "> < u U ~ J",
        "Shift, case, join the selection",
        "Vj>Vj<vlUvluvl~VjJ",
    ),
    row(
        VISUAL,
        "I A",
        "Insert on every line of a block",
        "<C-v>jIx<Esc><C-v>jAy<Esc>",
    ),
    row(
        VISUAL,
        "gv",
        "Select the last selection again",
        "vl<Esc>gv<Esc>",
    ),
    row(
        SEARCH,
        "/ ?",
        "Search forward, back (Enter to run)",
        "/word<CR>?str<CR>",
    ),
    row(SEARCH, "n N", "Next, previous match", "/a<CR>nN"),
    row(SEARCH, "* #", "Search the word under the cursor", "w*#"),
    row(
        SEARCH,
        ":noh",
        "Clear the search highlight",
        "/a<CR>:noh<CR>",
    ),
    row(
        REGISTERS,
        "\"a",
        "Use register a for the next yank or put",
        "\"ayy\"ap",
    ),
    row(
        REGISTERS,
        "\"+ \"_",
        "System clipboard, black hole",
        "\"_dd\"+yy",
    ),
    row(
        REGISTERS,
        "qa q @a @@",
        "Record a macro, stop, play it, play it again",
        "qaxq@a@@",
    ),
    row(
        JUMPS,
        "ma 'a `a",
        "Set mark a, go to its line, its spot",
        "majj'a`a",
    ),
    row(JUMPS, "⌃O ⌃I", "Jump back, forward", "G<C-o><C-i>"),
    row(SCROLL, "⌃D ⌃U", "Half a page down, up", "<C-d><C-u>"),
    row(SCROLL, "⌃F ⌃B", "A page down, up", "G<C-b>gg<C-f>"),
    row(SCROLL, "⌃E ⌃Y", "Scroll a line down, up", "<C-e><C-y>"),
    row(
        SCROLL,
        "zt zz zb",
        "Put the line at the top, middle, bottom",
        "ztzzzb",
    ),
    row(
        INSERT,
        "⌃W ⌃U",
        "Delete the word, the line before the cursor",
        "A x<C-w><C-u><Esc>",
    ),
    row(INSERT, "⌃R a", "Insert register a", "\"ayyA<C-r>a<Esc>"),
    row(INSERT, "⌃O", "Run one Normal-mode command", "A<C-o>0<Esc>"),
    row(
        INSERT,
        "⌃T ⌃D",
        "Indent, outdent the line",
        "A<C-t><C-d><Esc>",
    ),
    row(EX, ":w", "Save", ":w<CR>"),
    row(
        EX,
        ":q :q!",
        "Close the tab, dropping changes with !",
        ":q<CR>",
    ),
    row(EX, ":wq :x ZZ", "Save and close the tab", ":wq<CR>"),
    row(EX, "ZQ", "Close the tab, dropping changes", "ZQ"),
    row(EX, ":5", "Go to line 5", ":2<CR>"),
    row(
        EX,
        ":s/a/b/g",
        "Substitute on the line (% for the file)",
        ":s/a/b/g<CR>",
    ),
    row(EX, ":d :y", "Delete, yank the line", ":y<CR>:d<CR>"),
    row(EX, "&", "Repeat the last substitute", ":s/e/E/<CR>jj&"),
    row(IDE, "gd", "Go to definition", "gd"),
    row(IDE, "K", "Show the documentation", "K"),
    row(IDE, "gra", "Code actions", "gra"),
];
