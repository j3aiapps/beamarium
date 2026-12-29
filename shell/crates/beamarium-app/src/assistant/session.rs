//! A conversation with the program that runs the assistant, one JSON message per line.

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

use beamarium_app::preferences::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{chatgpt, claude, codex, local};

/// The core's tools that only look, so they run without a question. The core's own list
/// says which those are; one that is missing here just asks.
pub const LOOKS: &[&str] = &[
    "node_status",
    "list_processes",
    "process_detail",
    "supervision_tree",
    "process_neighborhood",
    "module_docs",
    "recent_calls",
];

pub const NODE_TOOL: &str = "mcp__beamarium__";

/// What every engine is told about its place.
pub const ABOUT: &str = "\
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

/// A model the user can choose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// One that the engine does not put first, such as an older version.
    #[serde(default)]
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// What the engine offers.
    Models(Vec<Model>),
    /// The model thinks before it goes on, which can take a local one minutes.
    Thinking,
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
    /// There is no account to work under, so the conversation is over.
    SignedOut,
    /// The program ended or cannot be used, with the last thing it said.
    Closed { said: String },
}

/// What one line of output means, and what to write back at once.
#[derive(Debug, Default, PartialEq)]
pub struct Heard {
    pub events: Vec<Event>,
    pub replies: Vec<Value>,
}

/// How one engine puts things. Each call returns the messages to write.
pub trait Protocol: Send {
    fn open(&mut self) -> Vec<Value>;
    /// A kind of line this version does not know means nothing.
    fn hear(&mut self, line: &str) -> Heard;
    fn say(&mut self, text: &str) -> Vec<Value>;
    /// Changes the model from the next message on. None is the default one.
    fn model(&mut self, id: Option<String>) -> Vec<Value>;
    /// Ends the turn. The conversation stays.
    fn interrupt(&mut self) -> Vec<Value>;
    /// Answers `Event::Ask`. What runs is exactly the `input` the user was shown.
    fn answer(&mut self, request: &str, input: &Value, allow: bool) -> Vec<Value>;
}

/// Where an engine's program is on this Mac: on the PATH, or where installers put it.
pub fn find(engine: Engine) -> Option<PathBuf> {
    let name = match engine {
        Engine::Claude => "claude",
        Engine::Codex => "codex",
        Engine::Local => return std::env::current_exe().ok(),
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let home = std::env::home_dir().map(|home| home.join(".local/bin"));
    let usual = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .chain(home)
        .chain(usual)
        .map(|dir| dir.join(name))
        .find(|file| {
            file.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

pub struct Launch {
    pub engine: Engine,
    /// None is the default one.
    pub model: Option<String>,
    pub program: PathBuf,
    pub root: PathBuf,
    /// The project's toolchain, so commands run with its Elixir and Erlang.
    pub env: BTreeMap<String, String>,
    pub skills: Option<PathBuf>,
    /// This program, which bridges to the core's tools at the socket.
    pub bridge: PathBuf,
    pub tools: PathBuf,
    /// Where Claude Code reads the user's commands for signing in.
    pub claude_helpers: PathBuf,
    /// Codex's own folder for Beamarium.
    pub codex_home: PathBuf,
    pub chatgpt: chatgpt::Store,
    /// Where the AI server of the user is. Empty to look for one on this Mac.
    pub local_address: String,
}

impl Launch {
    fn engine(&self) -> (Vec<OsString>, Box<dyn Protocol>) {
        match self.engine {
            Engine::Claude => (claude::args(self), Box::new(claude::Claude::default())),
            Engine::Codex => (codex::args(self), Box::new(codex::Codex::new(self))),
            Engine::Local => (vec![local::ARG.into()], Box::new(local::Local::new(self))),
        }
    }
}

/// One conversation. Dropping it ends the program.
pub struct Session {
    lines: Sender<String>,
    protocol: Arc<Mutex<Box<dyn Protocol>>>,
    child: Option<Child>,
}

fn write(lines: &Sender<String>, messages: Vec<Value>) {
    for message in messages {
        let _ = lines.send(format!("{message}\n"));
    }
}

impl Session {
    pub fn start(
        launch: &Launch,
        mut on_event: impl FnMut(Event) + Send + 'static,
    ) -> io::Result<Session> {
        let (args, protocol) = launch.engine();
        let mut command = Command::new(&launch.program);
        command.args(args);
        match launch.engine {
            Engine::Claude => {
                let account = claude::account();
                claude::write_helpers(&account, &launch.claude_helpers)?;
                if !account.helpers.is_empty() {
                    command.arg("--settings").arg(&launch.claude_helpers);
                }
                command.envs(&account.env);
            }
            Engine::Codex => {
                codex::make_home(&launch.codex_home)?;
                command.env("CODEX_HOME", &launch.codex_home);
            }
            Engine::Local => {}
        }
        command.envs(&launch.env);
        let mut child = command
            .current_dir(&launch.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");

        // Writing waits while the program is not reading, so it is not done on the UI thread.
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
        let protocol = Arc::new(Mutex::new(protocol));
        write(&lines, protocol.lock().unwrap().open());
        thread::spawn({
            let (protocol, lines) = (protocol.clone(), lines.clone());
            move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    let heard = {
                        let mut protocol = protocol.lock().unwrap();
                        let heard = protocol.hear(&line);
                        write(&lines, heard.replies);
                        heard.events
                    };
                    heard.into_iter().for_each(&mut on_event);
                }
                let _ = errors.join();
                let said = String::from_utf8_lossy(&said.lock().unwrap()).trim().into();
                on_event(Event::Closed { said });
            }
        });
        Ok(Session {
            lines,
            protocol,
            child: Some(child),
        })
    }

    /// Writes under the lock, so messages leave in the order the protocol made them.
    fn send(&self, make: impl FnOnce(&mut dyn Protocol) -> Vec<Value>) {
        let mut protocol = self.protocol.lock().unwrap();
        write(&self.lines, make(protocol.as_mut()));
    }

    pub fn say(&self, text: &str) {
        self.send(|p| p.say(text));
    }

    pub fn model(&self, id: Option<String>) {
        self.send(|p| p.model(id));
    }

    pub fn interrupt(&self) {
        self.send(|p| p.interrupt());
    }

    pub fn answer(&self, request: &str, input: &Value, allow: bool) {
        self.send(|p| p.answer(request, input, allow));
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
pub mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc::channel;

    pub fn launch(engine: Engine, program: PathBuf, root: &Path) -> Launch {
        Launch {
            engine,
            model: None,
            program,
            root: root.into(),
            env: BTreeMap::from([("BM_TEST".into(), "yes".into())]),
            skills: None,
            bridge: "/app/beamarium".into(),
            tools: "/tmp/x/tools.sock".into(),
            claude_helpers: root.join("claude.json"),
            codex_home: root.join("codex"),
            chatgpt: chatgpt::Store::new(root.join("chatgpt/account.json")),
            local_address: String::new(),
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
        let session = Session::start(&launch(Engine::Claude, program, dir.path()), move |event| {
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
