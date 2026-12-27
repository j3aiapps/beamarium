//! Language servers count columns in UTF-16 code units; buffers count bytes. Every
//! conversion between the two goes through here. Lines end at `\n`, `\r\n`, or a lone `\r`,
//! as LSP defines them.

use lsp_types::Position;
use ropey::{LineType, Rope};

const LINES: LineType = LineType::LF_CR;

/// The server's position of byte `offset`, clamped to the text.
pub fn to_lsp(text: &Rope, offset: usize) -> Position {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let line = text.byte_to_line_idx(offset, LINES);
    let start = text.line_to_byte_idx(line, LINES);
    let column = text.byte_to_utf16_idx(offset) - text.byte_to_utf16_idx(start);
    Position::new(line as u32, column as u32)
}

/// The byte offset of a server's position. A column past the end of its line clamps to the
/// line's end, before the line break, and a line past the end clamps to the end of the text.
pub fn from_lsp(text: &Rope, position: Position) -> usize {
    let line = position.line as usize;
    if line >= text.len_lines(LINES) {
        return text.len();
    }
    let start = text.line_to_byte_idx(line, LINES);
    let end = if line + 1 < text.len_lines(LINES) {
        text.line_to_byte_idx(line + 1, LINES)
    } else {
        text.len()
    };
    let content = text.slice(start..end);
    let mut end = content.len();
    for ending in ["\r\n", "\n", "\r"] {
        if content.len() >= ending.len() && content.slice(content.len() - ending.len()..) == ending
        {
            end = content.len() - ending.len();
            break;
        }
    }
    let content = content.slice(..end);
    let units = (position.character as usize).min(content.len_utf16());
    start + content.utf16_to_byte_idx(units)
}

/// The byte offset of a server's position, or `None` when it lies past the end of its line
/// or of the text. For edits, where a position that does not fit means the server read a
/// different text.
pub fn from_lsp_exact(text: &Rope, position: Position) -> Option<usize> {
    let line = position.line as usize;
    let lines = text.len_lines(LINES);
    if line >= lines {
        return None;
    }
    let offset = from_lsp(text, position);
    let start = text.line_to_byte_idx(line, LINES);
    let units = text.byte_to_utf16_idx(offset) - text.byte_to_utf16_idx(start);
    (units == position.character as usize).then_some(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_count_utf16_units_and_round_trip() {
        let text = Rope::from_str("a😀é\r\nxyz\n");
        let after_emoji = "a😀".len();
        assert_eq!(to_lsp(&text, after_emoji), Position::new(0, 3));
        assert_eq!(from_lsp(&text, Position::new(0, 3)), after_emoji);
        assert_eq!(to_lsp(&text, "a😀é\r\nx".len()), Position::new(1, 1));
        for offset in [
            0,
            1,
            after_emoji,
            "a😀é".len(),
            "a😀é\r\n".len(),
            text.len(),
        ] {
            assert_eq!(from_lsp(&text, to_lsp(&text, offset)), offset, "{offset}");
        }
    }

    #[test]
    fn positions_past_a_line_or_the_text_clamp() {
        let text = Rope::from_str("ab\r\ncd");
        assert_eq!(from_lsp(&text, Position::new(0, 99)), 2);
        assert_eq!(from_lsp(&text, Position::new(1, 99)), text.len());
        assert_eq!(from_lsp(&text, Position::new(7, 0)), text.len());
        assert_eq!(to_lsp(&text, 999), Position::new(1, 2));
    }

    #[test]
    fn a_lone_carriage_return_ends_a_line() {
        let text = Rope::from_str("ab\rcd\ne");
        assert_eq!(to_lsp(&text, 3), Position::new(1, 0));
        assert_eq!(from_lsp(&text, Position::new(1, 1)), 4);
        assert_eq!(from_lsp(&text, Position::new(0, 99)), 2);
        assert_eq!(from_lsp(&text, Position::new(2, 0)), 6);
    }

    #[test]
    fn exact_positions_refuse_what_does_not_fit() {
        let text = Rope::from_str("ab\ncd");
        assert_eq!(from_lsp_exact(&text, Position::new(1, 2)), Some(5));
        assert_eq!(from_lsp_exact(&text, Position::new(0, 3)), None);
        assert_eq!(from_lsp_exact(&text, Position::new(2, 0)), None);
        let text = Rope::from_str("ab\n");
        assert_eq!(from_lsp_exact(&text, Position::new(1, 0)), Some(3));
    }

    #[test]
    fn an_offset_inside_a_character_moves_to_its_start() {
        let text = Rope::from_str("😀");
        assert_eq!(to_lsp(&text, 2), Position::new(0, 0));
    }
}
