//! How the user's own Codex takes and gives JSON lines, through its app server.
//!
//! Codex asks before it acts only as far as its settings say. So it gets a folder of its
//! own here, without the rules, hooks and servers the user has for it elsewhere, and a
//! sandbox that lets it read the project and nothing else of the user's.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::chatgpt;
use super::session::{ABOUT, Event, Heard, LOOKS, Launch, Protocol};

const ABOUT_CODEX: &str = "
- Change files only with apply_patch, which asks the user.
- Commands run in a sandbox that reads this project and the system's tools, writes nothing \
and has no network. Read and search the project that way, and put \
`GIT_CONFIG_GLOBAL=/dev/null` before a git command that only looks. Everything else, such as \
mix, rebar3, elixir, erl or git commit, cannot work there: ask for `require_escalated` at the \
first try, with that one command alone.";

/// What the sandbox can read besides the project: where macOS and Homebrew keep programs.
const READABLE: &[&str] = &["/opt/homebrew", "/usr/local", "/Library", "/Applications"];

/// Features that act by themselves, or bring in more than this panel shows.
const OFF: &[&str] = &[
    "apps",
    "browser_use",
    "browser_use_external",
    "chronicle",
    "computer_use",
    "daemon_auto_start",
    "goals",
    "guardian_approval",
    "hooks",
    "image_generation",
    "in_app_browser",
    "memories",
    "multi_agent",
    "plugins",
    "remote_plugin",
    "skill_mcp_dependency_install",
    "sleep_tool",
    "tool_suggest",
];

const PROFILE: &str = "beamarium";

/// The name OpenAI gives this setup, in which Codex works under the user's ChatGPT plan.
const PROVIDER: &str = "openai_chatgpt_plan";

/// Makes the folder where Codex keeps its own files, for this user only.
pub fn make_home(home: &Path) -> io::Result<()> {
    let mut dir = std::fs::DirBuilder::new();
    dir.recursive(true).mode(0o700).create(home)?;
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))
}

/// A string as TOML has it, whose escapes are the ones of JSON.
fn quoted(text: impl AsRef<Path>) -> String {
    json!(text.as_ref().to_string_lossy()).to_string()
}

pub fn args(launch: &Launch) -> Vec<OsString> {
    // Codex's own program is read inside the sandbox too, to apply a patch.
    let program = launch.program.canonicalize().ok();
    let program = program.map(|p| {
        let packages = p.ancestors().filter(|a| a.ends_with("node_modules")).last();
        packages.unwrap_or(&p).to_path_buf()
    });
    let mut readable: Vec<PathBuf> = READABLE.iter().map(PathBuf::from).collect();
    readable.extend(program);
    readable.extend(launch.skills.iter().map(|dir| dir.join("skills")));
    let readable: String = readable
        .iter()
        .map(|dir| format!("{}=\"read\",", quoted(dir)))
        .collect();
    // The commands of a chat never see the sign-in, wherever the app's data is.
    let sign_in = launch.chatgpt.file.parent().unwrap_or(&launch.root);
    let sign_in = sign_in.canonicalize().unwrap_or(sign_in.into());
    let looks: Vec<_> = LOOKS
        .iter()
        .map(|tool| format!("{tool}={{approval_mode=\"approve\"}}"))
        .collect();
    // Codex runs the command for a token when it starts, and again when one is refused.
    let provider = format!(
        "model_providers.{PROVIDER}={{name=\"ChatGPT plan\",base_url={},wire_api=\"responses\",\
         requires_openai_auth=false,supports_websockets=false,request_max_retries=2,\
         stream_max_retries=2,auth={{command={},args=[\"--chatgpt-token\",{}],\
         timeout_ms=45000,refresh_interval_ms=60000}}}}",
        json!(launch.chatgpt.api()),
        quoted(&launch.bridge),
        quoted(&launch.chatgpt.file),
    );
    let mut settings = vec![
        format!("model_provider=\"{PROVIDER}\""),
        provider,
        "approval_policy=\"on-request\"".to_string(),
        "approvals_reviewer=\"user\"".into(),
        format!("default_permissions=\"{PROFILE}\""),
        format!(
            "permissions.{PROFILE}={{filesystem={{\":minimal\"=\"read\",{readable}\
             {}=\"deny\",\":project_roots\"={{\".\"=\"read\"}}}},network={{enabled=false}}}}",
            quoted(sign_in),
        ),
        // The project's own Codex settings, hooks and rules stay out.
        format!(
            "projects={{{}={{trust_level=\"untrusted\"}}}}",
            quoted(&launch.root)
        ),
        // A login shell would put the user's PATH before the project's toolchain.
        "allow_login_shell=false".into(),
        "web_search=\"cached\"".into(),
        "check_for_update_on_startup=false".into(),
        format!(
            "mcp_servers.beamarium={{command={},args=[\"--tools\",{}],\
             default_tools_approval_mode=\"prompt\",tools={{{}}}}}",
            quoted(&launch.bridge),
            quoted(&launch.tools),
            looks.join(",")
        ),
    ];
    settings.extend(
        OFF.iter()
            .map(|feature| format!("features.{feature}=false")),
    );
    let mut args = vec![OsString::from("app-server")];
    for setting in settings {
        args.extend(["-c".into(), setting.into()]);
    }
    args
}

/// OpenAI did not take the token, although a fresh one was tried.
pub const REFUSED: &str = "OpenAI did not accept the ChatGPT sign-in. Ask again. If it stays \
so, sign out in Settings and continue with ChatGPT again.";
const LIMIT: &str = "Your ChatGPT plan's limit, or the one you set for Beamarium, is reached. \
[Manage usage](https://chatgpt.com/settings/usage)";

/// How the answer to a question is put.
enum Kind {
    Decision,
    Elicitation,
}

pub struct Codex {
    root: PathBuf,
    skills: Option<PathBuf>,
    model: Option<String>,
    thread: Option<String>,
    turn: Option<String>,
    /// What was said before the conversation was ready.
    waiting: Vec<String>,
    stop: bool,
    /// The calls of this turn, by id: the tool's name and what it carries.
    calls: HashMap<String, (String, Value)>,
    asks: HashMap<String, (Value, Kind)>,
}

impl Codex {
    pub fn new(launch: &Launch) -> Codex {
        Codex {
            root: launch.root.clone(),
            skills: launch.skills.as_ref().map(|dir| dir.join("skills")),
            model: launch.model.clone(),
            thread: None,
            turn: None,
            waiting: Vec::new(),
            stop: false,
            calls: HashMap::new(),
            asks: HashMap::new(),
        }
    }

    fn start_turn(&self, thread: &str, text: &str) -> Value {
        let mut input = vec![json!({"type": "text", "text": text, "text_elements": []})];
        // A message that starts with `$name` brings that skill along.
        let name = text
            .strip_prefix('$')
            .and_then(|t| t.split_whitespace().next());
        if let Some((dir, name)) = self.skills.as_ref().zip(name) {
            let path = dir.join(name).join("SKILL.md");
            if !name.contains(['/', '.']) && path.is_file() {
                input.push(json!({"type": "skill", "name": name, "path": path}));
            }
        }
        let params = json!({"threadId": thread, "input": input, "model": self.model});
        json!({"id": "turn", "method": "turn/start", "params": params})
    }

    fn response(&mut self, id: &str, message: &Value) -> Heard {
        let mut heard = Heard::default();
        if let Some(why) = message["error"]["message"].as_str() {
            // Stopping a turn that has just ended fails, which is no news. The others are
            // ones that an older version does not have.
            if !matches!(id, "stop" | "clean" | "skills") {
                // Without a thread there is nothing to go on with.
                heard.events.push(match self.thread {
                    Some(_) => Event::Done {
                        error: Some(why.into()),
                    },
                    None => Event::Closed { said: why.into() },
                });
            }
            return heard;
        }
        let result = &message["result"];
        if id == "thread" {
            // A version that does not know these limits would run without them.
            let limited = result["approvalPolicy"] == "on-request"
                && result["approvalsReviewer"] == "user"
                && result["sandbox"] == json!({"type": "readOnly", "networkAccess": false})
                && result["activePermissionProfile"]["id"] == PROFILE
                && result["modelProvider"] == PROVIDER;
            let thread = result["thread"]["id"].as_str();
            let Some(thread) = thread.filter(|_| limited) else {
                heard.events.push(Event::Closed {
                    said: "This Codex does not keep to the limits Beamarium sets, so it was \
                               not used. Update Codex."
                        .into(),
                });
                return heard;
            };
            self.thread = Some(thread.into());
            for text in std::mem::take(&mut self.waiting) {
                heard.replies.push(self.start_turn(thread, &text));
            }
        }
        heard
    }

    fn started(&mut self, turn: &Value) -> Vec<Value> {
        self.turn = turn["id"].as_str().map(Into::into);
        match std::mem::take(&mut self.stop) {
            true => self.interrupt(),
            false => Vec::new(),
        }
    }

    fn note(&mut self, method: &str, params: &Value) -> Heard {
        let mut heard = Heard::default();
        let item = &params["item"];
        let id = || item["id"].as_str().unwrap_or_default().to_string();
        match method {
            "turn/started" => heard.replies = self.started(&params["turn"]),
            "item/agentMessage/delta" => {
                let text = params["delta"].as_str().unwrap_or_default();
                heard.events.push(Event::Delta(text.into()));
            }
            "item/completed" if item["type"] == "agentMessage" => {
                let text = item["text"].as_str().unwrap_or_default();
                if !text.is_empty() {
                    heard.events.push(Event::Text(text.into()));
                }
            }
            "item/started" | "item/completed" => {
                let done = method == "item/completed";
                // What a search looks for is known only at its end.
                let early = !done && item["type"] == "webSearch";
                let Some((name, input)) = self.call(item).filter(|_| !early) else {
                    return heard;
                };
                self.calls.insert(id(), (name.clone(), input.clone()));
                heard.events.push(Event::Tool {
                    id: id(),
                    name,
                    input,
                });
                if done {
                    let error = failure(item);
                    heard.events.push(Event::ToolDone { id: id(), error });
                }
            }
            "serverRequest/resolved" => {
                let request = params["requestId"].to_string();
                self.asks.remove(&request);
                heard.events.push(Event::AskOver { request });
            }
            "turn/completed" => {
                self.turn = None;
                self.calls.clear();
                self.asks.clear();
                let turn = &params["turn"];
                // Codex leaves a stopped turn's commands running, and the user means those too.
                if turn["status"] == "interrupted" {
                    heard.replies.push(json!({
                        "id": "clean",
                        "method": "thread/backgroundTerminals/clean",
                        "params": {"threadId": self.thread},
                    }));
                }
                heard.events.push(match turn["status"] == "failed" {
                    true => refusal(&turn["error"]),
                    false => Event::Done { error: None },
                });
            }
            _ => {}
        }
        heard
    }

    /// A call in the terms the panel has for one.
    fn call(&self, item: &Value) -> Option<(String, Value)> {
        Some(match item["type"].as_str()? {
            "commandExecution" => ("Bash".into(), self.command(&item["command"], &item["cwd"])),
            "fileChange" => ("Patch".into(), json!({"changes": item["changes"]})),
            "mcpToolCall" => (
                format!(
                    "mcp__{}__{}",
                    item["server"].as_str()?,
                    item["tool"].as_str()?
                ),
                item["arguments"].clone(),
            ),
            "webSearch" => ("WebSearch".into(), json!({"query": item["query"]})),
            "imageView" => ("Read".into(), json!({"file_path": item["path"]})),
            _ => return None,
        })
    }

    fn command(&self, command: &Value, cwd: &Value) -> Value {
        let line = command.as_str().unwrap_or_default();
        let mut input = json!({"command": script(line).unwrap_or(line.to_string())});
        if cwd.as_str().is_some_and(|dir| Path::new(dir) != self.root) {
            input["cwd"] = cwd.clone();
        }
        input
    }

    /// A question from Codex. One that cannot be shown whole is not put to the user.
    fn ask(&mut self, id: &Value, method: &str, params: &Value) -> Heard {
        let request = id.to_string();
        let item = params["itemId"].as_str().unwrap_or_default().to_string();
        let asked = match method {
            "item/commandExecution/requestApproval" => {
                let mut input = self.command(&params["command"], &params["cwd"]);
                // Such as text for a program that runs, or one host on the network. These
                // keep the question from passing for a plain command.
                for more in ["kind", "networkApprovalContext", "additionalPermissions"] {
                    let value = &params[more];
                    if !value.is_null() && value != "command" {
                        input[more] = value.clone();
                    }
                }
                Some((item, "Bash".into(), input, Kind::Decision))
            }
            "item/fileChange/requestApproval" => {
                let call = self.calls.get(&item).cloned();
                call.map(|(name, input)| (item, name, input, Kind::Decision))
            }
            "mcpServer/elicitation/request"
                if params["_meta"]["codex_approval_kind"] == "mcp_tool_call" =>
            {
                let (server, tool) = (&params["serverName"], &params["_meta"]["tool_name"]);
                let name = format!(
                    "mcp__{}__{}",
                    server.as_str().unwrap_or_default(),
                    tool.as_str().unwrap_or_default()
                );
                let input = params["_meta"]["tool_params"].clone();
                let call = self
                    .calls
                    .iter()
                    .find(|(_, call)| **call == (name.clone(), input.clone()));
                call.map(|(id, _)| (id.clone(), name, input, Kind::Elicitation))
            }
            _ => None,
        };
        let Some((call, name, input, kind)) = asked else {
            let error = json!({"code": -32601, "message": "Beamarium cannot show this question."});
            return Heard {
                events: Vec::new(),
                replies: vec![json!({"id": id, "error": error})],
            };
        };
        self.asks.insert(request.clone(), (id.clone(), kind));
        Heard {
            events: vec![Event::Ask {
                request,
                id: call,
                name,
                input,
            }],
            replies: Vec::new(),
        }
    }
}

impl Protocol for Codex {
    fn open(&mut self) -> Vec<Value> {
        let client = json!({
            "name": chatgpt::APP,
            "title": chatgpt::APP,
            "version": env!("CARGO_PKG_VERSION"),
        });
        let start = json!({"clientInfo": client, "capabilities": {"experimentalApi": true}});
        let mut messages = vec![
            json!({"id": "open", "method": "initialize", "params": start}),
            json!({"method": "initialized"}),
        ];
        if let Some(dir) = &self.skills {
            let roots = json!({"extraRoots": [dir]});
            messages
                .push(json!({"id": "skills", "method": "skills/extraRoots/set", "params": roots}));
        }
        messages.push(json!({
            "id": "thread",
            "method": "thread/start",
            "params": {
                "cwd": self.root,
                "model": self.model,
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "ephemeral": true,
                "developerInstructions": format!("{ABOUT}{ABOUT_CODEX}"),
            },
        }));
        messages
    }

    fn hear(&mut self, line: &str) -> Heard {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Heard::default();
        };
        match (message["method"].as_str(), &message["id"]) {
            (Some(method), Value::Null) => self.note(method, &message["params"]),
            (Some(method), id) => self.ask(id, method, &message["params"]),
            (None, id) => self.response(id.as_str().unwrap_or_default(), &message),
        }
    }

    fn say(&mut self, text: &str) -> Vec<Value> {
        self.stop = false;
        match &self.thread {
            Some(thread) => vec![self.start_turn(thread, text)],
            None => {
                self.waiting.push(text.into());
                Vec::new()
            }
        }
    }

    fn model(&mut self, id: Option<String>) -> Vec<Value> {
        // Each message names it.
        self.model = id;
        Vec::new()
    }

    fn interrupt(&mut self) -> Vec<Value> {
        let Some((thread, turn)) = self.thread.as_ref().zip(self.turn.as_ref()) else {
            self.stop = true;
            return Vec::new();
        };
        let params = json!({"threadId": thread, "turnId": turn});
        vec![json!({"id": "stop", "method": "turn/interrupt", "params": params})]
    }

    fn answer(&mut self, request: &str, _: &Value, allow: bool) -> Vec<Value> {
        let Some((id, kind)) = self.asks.remove(request) else {
            return Vec::new();
        };
        let word = if allow { "accept" } else { "decline" };
        let result = match kind {
            Kind::Decision => json!({"decision": word}),
            Kind::Elicitation => {
                let content = allow.then(|| json!({}));
                json!({"action": word, "content": content, "_meta": null})
            }
        };
        vec![json!({"id": id, "result": result})]
    }
}

/// What the shell is given in `/bin/zsh -c '…'`, when that is all there is.
fn script(line: &str) -> Option<String> {
    let [shell, flag, script] = <[String; 3]>::try_from(shlex::split(line)?).ok()?;
    let known = ["/bin/zsh", "/bin/bash", "/bin/sh"].contains(&shell.as_str());
    (known && (flag == "-c" || flag == "-lc")).then_some(script)
}

/// Why a turn failed.
fn refusal(error: &Value) -> Event {
    let kinds = error["codexErrorInfo"].as_object();
    let kind = kinds.and_then(|kinds| kinds.values().next());
    let why = error["message"].as_str().unwrap_or_default();
    // What this program said when Codex ran it for a token.
    let token = why
        .strip_prefix("provider auth command")
        .and_then(|why| why.split_once("beamarium: "));
    let error = match (token, kind.and_then(|kind| kind["httpStatusCode"].as_u64())) {
        (Some((_, why)), _) if why.trim() == chatgpt::SIGNED_OUT => return Event::SignedOut,
        (Some((_, why)), _) => why.trim(),
        (_, Some(401)) => REFUSED,
        (_, Some(429)) => LIMIT,
        _ => why,
    };
    let error = Some(error.to_string());
    Event::Done { error }
}

/// Why a finished call did not work, if it did not.
fn failure(item: &Value) -> Option<String> {
    if item["status"] == "completed" && matches!(item["exitCode"].as_i64(), None | Some(0)) {
        return None;
    }
    // Some items, such as a search, have no status.
    item["status"].as_str()?;
    let said = item["error"]["message"]
        .as_str()
        .or(item["aggregatedOutput"].as_str())
        .unwrap_or_default();
    let last = said.char_indices().rev().nth(1999).map_or(0, |(at, _)| at);
    Some(match said[last..].trim() {
        "" => "It did not work.".into(),
        said => said.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::session::tests::launch;
    use super::*;
    use beamarium_app::preferences::Engine;

    fn codex() -> Codex {
        Codex::new(&launch(Engine::Codex, "codex".into(), Path::new("/p")))
    }

    fn hear(codex: &mut Codex, message: Value) -> Heard {
        codex.hear(&message.to_string())
    }

    fn thread(changed: Value) -> Value {
        let mut result = json!({
            "thread": {"id": "t"},
            "approvalPolicy": "on-request",
            "approvalsReviewer": "user",
            "sandbox": {"type": "readOnly", "networkAccess": false},
            "activePermissionProfile": {"id": "beamarium"},
            "modelProvider": "openai_chatgpt_plan",
        });
        for (key, value) in changed.as_object().unwrap() {
            result[key] = value.clone();
        }
        json!({"id": "thread", "result": result})
    }

    fn ready() -> Codex {
        let mut codex = codex();
        hear(&mut codex, thread(json!({})));
        codex
    }

    #[test]
    fn what_is_said_waits_for_the_conversation() {
        let mut codex = codex();
        assert!(codex.say("hi").is_empty());
        assert_eq!(codex.open().last().unwrap()["method"], "thread/start");
        let turn = hear(&mut codex, thread(json!({}))).replies;
        assert_eq!(turn[0]["params"]["input"][0]["text"], "hi");
        assert_eq!(codex.say("more")[0]["params"]["threadId"], "t");
        assert!(codex.model(Some("gpt-x".into())).is_empty());
        assert_eq!(codex.say("more")[0]["params"]["model"], "gpt-x");
    }

    #[test]
    fn a_codex_that_does_not_keep_to_the_limits_is_not_used() {
        for wrong in [
            json!({"approvalPolicy": "never"}),
            json!({"approvalsReviewer": "guardian_subagent"}),
            json!({"sandbox": {"type": "dangerFullAccess"}}),
            json!({"sandbox": {"type": "readOnly", "networkAccess": true}}),
            json!({"activePermissionProfile": null}),
            json!({"modelProvider": "openai"}),
        ] {
            let mut codex = codex();
            codex.say("hi");
            let heard = hear(&mut codex, thread(wrong.clone()));
            assert!(heard.replies.is_empty(), "{wrong}");
            assert!(matches!(&heard.events[..], [Event::Closed { .. }]));
        }
    }

    #[test]
    fn a_command_is_shown_as_it_will_run_and_answered_once() {
        let mut codex = ready();
        let ask = |more: Value| {
            let mut params = json!({
                "itemId": "c", "kind": "command", "cwd": "/p",
                "command": "/bin/zsh -c 'mix test \"a b\"'",
            });
            for (key, value) in more.as_object().unwrap() {
                params[key] = value.clone();
            }
            json!({"id": 7, "method": "item/commandExecution/requestApproval", "params": params})
        };
        let heard = hear(&mut codex, ask(json!({})));
        let [
            Event::Ask {
                request,
                id,
                name,
                input,
            },
        ] = &heard.events[..]
        else {
            panic!("{heard:?}");
        };
        assert_eq!((id.as_str(), name.as_str()), ("c", "Bash"));
        assert_eq!(*input, json!({"command": "mix test \"a b\""}));
        let answer = codex.answer(request, input, true);
        assert_eq!(answer, [json!({"id": 7, "result": {"decision": "accept"}})]);
        assert!(codex.answer(request, input, true).is_empty());

        // What is more than a plain command says so.
        for more in [
            json!({"cwd": "/elsewhere"}),
            json!({"kind": "stdin"}),
            json!({"networkApprovalContext": {"host": "example.com"}}),
        ] {
            let heard = hear(&mut codex, ask(more.clone()));
            let Event::Ask { input, .. } = &heard.events[0] else {
                panic!("{heard:?}");
            };
            assert_eq!(input.as_object().unwrap().len(), 2, "{more}");
        }
    }

    #[test]
    fn only_a_whole_shell_line_is_unwrapped() {
        assert_eq!(script("/bin/zsh -c 'a; b'").as_deref(), Some("a; b"));
        assert_eq!(script("/bin/zsh -c 'a' b"), None);
        assert_eq!(script("/tmp/zsh -c 'a'"), None);
        assert_eq!(script("mix test"), None);
    }

    #[test]
    fn a_change_is_asked_with_what_it_changes() {
        let mut codex = ready();
        let changes = json!([{"path": "/p/a.ex", "kind": {"type": "add"}, "diff": "x\n"}]);
        let ask = json!({"id": 1, "method": "item/fileChange/requestApproval",
            "params": {"itemId": "f"}});
        // Without the change there is nothing to show, so it is refused.
        assert!(hear(&mut codex, ask.clone()).replies[0]["error"].is_object());
        let item = json!({"type": "fileChange", "id": "f", "changes": changes});
        let started = json!({"method": "item/started", "params": {"item": item}});
        hear(&mut codex, started);
        let heard = hear(&mut codex, ask);
        let Event::Ask { request, input, .. } = &heard.events[0] else {
            panic!("{heard:?}");
        };
        assert_eq!(input["changes"], changes);
        let answer = codex.answer(request, input, false);
        assert_eq!(answer[0]["result"]["decision"], "decline");
    }

    #[test]
    fn a_node_tool_is_asked_under_its_call() {
        let mut codex = ready();
        let item = json!({"type": "mcpToolCall", "id": "m", "server": "beamarium",
            "tool": "evaluate", "arguments": {"code": "1"}});
        hear(
            &mut codex,
            json!({"method": "item/started", "params": {"item": item}}),
        );
        let ask = |meta: Value| {
            json!({"id": 2, "method": "mcpServer/elicitation/request",
                "params": {"serverName": "beamarium", "_meta": meta}})
        };
        let meta = json!({"codex_approval_kind": "mcp_tool_call", "tool_name": "evaluate",
            "tool_params": {"code": "1"}});
        let heard = hear(&mut codex, ask(meta));
        let Event::Ask {
            request,
            id,
            name,
            input,
        } = &heard.events[0]
        else {
            panic!("{heard:?}");
        };
        assert_eq!(
            (id.as_str(), name.as_str()),
            ("m", "mcp__beamarium__evaluate")
        );
        let answer = codex.answer(request, input, true);
        assert_eq!(answer[0]["result"]["action"], "accept");
        assert!(hear(&mut codex, ask(json!({}))).replies[0]["error"].is_object());
    }

    #[test]
    fn stop_before_the_turn_starts_stops_it_when_it_does() {
        let mut codex = ready();
        codex.say("x");
        assert!(codex.interrupt().is_empty());
        let started = json!({"method": "turn/started", "params": {"turn": {"id": "u"}}});
        let replies = hear(&mut codex, started).replies;
        assert_eq!(replies[0]["method"], "turn/interrupt");
        assert_eq!(replies[0]["params"]["turnId"], "u");

        // Its commands end with it.
        let turn = json!({"id": "u", "status": "interrupted"});
        let heard = hear(
            &mut codex,
            json!({"method": "turn/completed", "params": {"turn": turn}}),
        );
        assert_eq!(heard.events, [Event::Done { error: None }]);
        assert_eq!(
            heard.replies[0]["method"],
            "thread/backgroundTerminals/clean"
        );
    }

    #[test]
    fn a_failed_command_and_a_failed_turn_say_why() {
        let mut codex = ready();
        let item = json!({"type": "commandExecution", "id": "c", "command": "x", "cwd": "/p",
            "status": "completed", "exitCode": 2, "aggregatedOutput": "no such task"});
        let heard = hear(
            &mut codex,
            json!({"method": "item/completed", "params": {"item": item}}),
        );
        let error = Some("no such task".to_string());
        assert_eq!(
            heard.events[1],
            Event::ToolDone {
                id: "c".into(),
                error
            }
        );
        let turn = json!({"status": "failed", "error": {"message": "You hit your limit"}});
        let heard = hear(
            &mut codex,
            json!({"method": "turn/completed", "params": {"turn": turn}}),
        );
        let error = Some("You hit your limit".to_string());
        assert_eq!(heard.events, [Event::Done { error }]);

        for (status, says) in [(401, REFUSED), (429, LIMIT)] {
            let info = json!({"responseTooManyFailedAttempts": {"httpStatusCode": status}});
            let error = json!({"message": "x", "codexErrorInfo": info});
            let turn = json!({"status": "failed", "error": error});
            let turn = json!({"method": "turn/completed", "params": {"turn": turn}});
            let error = Some(says.to_string());
            assert_eq!(hear(&mut codex, turn).events, [Event::Done { error }]);
        }
        let offline = Some("OpenAI could not be reached: x".to_string());
        for (said, event) in [
            (chatgpt::SIGNED_OUT, Event::SignedOut),
            (
                "OpenAI could not be reached: x",
                Event::Done { error: offline },
            ),
        ] {
            let why = format!("provider auth command `/b` exited with status 1: beamarium: {said}");
            let turn = json!({"status": "failed", "error": {"message": why}});
            let turn = json!({"method": "turn/completed", "params": {"turn": turn}});
            assert_eq!(hear(&mut codex, turn).events, [event]);
        }
    }

    #[test]
    fn the_settings_leave_every_act_to_the_user() {
        let args = args(&launch(
            Engine::Codex,
            "codex".into(),
            Path::new("/p \"q\""),
        ));
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        for needed in [
            "approval_policy=\"on-request\"",
            "approvals_reviewer=\"user\"",
            "model_provider=\"openai_chatgpt_plan\"",
            "default_permissions=\"beamarium\"",
            "projects={\"/p \\\"q\\\"\"={trust_level=\"untrusted\"}}",
            "features.hooks=false",
            "features.guardian_approval=false",
        ] {
            assert!(args.contains(&needed), "{needed}");
        }
        let sandbox = args.iter().find(|a| a.starts_with("permissions.")).unwrap();
        assert!(sandbox.contains("network={enabled=false}"));
        assert!(!sandbox.contains("write"));
        let tools = args.iter().find(|a| a.starts_with("mcp_servers.")).unwrap();
        assert!(tools.contains("default_tools_approval_mode=\"prompt\""));
        assert!(!tools.contains("evaluate") && !tools.contains("trace_function"));
    }
}
