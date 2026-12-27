//! JSON-RPC over `Content-Length` frames, the LSP base protocol. Only this crate sees raw
//! JSON: callers get messages here and typed values from `parse`.

use std::fmt;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// A frame larger than this is refused, so a corrupt length cannot exhaust memory.
pub const MAX_BODY: usize = 64 << 20;

/// A request or response id. Beamarium sends numbers; servers may send strings.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Id {
    Number(i64),
    String(String),
}

impl Id {
    fn to_json(&self) -> Value {
        match self {
            Id::Number(n) => json!(n),
            Id::String(s) => json!(s),
        }
    }

    fn from_json(value: &Value) -> Option<Id> {
        match value {
            Value::Number(n) => n.as_i64().map(Id::Number),
            Value::String(s) => Some(Id::String(s.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResponseError {
    pub code: i64,
    pub message: String,
}

impl fmt::Display for ResponseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request {
        id: Id,
        method: String,
        params: Value,
    },
    Response {
        id: Id,
        result: Result<Value, ResponseError>,
    },
    Notification {
        method: String,
        params: Value,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum WireError {
    /// The header block had no usable `Content-Length`. The frame is skipped.
    BadHeader(String),
    /// The body was not a JSON-RPC message. The frame is skipped.
    BadBody(String),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::BadHeader(e) => write!(f, "bad LSP header: {e}"),
            WireError::BadBody(e) => write!(f, "bad LSP body: {e}"),
        }
    }
}

impl Message {
    pub fn request(id: i64, method: &str, params: impl Serialize) -> Message {
        Message::Request {
            id: Id::Number(id),
            method: method.into(),
            params: to_value(params),
        }
    }

    pub fn notification(method: &str, params: impl Serialize) -> Message {
        Message::Notification {
            method: method.into(),
            params: to_value(params),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Message::Request { id, method, params } => {
                json!({"jsonrpc": "2.0", "id": id.to_json(), "method": method, "params": params})
            }
            Message::Response { id, result: Ok(v) } => {
                json!({"jsonrpc": "2.0", "id": id.to_json(), "result": v})
            }
            Message::Response { id, result: Err(e) } => json!({
                "jsonrpc": "2.0",
                "id": id.to_json(),
                "error": {"code": e.code, "message": e.message},
            }),
            Message::Notification { method, params } => {
                json!({"jsonrpc": "2.0", "method": method, "params": params})
            }
        }
    }

    fn from_json(value: Value) -> Result<Message, WireError> {
        let Value::Object(mut obj) = value else {
            return Err(WireError::BadBody("not a JSON object".into()));
        };
        let params = obj.remove("params").unwrap_or(Value::Null);
        let id = obj.get("id").and_then(Id::from_json);
        match (obj.remove("method"), id) {
            (Some(Value::String(method)), Some(id)) => Ok(Message::Request { id, method, params }),
            (Some(Value::String(method)), None) => Ok(Message::Notification { method, params }),
            (Some(_), _) => Err(WireError::BadBody("method is not a string".into())),
            (None, Some(id)) => {
                let result = match obj.remove("error") {
                    Some(error) => Err(ResponseError {
                        code: error["code"].as_i64().unwrap_or(0),
                        message: error["message"].as_str().unwrap_or_default().into(),
                    }),
                    None => Ok(obj.remove("result").unwrap_or(Value::Null)),
                };
                Ok(Message::Response { id, result })
            }
            (None, None) => Err(WireError::BadBody("neither a method nor an id".into())),
        }
    }
}

fn to_value(params: impl Serialize) -> Value {
    serde_json::to_value(params).expect("LSP params always serialize")
}

/// Parses a result or params value into its `lsp-types` type.
pub fn parse<T: DeserializeOwned>(value: Value) -> Result<T, WireError> {
    serde_json::from_value(value).map_err(|e| WireError::BadBody(e.to_string()))
}

pub fn encode(msg: &Message) -> Vec<u8> {
    let body = serde_json::to_vec(&msg.to_json()).expect("a JSON value always serializes");
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(&body);
    frame
}

/// Splits a byte stream into messages. Feed it whatever each read returns.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Result<Message, WireError>> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(end) = find(&self.buf, b"\r\n\r\n") {
            let header = String::from_utf8_lossy(&self.buf[..end]).into_owned();
            let length = header.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            });
            let Some(length) = length.filter(|&n| n <= MAX_BODY) else {
                self.buf.drain(..end + 4);
                out.push(Err(WireError::BadHeader(header)));
                continue;
            };
            let start = end + 4;
            if self.buf.len() < start + length {
                break;
            }
            let body: Vec<u8> = self.buf.drain(..start + length).skip(start).collect();
            out.push(
                serde_json::from_slice(&body)
                    .map_err(|e| WireError::BadBody(e.to_string()))
                    .and_then(Message::from_json),
            );
        }
        out
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
