//! Hover docs from the file's language server.

use std::path::{Path, PathBuf};

use beamarium_lsp::lsp_types::request::HoverRequest;
use beamarium_lsp::lsp_types::{self, HoverParams};
use beamarium_lsp::lsp_types::{HoverContents, MarkedString};
use gpui::{App, AsyncApp, Task, WeakEntity, Window};
use gpui_component::input::{HoverProvider, Rope};

use super::{EditorPane, to_editor};

pub struct Hover {
    pub pane: WeakEntity<EditorPane>,
    pub path: PathBuf,
}

impl HoverProvider for Hover {
    /// Nothing while the server restarts or the text moved on, so the popover stays shut.
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let (pane, path, text) = (self.pane.clone(), self.path.clone(), text.clone());
        // One place shows a name's documentation. While the Docs panel follows, it is
        // the panel, and the popup stays shut.
        let docs = pane
            .upgrade()
            .and_then(|pane| pane.read(cx).docs.clone())
            .and_then(|docs| docs.upgrade())
            .filter(|docs| docs.read(cx).follows());
        cx.spawn(async move |cx| {
            let found = at(&pane, &path, &text, offset, cx).await;
            match docs {
                Some(docs) => {
                    if let Some(found) = found {
                        docs.update(cx, |docs, cx| {
                            docs.found(&path, &text.to_string(), offset, &found);
                            cx.notify();
                        });
                    }
                    Ok(None)
                }
                None => Ok(found),
            }
        })
    }
}

/// The server's hover for `offset` in `path`, its range in the editor's columns. Nothing
/// while the server restarts or once the text has moved on from `text`.
pub async fn at(
    pane: &WeakEntity<EditorPane>,
    path: &Path,
    text: &Rope,
    offset: usize,
    cx: &mut AsyncApp,
) -> Option<lsp_types::Hover> {
    let ask = EditorPane::ask(pane, path, text, cx)?;
    let params = HoverParams {
        text_document_position_params: ask.position(text, offset),
        work_done_progress_params: Default::default(),
    };
    let version = ask.version;
    let mut hover = ask.request::<HoverRequest>(params).await.ok()?.ok()??;
    if !EditorPane::still_at(pane, path, version, cx) {
        return None;
    }
    hover.range = hover.range.map(|range| to_editor(text, range));
    Some(hover)
}

/// A hover's text as one Markdown document.
pub fn markdown(hover: &lsp_types::Hover) -> String {
    let marked = |m: &MarkedString| match m {
        MarkedString::String(text) => text.clone(),
        MarkedString::LanguageString(code) => {
            format!("```{}\n{}\n```", code.language, code.value)
        }
    };
    match &hover.contents {
        HoverContents::Scalar(m) => marked(m),
        HoverContents::Array(all) => all.iter().map(marked).collect::<Vec<_>>().join("\n\n"),
        HoverContents::Markup(markup) => markup.value.clone(),
    }
}

/// `markdown` with `language` named on every code block that names none, so the block is
/// highlighted. Elixir's and Erlang's documentation writes its examples as indented blocks,
/// which carry no language. An indented block under a list item is the item's own text and
/// stays as it is.
pub fn in_language(markdown: &str, language: &str) -> String {
    let indent = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let is_item = |line: &str| {
        let line = line.trim_start();
        let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
        ["* ", "- ", "+ "].iter().any(|mark| line.starts_with(mark))
            || (digits.len() < line.len() && digits.starts_with(". "))
    };
    let lines: Vec<&str> = markdown.lines().collect();
    let mut out: Vec<String> = Vec::new();
    let (mut fence, mut in_list, mut blank_before) = (None::<String>, false, true);
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        let trimmed = line.trim_start();
        if let Some(open) = &fence {
            if trimmed.starts_with(open.as_str())
                && trimmed.trim_end() == trimmed[..open.len()].to_string()
            {
                fence = None;
            }
            out.push(line.to_string());
        } else if indent(line) < 4 && (trimmed.starts_with("```") || trimmed.starts_with("~~~")) {
            let ticks: String = trimmed
                .chars()
                .take_while(|c| *c == '`' || *c == '~')
                .collect();
            let named = !trimmed[ticks.len()..].trim().is_empty();
            out.push(match named {
                true => line.to_string(),
                false => format!("{}{language}", line.trim_end()),
            });
            fence = Some(ticks);
        } else if indent(line) >= 4 && !trimmed.is_empty() && blank_before && !in_list {
            let mut end = at;
            for (next, line) in lines.iter().enumerate().skip(at) {
                match line.trim().is_empty() {
                    true => continue,
                    false if indent(line) >= 4 => end = next,
                    false => break,
                }
            }
            out.push(format!("```{language}"));
            out.extend(
                lines[at..=end]
                    .iter()
                    .map(|l| l.get(4..).unwrap_or("").to_string()),
            );
            out.push("```".to_string());
            at = end;
        } else {
            if !trimmed.is_empty() && indent(line) < 4 {
                in_list = is_item(line);
            }
            out.push(line.to_string());
        }
        blank_before = lines[at].trim().is_empty();
        at += 1;
    }
    out.join("\n")
}

/// The text a hover's range covers, when the server gave a range on one line: the name it
/// documented, which can be less than the dotted name around the cursor.
pub fn ranged(hover: &lsp_types::Hover, text: &str) -> Option<String> {
    let range = hover.range?;
    if range.start.line != range.end.line {
        return None;
    }
    let (from, to) = (range.start.character as usize, range.end.character as usize);
    let line = text.lines().nth(range.start.line as usize)?;
    let name: String = line
        .chars()
        .skip(from)
        .take(to.saturating_sub(from))
        .collect();
    (!name.trim().is_empty()).then_some(name)
}

/// Where the web has more on `name`: a search of the Elixir docs, or of the Erlang docs for
/// a name in an Erlang file.
pub fn online(name: &str, path: &Path) -> String {
    let erlang = matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("erl" | "hrl" | "escript")
    );
    let site = match erlang {
        true => "https://www.erlang.org/doc/search.html?q=",
        false => "https://hexdocs.pm/elixir/search.html?q=",
    };
    let query: String = name
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("{site}{query}")
}

/// The name around byte `offset` of `text`: letters, digits, `_`, `.`, `?`, `!`, `:` and
/// `@`, as an Elixir or Erlang name is written. Empty when the offset is on none.
pub fn word_at(text: &str, offset: usize) -> String {
    let part = |c: char| c.is_alphanumeric() || "_.?!:@".contains(c);
    let mut at = offset.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let before: usize = text[..at]
        .chars()
        .rev()
        .take_while(|c| part(*c))
        .map(char::len_utf8)
        .sum();
    let after: usize = text[at..]
        .chars()
        .take_while(|c| part(*c))
        .map(char::len_utf8)
        .sum();
    text[at - before..at + after]
        .trim_matches(|c| ".:".contains(c))
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_blocks_with_no_language_get_the_files_language() {
        let doc = "```elixir\nKernel.def(a)\n```\n\nText.\n\n    iex> 1 + 1\n    2\n\n    iex> 2\n\nMore.\n\n```\nbare\n```\n\n```text\nkept\n```";
        assert_eq!(
            in_language(doc, "elixir"),
            "```elixir\nKernel.def(a)\n```\n\nText.\n\n```elixir\niex> 1 + 1\n2\n\niex> 2\n```\n\nMore.\n\n```elixir\nbare\n```\n\n```text\nkept\n```"
        );
    }

    #[test]
    fn indented_text_under_a_list_item_is_not_code() {
        let doc = "  * `:a` - first\n    goes on\n\n    A second paragraph.\n\n  1. one\n\n    still one\n\nAfter.\n\n    code()";
        assert_eq!(
            in_language(doc, "erlang"),
            "  * `:a` - first\n    goes on\n\n    A second paragraph.\n\n  1. one\n\n    still one\n\nAfter.\n\n```erlang\ncode()\n```"
        );
        // Indented lines inside a fence are the fence's own.
        assert_eq!(
            in_language("```elixir\na\n\n    b\n```", "elixir"),
            "```elixir\na\n\n    b\n```"
        );
    }

    #[test]
    fn the_word_at_an_offset_is_the_whole_dotted_name() {
        let text = "  GenServer.start_link(__MODULE__, n)\n  empty?(x)";
        assert_eq!(word_at(text, 4), "GenServer.start_link");
        assert_eq!(word_at(text, 22), "GenServer.start_link");
        assert_eq!(word_at(text, 25), "__MODULE__");
        assert_eq!(word_at(text, 43), "empty?");
        assert_eq!(word_at(text, 0), "");
        assert_eq!(word_at("x = :ok.", 6), "ok");
        assert_eq!(word_at("é", 1), "é");
    }

    #[test]
    fn the_online_link_searches_the_docs_of_the_files_language() {
        assert_eq!(
            online("Enum.empty?", Path::new("lib/a.ex")),
            "https://hexdocs.pm/elixir/search.html?q=Enum.empty%3F"
        );
        assert_eq!(
            online("lists:map", Path::new("src/a.erl")),
            "https://www.erlang.org/doc/search.html?q=lists%3Amap"
        );
    }

    #[test]
    fn a_hovers_range_names_what_the_server_documented() {
        use lsp_types::{Position, Range};
        let hover = |range| lsp_types::Hover {
            contents: HoverContents::Scalar(MarkedString::String("doc".into())),
            range,
        };
        let text = "x\n  GenServer.start_link(a)";
        let range = Range::new(Position::new(1, 2), Position::new(1, 11));
        assert_eq!(
            ranged(&hover(Some(range)), text).as_deref(),
            Some("GenServer")
        );
        assert_eq!(ranged(&hover(None), text), None);
    }
}
