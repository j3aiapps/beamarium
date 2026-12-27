use beamarium_lsp::lsp_types::PublishDiagnosticsParams;
use beamarium_lsp::wire::{self, Decoder, Id, Message, WireError};
use serde_json::json;

fn frame(body: &str) -> Vec<u8> {
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

#[test]
fn wire_joins_a_frame_split_across_reads() {
    let bytes = frame(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#);
    let mut decoder = Decoder::default();
    for cut in [3, 20, bytes.len() - 1] {
        let mut d = Decoder::default();
        assert!(
            d.push(&bytes[..cut]).is_empty(),
            "nothing before the frame ends"
        );
        let msgs = d.push(&bytes[cut..]);
        assert_eq!(msgs.len(), 1, "cut at {cut}");
    }
    let msgs: Vec<_> = bytes.iter().flat_map(|b| decoder.push(&[*b])).collect();
    assert_eq!(
        msgs,
        [Ok(Message::Response {
            id: Id::Number(1),
            result: Ok(json!({"ok": true})),
        })]
    );
}

#[test]
fn wire_reads_two_messages_from_one_read() {
    let mut bytes = frame(
        r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///a.ex","diagnostics":[]}}"#,
    );
    bytes.extend(frame(
        r#"{"jsonrpc":"2.0","id":"x","method":"workspace/configuration","params":{"items":[{}]}}"#,
    ));
    let msgs = Decoder::default().push(&bytes);
    assert_eq!(msgs.len(), 2);
    let Ok(Message::Notification { method, params }) = msgs[0].clone() else {
        panic!("{:?}", msgs[0]);
    };
    assert_eq!(method, "textDocument/publishDiagnostics");
    let params: PublishDiagnosticsParams = wire::parse(params).unwrap();
    assert_eq!(params.uri.as_str(), "file:///a.ex");
    assert!(matches!(
        &msgs[1],
        Ok(Message::Request { id: Id::String(id), method, .. })
            if id == "x" && method == "workspace/configuration"
    ));
}

#[test]
fn wire_skips_a_malformed_body_and_keeps_going() {
    let mut bytes = frame("{not json");
    bytes.extend(frame("[1,2]"));
    bytes.extend(b"Content-Type: x\r\n\r\n");
    bytes.extend(frame(
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
    ));
    let msgs = Decoder::default().push(&bytes);
    assert!(matches!(msgs[0], Err(WireError::BadBody(_))));
    assert!(matches!(msgs[1], Err(WireError::BadBody(_))));
    assert!(matches!(msgs[2], Err(WireError::BadHeader(_))));
    assert!(
        matches!(&msgs[3], Ok(Message::Notification { method, .. }) if method == "initialized")
    );
    assert_eq!(msgs.len(), 4);
}

#[test]
fn wire_round_trips_what_it_encodes() {
    let sent = [
        Message::request(7, "initialize", json!({"processId": 1})),
        Message::notification("exit", json!(null)),
        Message::Response {
            id: Id::Number(3),
            result: Err(wire::ResponseError {
                code: -32601,
                message: "unknown".into(),
            }),
        },
    ];
    let bytes: Vec<u8> = sent.iter().flat_map(wire::encode).collect();
    let got: Vec<_> = Decoder::default()
        .push(&bytes)
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(got, sent);
}
