//! Language server clients. Each `LspClient` runs one server for one project and restarts
//! it when it exits. Only this crate sees the servers' JSON.

pub mod client;
pub mod position;
pub mod servers;
pub mod wire;

pub use client::{
    Answered, Config, Handle, Host, LspClient, Published, RequestError, Status, TextChange,
    file_path, file_uri,
};
pub use lsp_types;
pub use ropey::Rope;
pub use servers::{Binary, SERVERS, Server};
