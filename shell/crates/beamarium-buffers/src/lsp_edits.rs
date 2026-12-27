//! Carries edits the store accepted into gpui-component's editor.
//!
//! `apply_lsp_edits` resolves each edit against the text as it stands, so the edits go in
//! last to first and every range still means what it meant at the base version. It also
//! moves the caret to the end of the last edit, which makes typing jump, so [`apply`] puts
//! the user's selection back where it was in the text.

use gpui::{Context, Window};
use gpui_component::input::{EditorState, RopeExt as _};
use ropey::Rope;

use crate::store::Edit;

/// Applies `edits`, sorted last to first as [`crate::Applied`] gives them, and keeps the
/// user's selection on the same text.
pub fn apply(
    state: &mut EditorState,
    edits: &[Edit],
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    if edits.is_empty() {
        return;
    }
    debug_assert!(edits.windows(2).all(|w| w[1].range.end <= w[0].range.start));
    let selection = state.selected_range();
    let reversed = state.is_selection_reversed();
    let text = state.text();
    let lsp: Vec<lsp_types::TextEdit> = edits
        .iter()
        .map(|e| lsp_types::TextEdit {
            range: lsp_types::Range {
                start: text.offset_to_position(e.range.start),
                end: text.offset_to_position(e.range.end),
            },
            new_text: e.text.clone(),
        })
        .collect();
    state.apply_lsp_edits(&lsp, window, cx);
    let start = map_offset(selection.start, edits);
    let end = map_offset(selection.end, edits);
    state.set_selected_range_with_direction(start..end, reversed, cx);
}

/// Where `offset` lands after `edits`. An offset inside a replaced range keeps its distance
/// from the range's start, clamped to the replacement, so a reload that rewrites a whole
/// file leaves the caret near where it was.
pub fn map_offset(offset: usize, edits: &[Edit]) -> usize {
    let mut shift: isize = 0;
    for edit in edits {
        let new_len = edit.text.len();
        if offset >= edit.range.end && !(edit.range.is_empty() && offset == edit.range.start) {
            shift += new_len as isize - edit.range.len() as isize;
        } else if offset > edit.range.start {
            shift += (offset - edit.range.start).min(new_len) as isize
                - (offset - edit.range.start) as isize;
        }
    }
    (offset as isize + shift) as usize
}

/// Byte edits from language server edits, whose columns count UTF-16 code units.
/// Positions past the end of a line or the text clamp to that end.
pub fn from_lsp(text: &Rope, edits: &[lsp_types::TextEdit]) -> Vec<Edit> {
    let offset = |p: lsp_types::Position| {
        let line = p.line as usize;
        if line >= text.lines_len() {
            return text.len();
        }
        let start = text.line_start_offset(line);
        let line_text = text.slice_line(line).to_string();
        let mut units = 0;
        for (i, ch) in line_text.char_indices() {
            if units >= p.character as usize {
                return start + i;
            }
            units += ch.len_utf16();
        }
        start + line_text.len()
    };
    edits
        .iter()
        .map(|e| Edit {
            range: offset(e.range.start)..offset(e.range.end),
            text: e.new_text.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(range: std::ops::Range<usize>, text: &str) -> Edit {
        Edit {
            range,
            text: text.into(),
        }
    }

    #[test]
    fn offsets_before_an_edit_stay_and_after_it_shift() {
        let edits = [edit(10..12, "abcd"), edit(2..4, "")];
        assert_eq!(map_offset(1, &edits), 1);
        assert_eq!(map_offset(2, &edits), 2);
        assert_eq!(map_offset(5, &edits), 3);
        assert_eq!(map_offset(12, &edits), 12);
        assert_eq!(map_offset(20, &edits), 20);
    }

    #[test]
    fn an_offset_inside_a_rewritten_range_keeps_its_distance_when_it_can() {
        assert_eq!(map_offset(30, &[edit(0..100, &"x".repeat(80))]), 30);
        assert_eq!(map_offset(90, &[edit(0..100, &"x".repeat(80))]), 80);
    }

    #[test]
    fn a_caret_at_an_insertion_point_stays_before_the_insertion() {
        assert_eq!(map_offset(5, &[edit(5..5, "abc")]), 5);
    }

    #[test]
    fn lsp_columns_count_utf16_units() {
        let text = Rope::from_str("a😀b\nxyz");
        let pos = |line, character| lsp_types::Position { line, character };
        let edits = from_lsp(
            &text,
            &[lsp_types::TextEdit {
                range: lsp_types::Range {
                    start: pos(0, 3),
                    end: pos(1, 99),
                },
                new_text: "!".into(),
            }],
        );
        assert_eq!(edits, [edit("a😀".len().."a😀b\nxyz".len(), "!")]);
    }
}
