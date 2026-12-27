//! Format on save. A save waits up to [`FORMAT_LIMIT`] for the file's server to format the
//! text it is saving, then saves with or without the edits. A save without them says why.

use std::future::Future;

use beamarium_buffers::save::{self, FORMAT_LIMIT};
use beamarium_buffers::{Edit, Rope};
use beamarium_lsp::lsp_types::TextEdit;
use beamarium_lsp::{RequestError, position};

/// Why a save went ahead without formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skipped {
    /// No server was ready to ask.
    Restarting,
    /// The server did not answer within [`FORMAT_LIMIT`].
    Slow,
    /// The text changed before the server answered.
    Moved,
    /// The server answered with an error, or with edits that do not fit the text.
    Refused,
}

impl Skipped {
    /// What the editor shows after such a save, naming the server, such as `Expert`.
    pub fn notice(&self, server: &str) -> String {
        let why = match self {
            Skipped::Restarting => format!("{server} is restarting"),
            Skipped::Slow => format!(
                "{server} did not answer in {} s",
                FORMAT_LIMIT.as_secs_f32()
            ),
            Skipped::Moved => "the file changed while it was being formatted".to_string(),
            Skipped::Refused => format!("{server} could not format it"),
        };
        format!("Saved without formatting: {why}")
    }
}

type Answer =
    Result<Result<Option<Vec<TextEdit>>, RequestError>, futures::channel::oneshot::Canceled>;

/// The edits that format `text`, from the server's `answer`, or why there are none.
/// `limit` fires after [`FORMAT_LIMIT`].
pub async fn settle(
    text: &Rope,
    answer: impl Future<Output = Answer>,
    limit: impl Future<Output = ()>,
) -> Result<Vec<Edit>, Skipped> {
    let edits = match save::within(answer, limit).await {
        None => return Err(Skipped::Slow),
        Some(Err(_)) | Some(Ok(Err(RequestError::Restarting))) => {
            return Err(Skipped::Restarting);
        }
        Some(Ok(Err(RequestError::Stale))) => return Err(Skipped::Moved),
        Some(Ok(Err(RequestError::Failed(_)))) => return Err(Skipped::Refused),
        Some(Ok(Ok(edits))) => edits.unwrap_or_default(),
    };
    to_bytes(text, &edits).ok_or(Skipped::Refused)
}

/// Byte edits of `text`, or `None` when any position lies outside it, since such edits were
/// made for some other text.
pub fn to_bytes(text: &Rope, edits: &[TextEdit]) -> Option<Vec<Edit>> {
    edits
        .iter()
        .map(|e| {
            Some(Edit {
                range: position::from_lsp_exact(text, e.range.start)?
                    ..position::from_lsp_exact(text, e.range.end)?,
                text: e.new_text.clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use beamarium_lsp::lsp_types::{Position, Range};
    use futures::executor::block_on;
    use futures::future::{pending, ready};

    fn edit(from: (u32, u32), to: (u32, u32), text: &str) -> TextEdit {
        TextEdit {
            range: Range::new(Position::new(from.0, from.1), Position::new(to.0, to.1)),
            new_text: text.into(),
        }
    }

    #[test]
    fn a_save_says_why_it_skipped_formatting() {
        let text = Rope::from_str("a\n");
        let restarting = block_on(settle(
            &text,
            ready(Ok(Err(RequestError::Restarting))),
            pending(),
        ));
        assert_eq!(restarting, Err(Skipped::Restarting));
        assert_eq!(
            Skipped::Restarting.notice("Expert"),
            "Saved without formatting: Expert is restarting"
        );
        let slow = block_on(settle(&text, pending(), ready(())));
        assert_eq!(slow, Err(Skipped::Slow));
        assert_eq!(
            Skipped::Slow.notice("Expert"),
            "Saved without formatting: Expert did not answer in 2 s"
        );
        let moved = block_on(settle(
            &text,
            ready(Ok(Err(RequestError::Stale))),
            pending(),
        ));
        assert_eq!(moved, Err(Skipped::Moved));
    }

    #[test]
    fn edits_made_for_another_text_are_refused_not_clamped() {
        let text = Rope::from_str("defmodule A do\nend\n");
        let fits = vec![edit((1, 0), (1, 3), "end")];
        assert_eq!(
            block_on(settle(&text, ready(Ok(Ok(Some(fits)))), pending())),
            Ok(vec![Edit {
                range: 15..18,
                text: "end".into()
            }])
        );
        let longer = vec![edit((1, 0), (9, 0), "")];
        assert_eq!(
            block_on(settle(&text, ready(Ok(Ok(Some(longer)))), pending())),
            Err(Skipped::Refused),
            "an edit past the end would delete the rest of the file if clamped"
        );
    }
}
