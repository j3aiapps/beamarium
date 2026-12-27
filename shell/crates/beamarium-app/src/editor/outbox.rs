//! What each file's language server has yet to hear. The editor reports every edit; the
//! outbox turns them into server changes and hands them over as one change per version once
//! the editor has caught up with the store.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use beamarium_buffers::{Buffer, Observed, Rope, Version};
use beamarium_lsp::TextChange;

/// One edit as the editor reports it: bytes `start..old_end` became `start..new_end` of
/// `after`.
#[derive(Debug, Clone, Copy)]
pub struct Reported {
    pub start: usize,
    pub old_end: usize,
    pub new_end: usize,
}

/// A change ready for the server: the buffer's version, the edits since the last one, and
/// the text they make.
#[derive(Debug)]
pub struct Ready {
    pub version: Version,
    pub changes: Vec<TextChange>,
    pub text: Rope,
}

#[derive(Debug, Default)]
pub struct Outbox {
    unsent: BTreeMap<PathBuf, Vec<TextChange>>,
}

impl Outbox {
    /// Keeps what one reported edit means for the server. A resync replaces everything
    /// queued with the whole text.
    pub fn queue(&mut self, path: &Path, observed: Option<Observed>, edit: Reported, after: &Rope) {
        let unsent = self.unsent.entry(path.to_path_buf()).or_default();
        match observed {
            Some(Observed::Resynced(_)) => {
                unsent.clear();
                unsent.push(TextChange {
                    range: None,
                    text: after.to_string(),
                });
            }
            Some(Observed::Echo | Observed::Typed(_)) => {
                let range = edit.start..edit.old_end;
                let text = after
                    .try_slice(edit.start..edit.new_end)
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                if !range.is_empty() || !text.is_empty() {
                    unsent.push(TextChange {
                        range: Some(range),
                        text,
                    });
                }
            }
            None => {}
        }
    }

    /// The file's queued edits as one change, once the editor shows what the store holds.
    /// While the editor still trails the store, they wait for the rest of its edits.
    pub fn take(&mut self, path: &Path, buffer: Option<&Buffer>) -> Option<Ready> {
        let Some(buffer) = buffer else {
            self.unsent.remove(path);
            return None;
        };
        if buffer.awaiting_echo() {
            return None;
        }
        let changes = self.unsent.remove(path).filter(|c| !c.is_empty())?;
        Some(Ready {
            version: buffer.version(),
            changes,
            text: buffer.text().clone(),
        })
    }
}
