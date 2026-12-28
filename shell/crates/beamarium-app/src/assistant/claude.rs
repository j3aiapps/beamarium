//! How the user's own Claude Code takes and gives JSON lines.

use std::ffi::OsString;

use serde_json::{Value, json};

use super::session::{ABOUT, Event, Heard, LOOKS, Launch, NODE_TOOL, Protocol};

/// The built-in tools the assistant has. It has none that schedule, publish, or start
/// other agents.
const TOOLS: &str = "Read,Edit,Write,Bash,Skill,WebFetch,WebSearch,ToolSearch";

/// The events one line of output holds. A kind this version does not know holds none.
fn parse(line: &str) -> Vec<Event> {
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    match message["type"].as_str() {
        Some("stream_event") => match message["event"]["delta"]["text"].as_str() {
            Some(delta) => vec![Event::Delta(delta.to_string())],
            None => Vec::new(),
        },
        Some("assistant") => blocks(&message)
            .filter_map(|block| match block["type"].as_str()? {
                "text" => Some(Event::Text(text(&block["text"]))),
                "tool_use" => Some(Event::Tool {
                    id: text(&block["id"]),
                    name: text(&block["name"]),
                    input: block["input"].clone(),
                }),
                _ => None,
            })
            .collect(),
        Some("user") => blocks(&message)
            .filter(|block| block["type"] == "tool_result")
            .map(|block| Event::ToolDone {
                id: text(&block["tool_use_id"]),
                error: (block["is_error"] == true).then(|| result_text(&block["content"])),
            })
            .collect(),
        Some("control_request") if message["request"]["subtype"] == "can_use_tool" => {
            let request = &message["request"];
            vec![Event::Ask {
                request: text(&message["request_id"]),
                id: text(&request["tool_use_id"]),
                name: text(&request["tool_name"]),
                input: request["input"].clone(),
            }]
        }
        Some("control_cancel_request") => vec![Event::AskOver {
            request: text(&message["request_id"]),
        }],
        Some("result") => vec![Event::Done {
            error: (message["is_error"] == true).then(|| {
                let said = text(&message["result"]);
                match said.is_empty() {
                    true => text(&message["errors"][0]),
                    false => said,
                }
            }),
        }],
        _ => Vec::new(),
    }
}

fn blocks(message: &Value) -> impl Iterator<Item = &Value> {
    message["message"]["content"]
        .as_array()
        .into_iter()
        .flatten()
}

/// A tool's answer is text, or a list of blocks of it.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => {
            let texts: Vec<_> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
            texts.join("\n")
        }
        _ => String::new(),
    }
}

/// `--setting-sources` is empty because a project's settings, which come with any
/// repository the user opens, could allow tools or run hooks without a question.
pub fn args(launch: &Launch) -> Vec<OsString> {
    let servers = json!({"mcpServers": {"beamarium": {
        "command": launch.bridge,
        "args": ["--tools", launch.tools],
    }}});
    let looks: Vec<_> = LOOKS.iter().map(|t| format!("{NODE_TOOL}{t}")).collect();
    let mut args: Vec<OsString> = [
        "-p",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--include-partial-messages",
        "--verbose",
        "--permission-mode=default",
        "--permission-prompt-tool=stdio",
        "--setting-sources=",
        "--strict-mcp-config",
    ]
    .map(OsString::from)
    .to_vec();
    args.push(format!("--mcp-config={servers}").into());
    args.push(format!("--tools={TOOLS}").into());
    args.push(format!("--allowedTools={}", looks.join(",")).into());
    args.push(format!("--append-system-prompt={ABOUT}").into());
    if let Some(skills) = &launch.skills {
        args.push("--plugin-dir".into());
        args.push(skills.into());
    }
    args
}

#[derive(Default)]
pub struct Claude {
    asked: u64,
}

impl Claude {
    fn control(&mut self, request: Value) -> Vec<Value> {
        self.asked += 1;
        let id = format!("beamarium-{}", self.asked);
        vec![json!({"type": "control_request", "request_id": id, "request": request})]
    }
}

impl Protocol for Claude {
    fn open(&mut self) -> Vec<Value> {
        self.control(json!({"subtype": "initialize", "hooks": null}))
    }

    fn hear(&mut self, line: &str) -> Heard {
        Heard {
            events: parse(line),
            replies: Vec::new(),
        }
    }

    fn say(&mut self, text: &str) -> Vec<Value> {
        vec![json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
        })]
    }

    fn interrupt(&mut self) -> Vec<Value> {
        self.control(json!({"subtype": "interrupt"}))
    }

    fn answer(&mut self, request: &str, input: &Value, allow: bool) -> Vec<Value> {
        let response = match allow {
            true => json!({"behavior": "allow", "updatedInput": input}),
            false => json!({"behavior": "deny", "message": "The user denied this."}),
        };
        vec![json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request, "response": response},
        })]
    }
}

#[cfg(test)]
mod tests {
    use super::super::session::tests::launch;
    use super::*;
    use beamarium_app::preferences::Engine;
    use std::path::Path;

    #[test]
    fn output_lines_become_events() {
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#;
        assert_eq!(parse(delta), [Event::Delta("Hel".into())]);
        let both = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":""},{"type":"text","text":"Hello"},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/a"}}]}}"#;
        assert_eq!(
            parse(both),
            [
                Event::Text("Hello".into()),
                Event::Tool {
                    id: "t1".into(),
                    name: "Read".into(),
                    input: json!({"file_path": "/a"}),
                }
            ]
        );
        let ask = r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"t2"}}"#;
        assert_eq!(
            parse(ask),
            [Event::Ask {
                request: "r1".into(),
                id: "t2".into(),
                name: "Bash".into(),
                input: json!({"command": "ls"}),
            }]
        );
        let failed = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":[{"type":"text","text":"no"}]}]}}"#;
        assert_eq!(
            parse(failed),
            [Event::ToolDone {
                id: "t2".into(),
                error: Some("no".into())
            }]
        );
        assert_eq!(
            parse(r#"{"type":"result","is_error":false,"result":"x"}"#),
            [Event::Done { error: None }]
        );
        assert!(parse("not json").is_empty());
        assert!(parse(r#"{"type":"something_new"}"#).is_empty());
    }

    #[test]
    fn nothing_that_acts_is_allowed_without_a_question() {
        let args = args(&launch(Engine::Claude, "claude".into(), Path::new("/")));
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        for needed in [
            "--permission-mode=default",
            "--permission-prompt-tool=stdio",
            "--setting-sources=",
            "--strict-mcp-config",
        ] {
            assert!(args.contains(&needed), "{needed}");
        }
        let allowed = args
            .iter()
            .find(|a| a.starts_with("--allowedTools="))
            .unwrap();
        for acts in ["evaluate", "trace_function", "Bash", "Edit", "Write", "Web"] {
            assert!(!allowed.contains(acts), "{acts}");
        }
    }
}
