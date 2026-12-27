//! The Console's suggestions: the names its input can end in, which the project's node
//! gives. Typing a name asks for them, and so does Tab. The list then narrows as typing
//! goes on, so what it shows always fits the text, however long the node takes.

use std::ops::Range;

use beamarium_lsp::lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, CompletionTextEdit, TextEdit,
};
use beamarium_protocol::{Completion, CompletionKind};
use gpui::{App, Task, WeakEntity, Window};
use gpui_component::input::{CompletionProvider, Rope, RopeExt as _};

use crate::console::Console;

pub struct Suggest(pub WeakEntity<Console>);

impl CompletionProvider for Suggest {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let (console, text) = (self.0.clone(), text.clone());
        cx.spawn(async move |cx| {
            let answer = console.update(cx, |console, cx| console.suggest(&text, offset, cx))?;
            let items = match answer {
                Some(answer) => answer.await.unwrap_or_default(),
                None => Vec::new(),
            };
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text.chars().last().is_some_and(in_name)
    }
}

/// Whether typing `c` can go on with a name, or with the names under one.
pub fn in_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '@' | '?' | '!')
}

/// The menu's items for `found`, which replace `range` of `text`. A name that is typed out
/// in full, and is the only one, has nothing to add.
pub fn items(found: &[Completion], range: Range<usize>, text: &Rope) -> Vec<CompletionItem> {
    let typed = text.slice(range.clone()).to_string();
    if let [only] = found
        && only.label == typed
    {
        return Vec::new();
    }
    let place = beamarium_lsp::lsp_types::Range {
        start: text.offset_to_position(range.start),
        end: text.offset_to_position(range.end),
    };
    let item = |c: &Completion| CompletionItem {
        label: c.label.clone(),
        detail: Some(detail(c)),
        // The menu marks as much of the label as this is long.
        filter_text: Some(typed.clone()),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit::new(
            place,
            c.label.clone(),
        ))),
        ..Default::default()
    };
    found.iter().map(item).collect()
}

fn detail(c: &Completion) -> String {
    match c.kind {
        CompletionKind::Function => c.detail.clone(),
        CompletionKind::Macro => format!("macro {}", c.detail),
        CompletionKind::Variable => "variable".into(),
        CompletionKind::Module => "module".into(),
        CompletionKind::Field => "key".into(),
    }
}

/// What the node last gave: names for the word that starts at `start` of the buffer.
#[derive(Debug, Default)]
pub struct Found {
    pub start: usize,
    pub names: Vec<Completion>,
}

impl Found {
    /// Keeps the names that the word up to `cursor` still fits. False when it is no longer
    /// one word, or fits none.
    pub fn narrow(&mut self, text: &Rope, cursor: usize) -> bool {
        if cursor < self.start || cursor > text.len() {
            return false;
        }
        let word = text.slice(self.start..cursor).to_string();
        self.names.retain(|c| c.label.starts_with(&word));
        !self.names.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(label: &str, kind: CompletionKind, detail: &str) -> Completion {
        Completion {
            label: label.into(),
            kind,
            detail: detail.into(),
        }
    }

    fn found() -> Found {
        Found {
            start: 10,
            names: vec![
                name("map", CompletionKind::Function, "/2"),
                name("map_join", CompletionKind::Function, "/2, /3"),
                name("max", CompletionKind::Function, "/1"),
            ],
        }
    }

    #[test]
    fn the_names_narrow_as_the_word_grows() {
        let mut found = found();
        assert!(found.narrow(&Rope::from("iex> Enum.map"), 13));
        let labels: Vec<_> = found.names.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["map", "map_join"]);
        assert!(!found.narrow(&Rope::from("iex> Enum.map("), 14));
    }

    #[test]
    fn no_name_fits_once_the_cursor_left_the_word() {
        assert!(!found().narrow(&Rope::from("iex> Enum"), 9));
        assert!(!found().narrow(&Rope::from("iex> Enum.zz"), 12));
    }

    #[test]
    fn an_item_replaces_the_word_on_its_line_and_says_its_arities() {
        let text = Rope::from("iex> 1\n1\niex> Enum.ma");
        let items = items(&found().names, text.len() - 2..text.len(), &text);
        assert_eq!(items[1].label, "map_join");
        assert_eq!(items[1].detail.as_deref(), Some("/2, /3"));
        let Some(CompletionTextEdit::Edit(edit)) = &items[1].text_edit else {
            panic!("no edit");
        };
        assert_eq!(edit.new_text, "map_join");
        let at = |p: beamarium_lsp::lsp_types::Position| (p.line, p.character);
        assert_eq!(
            (at(edit.range.start), at(edit.range.end)),
            ((2, 10), (2, 12))
        );
    }

    #[test]
    fn a_name_typed_out_in_full_is_not_suggested_alone() {
        let text = Rope::from("iex> user");
        let user = name("user", CompletionKind::Variable, "");
        assert!(items(std::slice::from_ref(&user), 5..9, &text).is_empty());
        assert_eq!(items(std::slice::from_ref(&user), 5..8, &text).len(), 1);
        let both = [user, name("user_id", CompletionKind::Variable, "")];
        assert_eq!(items(&both, 5..9, &text).len(), 2);
    }
}
