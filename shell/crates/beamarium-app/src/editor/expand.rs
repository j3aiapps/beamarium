//! What an Erlang macro call becomes, asked of ELP, which knows the file's definitions and
//! the headers it includes.

use std::path::Path;

use beamarium_lsp::lsp_types::{self, TextDocumentPositionParams};
use gpui::{AsyncApp, WeakEntity};
use gpui_component::input::Rope;
use serde::{Deserialize, Serialize};

use super::EditorPane;

/// ELP's own request, which is not part of the protocol.
enum ExpandMacro {}

impl lsp_types::request::Request for ExpandMacro {
    type Params = TextDocumentPositionParams;
    type Result = Option<Expanded>;
    const METHOD: &'static str = "elp/expandMacro";
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Expanded {
    pub name: String,
    pub expansion: String,
}

/// The expansion of the macro call at `offset` in `path`. Nothing when the cursor is on no
/// macro call, while the server restarts, or when the server is not ELP.
pub async fn at(
    pane: &WeakEntity<EditorPane>,
    path: &Path,
    text: &Rope,
    offset: usize,
    cx: &mut AsyncApp,
) -> Option<Expanded> {
    let ask = EditorPane::ask(pane, path, text, cx)?;
    let params = ask.position(text, offset);
    ask.request::<ExpandMacro>(params).await.ok()?.ok()?
}
