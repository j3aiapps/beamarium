//! A language server for tests. It appends every message it receives to `$FAKE_LSP_LOG`, one
//! JSON object per line. `FAKE_LSP_MODE` changes how it answers:
//!
//! - `fail-init` refuses `initialize`.
//! - `hang-init` never answers `initialize`.
//! - `deaf` answers `initialize`, then stops reading its input for 30 s and exits.
//! - `diagnose` publishes one diagnostic, at line 0 columns 3 to 4, for each `didChange`.
//! - `diagnose-first` does the same, but names the version the document was opened at.
//! - `diagnose-unversioned` does the same, but names no version.
//! - `slow-hover` takes 300 ms to answer a hover on line 1.
//! - `build` begins a `Building fake` progress once initialized and ends it on the first
//!   `didChange`.
//!
//! It takes ranged changes, and answers hover with the version it last saw.

use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};

use beamarium_lsp::wire::{Decoder, Message, ResponseError};
use serde_json::json;

fn main() {
    let log_path = std::env::var("FAKE_LSP_LOG").expect("FAKE_LSP_LOG is set");
    let mode = std::env::var("FAKE_LSP_MODE").unwrap_or_default();
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .expect("open the log");
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut decoder = Decoder::default();
    let mut buf = [0; 8192];
    let mut version = json!(null);
    let mut opened = json!(null);
    let mut send = |msg: Message| {
        stdout
            .write_all(&beamarium_lsp::wire::encode(&msg))
            .unwrap();
        stdout.flush().unwrap();
    };
    loop {
        let n = stdin.read(&mut buf).expect("read stdin");
        if n == 0 {
            return;
        }
        for msg in decoder.push(&buf[..n]) {
            let msg = msg.expect("the client sends valid frames");
            let (id, method, params) = match &msg {
                Message::Request { id, method, params } => (Some(id.clone()), method, params),
                Message::Notification { method, params } => (None, method, params),
                Message::Response { .. } => continue,
            };
            writeln!(
                log,
                "{}",
                json!({"pid": std::process::id(), "method": method, "params": params})
            )
            .unwrap();
            let result = match method.as_str() {
                "initialize" if mode == "hang-init" => continue,
                "initialize" if mode == "fail-init" => Err(ResponseError {
                    code: -32603,
                    message: "fake refuses".into(),
                }),
                "initialize" => Ok(json!({
                    "capabilities": {"hoverProvider": true, "textDocumentSync": 2}
                })),
                "textDocument/hover" => {
                    if mode == "slow-hover" && params["position"]["line"] == 1 {
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                    Ok(json!({"contents": format!("fake hover at {version}")}))
                }
                "initialized" if mode == "build" => {
                    send(Message::request(
                        1,
                        "window/workDoneProgress/create",
                        json!({"token": "build"}),
                    ));
                    send(Message::notification(
                        "$/progress",
                        json!({"token": "build", "value": {"kind": "begin", "title": "Building fake"}}),
                    ));
                    continue;
                }
                "textDocument/didOpen" | "textDocument/didChange" => {
                    version = params["textDocument"]["version"].clone();
                    if method == "textDocument/didOpen" {
                        opened = version.clone();
                    }
                    if method == "textDocument/didChange" && mode == "build" && version == 2 {
                        send(Message::notification(
                            "$/progress",
                            json!({"token": "build", "value": {"kind": "end"}}),
                        ));
                    }
                    let named = match mode.as_str() {
                        "diagnose" => Some(version.clone()),
                        "diagnose-first" => Some(opened.clone()),
                        "diagnose-unversioned" => Some(json!(null)),
                        _ => None,
                    };
                    if let Some(named) = named.filter(|_| method == "textDocument/didChange") {
                        send(Message::notification(
                            "textDocument/publishDiagnostics",
                            json!({
                                "uri": params["textDocument"]["uri"],
                                "version": named,
                                "diagnostics": [{
                                    "range": {
                                        "start": {"line": 0, "character": 3},
                                        "end": {"line": 0, "character": 4}
                                    },
                                    "message": "fake error"
                                }]
                            }),
                        ));
                    }
                    continue;
                }
                "exit" => return,
                _ => Ok(json!(null)),
            };
            if let Some(id) = id {
                send(Message::Response { id, result });
            }
            if method == "initialize" && mode == "deaf" {
                std::thread::sleep(std::time::Duration::from_secs(30));
                return;
            }
        }
    }
}
