//! The text of every open file, and the one set of rules for who may change it.
//!
//! [`BufferStore`] holds each buffer's text, version, and recent edit deltas. Every change
//! goes through [`BufferStore::edit`], which checks the edit's origin against the conflict
//! rule. [`save`] writes a buffer atomically, [`disk`] decides what an outside change to a
//! file means for its buffer, and [`lsp_edits`] carries accepted edits into the editor.

pub mod disk;
pub mod lsp_edits;
pub mod save;
mod store;

pub use ropey::Rope;
pub use store::{
    Applied, Buffer, BufferStore, Change, Conflict, DELTA_LIMIT, Delta, DiskOutcome, Edit,
    EditError, Observed, Origin, Version,
};
