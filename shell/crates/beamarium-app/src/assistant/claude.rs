//! How the user's own Claude Code takes and gives JSON lines.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::session::{ABOUT, Event, Heard, LOOKS, Launch, Model, NODE_TOOL, Protocol};
use beamarium_app::preferences::DEFAULT_MODEL;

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
        // The answer to `initialize`.
        Some("control_response") => {
            let models = message["response"]["response"]["models"].as_array();
            let models = models.map(|all| all.iter().filter_map(model).collect());
            models.map(Event::Models).into_iter().collect()
        }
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

fn model(model: &Value) -> Option<Model> {
    let id = model["value"].as_str()?;
    let name = model["displayName"].as_str().unwrap_or(id);
    // The default one has the model it stands for before the dot of its description.
    let stands_for = model["description"]
        .as_str()
        .and_then(|d| d.split_once(" · "));
    Some(Model {
        id: id.into(),
        name: match stands_for.filter(|_| id == DEFAULT_MODEL) {
            Some((stands_for, _)) => format!("Default ({stands_for})"),
            None => name.into(),
        },
        more: model["overflow"] == true,
    })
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

/// What the user's own settings say about signing in: commands that fetch a key, and
/// variables, which can name a key, a cloud provider or a proxy.
#[derive(Debug, Default, PartialEq)]
pub struct Account {
    pub helpers: serde_json::Map<String, Value>,
    pub env: BTreeMap<String, String>,
}

const HELPERS: &[&str] = &[
    "apiKeyHelper",
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
];

/// `args` leaves the user's settings out, which would also leave out the ways to sign in
/// that are set there. So those, and nothing else, are read here and passed on.
pub fn account() -> Account {
    let folder = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let folder = folder.or_else(|| Some(std::env::home_dir()?.join(".claude")));
    let text = folder.and_then(|dir| std::fs::read_to_string(dir.join("settings.json")).ok());
    account_in(&text.unwrap_or_default())
}

fn account_in(settings: &str) -> Account {
    let settings: Value = serde_json::from_str(settings).unwrap_or_default();
    let helpers = HELPERS
        .iter()
        .filter(|key| settings[**key].is_string())
        .map(|key| (key.to_string(), settings[*key].clone()))
        .collect();
    // A PATH there would hide the project's toolchain.
    let env = settings["env"].as_object().into_iter().flatten();
    let env = env.filter(|(name, _)| *name != "PATH");
    let env = env
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
        .collect();
    Account { helpers, env }
}

/// Writes the commands where `--settings` reads them. They can hold a key, which the
/// arguments of a program would show to everyone on this Mac.
pub fn write_helpers(account: &Account, file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    if account.helpers.is_empty() {
        return Ok(());
    }
    let mut open = std::fs::OpenOptions::new();
    let mut file = open.write(true).create_new(true).mode(0o600).open(file)?;
    file.write_all(json!(account.helpers).to_string().as_bytes())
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
    if let Some(model) = &launch.model {
        args.push(format!("--model={model}").into());
    }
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

    fn model(&mut self, id: Option<String>) -> Vec<Value> {
        let id = id.unwrap_or(DEFAULT_MODEL.into());
        self.control(json!({"subtype": "set_model", "model": id}))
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
    fn the_first_answer_tells_the_models() {
        let line = json!({"type": "control_response", "response": {"response": {"models": [
            {"value": "default", "displayName": "Default (recommended)",
             "description": "Opus 5.5 · For complex work"},
            {"value": "haiku", "displayName": "Haiku 5.5", "description": "Fast · Small"},
            {"value": "old-1", "displayName": "Old 1", "overflow": true},
        ]}}});
        let model = |id: &str, name: &str, more| Model {
            id: id.into(),
            name: name.into(),
            more,
        };
        let models = vec![
            model("default", "Default (Opus 5.5)", false),
            model("haiku", "Haiku 5.5", false),
            model("old-1", "Old 1", true),
        ];
        assert_eq!(parse(&line.to_string()), [Event::Models(models)]);
        // Such as the one to `set_model`.
        let other = json!({"type": "control_response", "response": {"response": {"model": "x"}}});
        assert_eq!(parse(&other.to_string()), []);
    }

    #[test]
    fn a_model_is_named_at_the_start_or_later() {
        let dir = tempfile::tempdir().unwrap();
        let mut launch = launch(Engine::Claude, "claude".into(), dir.path());
        let named = |launch: &Launch| args(launch).contains(&"--model=haiku".into());
        assert!(!named(&launch));
        launch.model = Some("haiku".into());
        assert!(named(&launch));
        let asks = |id: Option<&str>| {
            let sent = Claude::default().model(id.map(Into::into));
            sent[0]["request"].clone()
        };
        assert_eq!(
            asks(Some("haiku")),
            json!({"subtype": "set_model", "model": "haiku"})
        );
        assert_eq!(
            asks(None),
            json!({"subtype": "set_model", "model": "default"})
        );
    }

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
    fn only_the_sign_in_is_taken_from_the_users_settings() {
        let settings = json!({
            "apiKeyHelper": "~/bin/key",
            "env": {"CLAUDE_CODE_USE_BEDROCK": "1", "PATH": "/x"},
            "permissions": {"allow": ["Bash(*)"], "defaultMode": "bypassPermissions"},
            "hooks": {"PreToolUse": []},
            "enabledPlugins": {"x": true},
        });
        let account = account_in(&settings.to_string());
        assert_eq!(json!(account.helpers), json!({"apiKeyHelper": "~/bin/key"}));
        assert_eq!(json!(account.env), json!({"CLAUDE_CODE_USE_BEDROCK": "1"}));
        assert_eq!(account_in("{ nope"), Account::default());
    }

    #[test]
    fn the_helpers_file_is_the_users_alone_and_goes_when_there_are_none() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("claude.json");
        let account = account_in(r#"{"apiKeyHelper": "key"}"#);
        write_helpers(&account, &file).unwrap();
        write_helpers(&account, &file).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        write_helpers(&Account::default(), &file).unwrap();
        assert!(!file.exists());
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
