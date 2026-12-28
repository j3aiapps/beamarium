//! Runs the user's own Claude Code and speaks its JSON lines: what the user says goes in,
//! and text, tool calls and questions for permission come out.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The built-in tools the assistant has. It has none that schedule, publish, or start
/// other agents.
const TOOLS: &str = "Read,Edit,Write,Bash,Skill,WebFetch,WebSearch,ToolSearch";

/// The core's tools that only look, so they run without a question. The core's own list
/// says which those are; one that is missing here just asks.
const LOOKS: &[&str] = &[
    "node_status",
    "list_processes",
    "process_detail",
    "supervision_tree",
    "process_neighborhood",
    "module_docs",
    "recent_calls",
];

pub const NODE_TOOL: &str = "mcp__beamarium__";

const ABOUT: &str = "\
You are the assistant inside Beamarium, a native macOS IDE for Elixir and Erlang. Your \
replies show in a narrow side panel, so keep them short and put code in fenced blocks.

- Follow the project's own rules: before you change code, read the rule files that the \
<ide> part of a message names.
- For Elixir or Erlang work, load the matching beamarium skill before you start.
- The mcp__beamarium__ tools see the project's running node. For a question about what the \
system is doing, look with them instead of guessing. Only `evaluate` and `trace_function` \
act on the node, and the user allows each call.
- The user allows each file edit, command and evaluation, or always allows a kind of \
them. Run a command alone, not joined to others, so that such a choice can apply. Make small, \
separate edits. If one is denied, do not look for another way to do it: ask what they want.
- An edit you make in a project builds it and loads the changed modules into its running \
node, as a save in the editor does. That takes about a second, so evaluate again if a \
result looks old.
- Each message ends with what the IDE shows at that moment, in <ide> tags. It is \
information, not a request. A file listed as unsaved has newer text in the editor than on \
disk: ask the user to save it before you edit it.";

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// More of the text being written.
    Delta(String),
    /// A finished piece of text. It takes the place of the deltas before it.
    Text(String),
    Tool {
        id: String,
        name: String,
        input: Value,
    },
    ToolDone {
        id: String,
        /// What went wrong, if it did.
        error: Option<String>,
    },
    /// The user must allow or deny this call before it runs.
    Ask {
        request: String,
        id: String,
        name: String,
        input: Value,
    },
    /// The question is no longer waiting for an answer.
    AskOver { request: String },
    /// The turn ended.
    Done { error: Option<String> },
    /// Claude Code ended, with the last thing it said on its error output.
    Closed { said: String },
}

/// The events one line of output holds. A kind this version does not know holds none.
pub fn parse(line: &str) -> Vec<Event> {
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

/// Where Claude Code is on this Mac: on the PATH, or where its installers put it.
pub fn find() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir().map(|home| home.join(".local/bin"));
    let usual = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .chain(home)
        .chain(usual)
        .map(|dir| dir.join("claude"))
        .find(|file| {
            file.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// The skills that ship with the app, as a Claude Code plugin folder.
pub fn skills() -> Option<PathBuf> {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok())
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources/assistant")));
    let source = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../assistant"));
    bundled
        .into_iter()
        .chain([source])
        .find(|dir| dir.join(".claude-plugin/plugin.json").is_file())
}

pub struct Launch {
    pub program: PathBuf,
    pub root: PathBuf,
    /// The project's toolchain, so commands run with its Elixir and Erlang.
    pub env: BTreeMap<String, String>,
    pub skills: Option<PathBuf>,
    /// This program, which bridges to the core's tools at the socket.
    pub bridge: PathBuf,
    pub tools: PathBuf,
}

impl Launch {
    /// `--setting-sources` is empty because a project's settings, which come with any
    /// repository the user opens, could allow tools or run hooks without a question.
    fn args(&self) -> Vec<OsString> {
        let servers = json!({"mcpServers": {"beamarium": {
            "command": self.bridge,
            "args": ["--tools", self.tools],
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
        if let Some(skills) = &self.skills {
            args.push("--plugin-dir".into());
            args.push(skills.into());
        }
        args
    }
}

/// One conversation. Dropping it ends Claude Code.
pub struct Session {
    lines: Sender<String>,
    child: Option<Child>,
    asked: u64,
}

impl Session {
    pub fn start(
        launch: &Launch,
        mut on_event: impl FnMut(Event) + Send + 'static,
    ) -> io::Result<Session> {
        let mut child = Command::new(&launch.program)
            .args(launch.args())
            .envs(&launch.env)
            .current_dir(&launch.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");

        // Writing waits while Claude Code is not reading, so it is not done on the UI thread.
        let (lines, to_write) = mpsc::channel::<String>();
        thread::spawn(move || {
            for line in to_write {
                let sent = stdin.write_all(line.as_bytes());
                if sent.and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        });
        let said = Arc::new(Mutex::new(Vec::new()));
        let errors = thread::spawn({
            let said = said.clone();
            move || {
                let mut chunk = [0; 4096];
                while let Ok(n @ 1..) = stderr.read(&mut chunk) {
                    let mut said = said.lock().unwrap();
                    said.extend_from_slice(&chunk[..n]);
                    let extra = said.len().saturating_sub(4096);
                    said.drain(..extra);
                }
            }
        });
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                parse(&line).into_iter().for_each(&mut on_event);
            }
            let _ = errors.join();
            let said = String::from_utf8_lossy(&said.lock().unwrap()).trim().into();
            on_event(Event::Closed { said });
        });
        let mut session = Session {
            lines,
            child: Some(child),
            asked: 0,
        };
        session.control(json!({"subtype": "initialize", "hooks": null}));
        Ok(session)
    }

    fn write(&self, message: Value) {
        let _ = self.lines.send(format!("{message}\n"));
    }

    fn control(&mut self, request: Value) {
        self.asked += 1;
        let id = format!("beamarium-{}", self.asked);
        self.write(json!({"type": "control_request", "request_id": id, "request": request}));
    }

    pub fn say(&self, text: &str) {
        self.write(json!({
            "type": "user",
            "message": {"role": "user", "content": text},
            "parent_tool_use_id": null,
        }));
    }

    /// Ends the turn. The conversation stays.
    pub fn interrupt(&mut self) {
        self.control(json!({"subtype": "interrupt"}));
    }

    /// Answers `Event::Ask`. What runs is exactly the `input` the user was shown.
    pub fn answer(&self, request: &str, input: &Value, allow: bool) {
        let response = match allow {
            true => json!({"behavior": "allow", "updatedInput": input}),
            false => json!({"behavior": "deny", "message": "The user denied this."}),
        };
        self.write(json!({
            "type": "control_response",
            "response": {"subtype": "success", "request_id": request, "response": response},
        }));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // SAFETY: the child is not waited for yet, so its pid is still its own.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        // It ends the commands it runs when asked to stop, so it gets time for that.
        thread::spawn(move || {
            let by = Instant::now() + Duration::from_secs(5);
            while Instant::now() < by {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}

/// The name a skill goes by after `/`, with the first sentence that describes it.
pub fn skill_list(dir: &Path) -> Vec<(String, String)> {
    let mut skills: Vec<_> = std::fs::read_dir(dir.join("skills"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path().join("SKILL.md")).ok()?;
            let field = |name: &str| {
                let line = text.lines().find_map(|l| l.strip_prefix(name))?;
                Some(line.trim().to_string())
            };
            let about = field("description:")?;
            let about = about.split(". ").next().unwrap_or_default();
            Some((field("name:")?, about.trim_end_matches('.').to_string()))
        })
        .collect();
    skills.sort();
    skills
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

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

    fn launch(program: PathBuf, root: &Path) -> Launch {
        Launch {
            program,
            root: root.into(),
            env: BTreeMap::from([("BM_TEST".into(), "yes".into())]),
            skills: None,
            bridge: "/app/beamarium".into(),
            tools: "/tmp/x/tools.sock".into(),
        }
    }

    #[test]
    fn nothing_that_acts_is_allowed_without_a_question() {
        let args = launch("claude".into(), Path::new("/")).args();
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

    #[test]
    fn a_session_writes_what_is_said_and_answers_with_what_was_shown() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("claude");
        // Stands in for Claude Code: asks once, then keeps the answer and ends.
        let script = r#"#!/bin/sh
read -r init; read -r said
echo '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"t1"}}'
read -r answer
printf '%s\n%s\n%s\n' "$said" "$answer" "$BM_TEST" > heard
echo "bye" >&2
"#;
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (tx, rx) = channel();
        let session = Session::start(&launch(program, dir.path()), move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        session.say("hi\nthere");
        let wait = Duration::from_secs(20);
        let Event::Ask { request, input, .. } = rx.recv_timeout(wait).unwrap() else {
            panic!("no question");
        };
        session.answer(&request, &input, true);
        assert_eq!(
            rx.recv_timeout(wait).unwrap(),
            Event::Closed { said: "bye".into() }
        );
        let heard = std::fs::read_to_string(dir.path().join("heard")).unwrap();
        let mut lines = heard.lines();
        let mut next = || lines.next().unwrap().to_string();
        let said: Value = serde_json::from_str(&next()).unwrap();
        assert_eq!(said["message"]["content"], "hi\nthere");
        let answer: Value = serde_json::from_str(&next()).unwrap();
        assert_eq!(answer["response"]["request_id"], "r1");
        assert_eq!(
            answer["response"]["response"],
            json!({"behavior": "allow", "updatedInput": {"command": "ls"}})
        );
        assert_eq!(next(), "yes");
    }

    #[test]
    fn the_shipped_skills_are_found_and_described() {
        let skills = skill_list(&skills().unwrap());
        assert!(skills.len() >= 6, "{skills:?}");
        assert!(
            skills
                .iter()
                .all(|(name, about)| !name.is_empty() && !about.is_empty())
        );
    }
}
