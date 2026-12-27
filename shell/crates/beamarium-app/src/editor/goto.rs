//! Go to definition. The server's target opens through the pane, so a file in another tab or
//! not yet open goes through the one buffer store.

use std::path::PathBuf;
use std::rc::Rc;

use beamarium_lsp::file_path;
use beamarium_lsp::lsp_types::request::GotoDefinition;
use beamarium_lsp::lsp_types::{GotoDefinitionParams, GotoDefinitionResponse, LocationLink};
use gpui::{App, Task, WeakEntity, Window};
use gpui_component::input::{DefinitionProvider, Rope, ShowDocumentHandler};

use super::{EditorPane, to_editor};

pub struct Definition {
    pub pane: WeakEntity<EditorPane>,
    pub path: PathBuf,
}

impl DefinitionProvider for Definition {
    /// The target ranges stay in the server's columns: [`show_document`] reads them against
    /// the target file's own text.
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<LocationLink>>> {
        let (pane, path, text) = (self.pane.clone(), self.path.clone(), text.clone());
        cx.spawn(async move |cx| {
            let Some(ask) = EditorPane::ask(&pane, &path, &text, cx) else {
                return Ok(vec![]);
            };
            let params = GotoDefinitionParams {
                text_document_position_params: ask.position(&text, offset),
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
            };
            let version = ask.version;
            let Ok(Ok(Some(response))) = ask.request::<GotoDefinition>(params).await else {
                return Ok(vec![]);
            };
            if !EditorPane::still_at(&pane, &path, version, cx) {
                return Ok(vec![]);
            }
            let links = match response {
                GotoDefinitionResponse::Scalar(location) => vec![location],
                GotoDefinitionResponse::Array(locations) => locations,
                GotoDefinitionResponse::Link(links) => {
                    return Ok(links
                        .into_iter()
                        .map(|mut link| {
                            link.origin_selection_range =
                                link.origin_selection_range.map(|r| to_editor(&text, r));
                            link
                        })
                        .collect());
                }
            };
            Ok(links
                .into_iter()
                .map(|location| LocationLink {
                    origin_selection_range: None,
                    target_uri: location.uri,
                    target_range: location.range,
                    target_selection_range: location.range,
                })
                .collect())
        })
    }
}

/// Opens a definition's file through the pane and puts the cursor on it. Deferred, because
/// the editor asking may be the one that shows the target.
pub fn show_document(pane: WeakEntity<EditorPane>) -> ShowDocumentHandler {
    Rc::new(move |params, window, cx| {
        let Some(path) = file_path(&params.uri) else {
            return false;
        };
        let at = params.selection.map(|s| s.start).unwrap_or_default();
        let pane = pane.clone();
        window.defer(cx, move |window, cx| {
            let _ = pane.update(cx, |pane, cx| pane.reveal(path, at, window, cx));
        });
        true
    })
}
