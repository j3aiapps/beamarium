//! Completion from the file's language server.

use std::path::PathBuf;
use std::time::Instant;

use beamarium_app::diagnostics::Anchor;
use beamarium_lsp::lsp_types::request::Completion as CompletionRequest;
use beamarium_lsp::lsp_types::{
    self, CompletionContext, CompletionItem, CompletionParams, CompletionResponse,
    CompletionTextEdit, CompletionTriggerKind, InsertTextFormat,
};
use beamarium_lsp::position;
use gpui::{App, Task, WeakEntity, Window};
use gpui_component::input::{CompletionProvider, Rope, RopeExt as _};

use super::EditorPane;

pub struct Completion {
    pub pane: WeakEntity<EditorPane>,
    pub path: PathBuf,
}

impl CompletionProvider for Completion {
    /// An empty list while the server restarts or the text moved on. The items' ranges are
    /// kept in bytes too, so the pane can move them along with typing that outruns the
    /// next answer.
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<CompletionResponse>> {
        let asked = Instant::now();
        let (pane, path, text) = (self.pane.clone(), self.path.clone(), text.clone());
        cx.spawn(async move |cx| {
            let none = CompletionResponse::Array(vec![]);
            let Some(ask) = EditorPane::ask(&pane, &path, &text, cx) else {
                return Ok(none);
            };
            // The editor names the typed word as the trigger character, which is not what LSP
            // means by one, so every request is an invoked one.
            let params = CompletionParams {
                text_document_position: ask.position(&text, offset),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
                context: Some(CompletionContext {
                    trigger_kind: CompletionTriggerKind::INVOKED,
                    trigger_character: None,
                }),
            };
            let version = ask.version;
            let answered = ask.request_timed::<CompletionRequest>(params).await;
            let Ok(answered) = answered else {
                return Ok(none);
            };
            let Ok(Some(mut response)) = answered.result else {
                return Ok(none);
            };
            if !EditorPane::still_at(&pane, &path, version, cx) {
                return Ok(none);
            }
            let items = match &mut response {
                CompletionResponse::Array(items) => items,
                CompletionResponse::List(list) => &mut list.items,
            };
            let bytes = |range: lsp_types::Range| {
                position::from_lsp(&text, range.start)..position::from_lsp(&text, range.end)
            };
            let mut ranges = Vec::with_capacity(items.len());
            for item in items.iter_mut() {
                as_plain_text(item);
                let item_ranges = match &item.text_edit {
                    Some(CompletionTextEdit::Edit(edit)) => vec![bytes(edit.range)],
                    Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                        vec![bytes(edit.insert), bytes(edit.replace)]
                    }
                    None => vec![],
                };
                place(item, &item_ranges, &text);
                ranges.push(item_ranges);
            }
            let anchor = Anchor {
                path: path.clone(),
                version: u64::try_from(version).unwrap_or_default(),
                labels: items.iter().map(|i| i.label.clone()).collect(),
                ranges,
            };
            let _ = pane.update(cx, |pane, _| {
                pane.perf.completion = Some((asked, answered.server));
                pane.completion = Some(anchor);
            });
            Ok(response)
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '@'))
    }
}

/// Sets the item's text edit to `ranges`, bytes of `text`, in the editor's columns.
pub fn place(item: &mut CompletionItem, ranges: &[std::ops::Range<usize>], text: &Rope) {
    let at = |range: &std::ops::Range<usize>| lsp_types::Range {
        start: text.offset_to_position(range.start),
        end: text.offset_to_position(range.end),
    };
    match (&mut item.text_edit, ranges) {
        (Some(CompletionTextEdit::Edit(edit)), [range]) => edit.range = at(range),
        (Some(CompletionTextEdit::InsertAndReplace(edit)), [insert, replace]) => {
            edit.insert = at(insert);
            edit.replace = at(replace);
        }
        _ => {}
    }
}

/// The editor inserts text as is, so a snippet becomes its default text: each placeholder
/// keeps its default, each choice its first option, and tab stops go. Servers such as Expert
/// send snippets even to a client that does not ask for them.
fn as_plain_text(item: &mut CompletionItem) {
    if item.insert_text_format != Some(InsertTextFormat::SNIPPET) {
        return;
    }
    item.insert_text_format = Some(InsertTextFormat::PLAIN_TEXT);
    if let Some(text) = &mut item.insert_text {
        *text = plain(text);
    }
    match &mut item.text_edit {
        Some(CompletionTextEdit::Edit(edit)) => edit.new_text = plain(&edit.new_text),
        Some(CompletionTextEdit::InsertAndReplace(edit)) => edit.new_text = plain(&edit.new_text),
        None => {}
    }
}

/// The text a snippet inserts before the user fills any of it in.
fn plain(snippet: &str) -> String {
    let mut out = String::with_capacity(snippet.len());
    let mut chars = snippet.chars().peekable();
    expand(&mut chars, &mut out, false);
    out
}

/// Copies text until the end, or until the `}` that closes the placeholder being read.
fn expand(chars: &mut std::iter::Peekable<std::str::Chars>, out: &mut String, nested: bool) {
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            '}' if nested => return,
            '$' => match chars.peek() {
                Some('{') => {
                    chars.next();
                    while chars
                        .next_if(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .is_some()
                    {}
                    match chars.next() {
                        Some(':') => expand(chars, out, true),
                        Some('|') => {
                            let mut first = true;
                            for c in chars.by_ref() {
                                match c {
                                    '|' => break,
                                    ',' => first = false,
                                    c if first => out.push(c),
                                    _ => {}
                                }
                            }
                            chars.next_if_eq(&'}');
                        }
                        _ => {}
                    }
                }
                Some(c) if c.is_ascii_alphanumeric() || *c == '_' => {
                    while chars
                        .next_if(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .is_some()
                    {}
                }
                _ => out.push('$'),
            },
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn a_snippet_inserts_its_default_text() {
        assert_eq!(
            plain("map(${1:enumerable}, ${2:fun})$0"),
            "map(enumerable, fun)"
        );
        assert_eq!(plain("${1:outer ${2:inner}} $1 ${3}"), "outer inner  ");
        assert_eq!(plain("${1|a,b|} \\$x \\} $TM_FILENAME."), "a $x } .");
        assert_eq!(plain("no snippet"), "no snippet");
        assert_eq!(plain("cost $"), "cost $");
    }
}
