//! The assistant on a local model. No program of the user's runs it: Beamarium starts itself
//! as `beamarium --local-agent`, and that process talks with the AI server, looks around in
//! the project, and sends the panel its events, one a line.

mod server;
mod tools;

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::session::{ABOUT, Event, Heard, Launch, Protocol, skill_list};
use server::Server;
use tools::Call;

pub use server::elsewhere;

pub const ARG: &str = "--local-agent";

const ABOUT_LOCAL: &str = "
- Use the tools to look and to act. Do not write a tool call or a file's new text as a reply.
- Read a file before you edit it.
- Only the IDE writes <ide> tags. Leave them out of your replies.
- When the work is done, say what you did in a sentence or two.";

/// The most replies in one turn, so a model that goes in circles ends.
const STEPS: usize = 60;

const DENIED: &str = "The user did not allow this. Do not try it another way. Ask what they want.";
const STOPPED: &str = "The user stopped this.";

/// What the panel tells the process.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Input {
    Open(Open),
    Say(String),
    Model(Option<String>),
    Stop,
    Answer { request: String, allow: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Open {
    /// Empty to look for a server on this Mac.
    address: String,
    model: Option<String>,
    root: PathBuf,
    skills: Option<PathBuf>,
    tools: PathBuf,
}

pub struct Local(Option<Open>);

impl Local {
    pub fn new(launch: &Launch) -> Local {
        Local(Some(Open {
            address: launch.local_address.clone(),
            model: launch.model.clone(),
            root: launch.root.clone(),
            skills: launch.skills.clone(),
            tools: launch.tools.clone(),
        }))
    }
}

impl Protocol for Local {
    fn open(&mut self) -> Vec<Value> {
        self.0.take().map(Input::Open).iter().map(line).collect()
    }

    fn hear(&mut self, line: &str) -> Heard {
        Heard {
            events: serde_json::from_str(line).into_iter().collect(),
            replies: Vec::new(),
        }
    }

    fn say(&mut self, text: &str) -> Vec<Value> {
        vec![line(&Input::Say(text.into()))]
    }

    fn model(&mut self, id: Option<String>) -> Vec<Value> {
        vec![line(&Input::Model(id))]
    }

    fn interrupt(&mut self) -> Vec<Value> {
        vec![line(&Input::Stop)]
    }

    // The process runs the call it asked about, which is the one that was shown.
    fn answer(&mut self, request: &str, _: &Value, allow: bool) -> Vec<Value> {
        let request = request.into();
        vec![line(&Input::Answer { request, allow })]
    }
}

fn line(input: &Input) -> Value {
    json!(input)
}

/// The whole life of `beamarium --local-agent`.
pub fn main() -> io::Result<()> {
    extern "C" fn end(_: libc::c_int) {
        tools::end_command();
        // SAFETY: allowed in a signal handler, as is the kill above.
        unsafe { libc::_exit(0) };
    }
    let end = end as extern "C" fn(libc::c_int);
    // SAFETY: the handler only touches an atomic and makes calls that are allowed in one.
    unsafe { libc::signal(libc::SIGTERM, end as libc::sighandler_t) };
    run(io::BufReader::new(io::stdin()), io::stdout())?;
    tools::end_command();
    Ok(())
}

enum News {
    Said(Input),
    /// The panel is gone.
    End,
    /// More of a reply, of the job with this number.
    Piece(usize, Value),
    Did(usize, Result<String, String>),
}

/// Why a turn does not go on.
enum Halt {
    Stopped,
    End,
    Failed(String),
}

fn run(input: impl BufRead + Send + 'static, out: impl Write) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    let news = tx.clone();
    thread::spawn(move || {
        for line in input.lines().map_while(Result::ok) {
            if let Ok(input) = serde_json::from_str(&line) {
                let _ = news.send(News::Said(input));
            }
        }
        let _ = news.send(News::End);
    });
    let Ok(News::Said(Input::Open(open))) = rx.recv() else {
        return Ok(());
    };
    let mut agent = Agent {
        model: open.model.clone(),
        server: None,
        history: vec![json!({"role": "system", "content": about(&open)})],
        open,
        rx,
        tx,
        job: Arc::default(),
        calls: 0,
        out,
    };
    if agent.find().is_err() {
        // The panel says so, and the next message tries again.
        agent.tell(Event::Models(Vec::new()))?;
    }
    loop {
        match agent.rx.recv() {
            Ok(News::Said(Input::Say(text))) => {
                let error = match agent.turn(text) {
                    Ok(()) | Err(Halt::Stopped) => None,
                    Err(Halt::Failed(why)) => Some(why),
                    Err(Halt::End) => return Ok(()),
                };
                agent.tell(Event::Done { error })?;
            }
            Ok(News::Said(Input::Model(id))) => agent.model = id,
            Ok(News::End) | Err(_) => return Ok(()),
            Ok(_) => {}
        }
    }
}

fn about(open: &Open) -> String {
    let skills = open.skills.as_deref().map(skill_list).unwrap_or_default();
    let skills: String = skills
        .iter()
        .map(|(name, about)| format!("\n  - {name}: {about}"))
        .collect();
    format!(
        "{ABOUT}{ABOUT_LOCAL}\n- The project's folder is {}. Skills:{skills}",
        open.root.display()
    )
}

struct Agent<W> {
    open: Open,
    /// None is the server's first one.
    model: Option<String>,
    server: Option<Server>,
    history: Vec<Value>,
    rx: Receiver<News>,
    tx: Sender<News>,
    /// The number of the job that counts. One that was given up sees that it is not its own,
    /// and its news is left out.
    job: Arc<AtomicUsize>,
    calls: usize,
    out: W,
}

impl<W: Write> Agent<W> {
    fn tell(&mut self, event: Event) -> io::Result<()> {
        writeln!(self.out, "{}", json!(event))?;
        self.out.flush()
    }

    fn event(&mut self, event: Event) -> Result<(), Halt> {
        self.tell(event).map_err(|_| Halt::End)
    }

    fn find(&mut self) -> Result<(), String> {
        let server = Server::find(&self.open.address)?;
        let _ = self.tell(Event::Models(server.models.clone()));
        self.server = Some(server);
        Ok(())
    }

    fn current(&self, job: usize) -> bool {
        self.job.load(Ordering::SeqCst) == job
    }

    /// The next news that has to do with the turn.
    fn news(&mut self) -> Result<News, Halt> {
        loop {
            match self.rx.recv() {
                Ok(News::Said(Input::Stop)) => return Err(Halt::Stopped),
                Ok(News::Said(Input::Model(id))) => self.model = id,
                Ok(News::End) | Err(_) => return Err(Halt::End),
                Ok(News::Piece(job, _) | News::Did(job, _)) if !self.current(job) => {}
                Ok(news) => return Ok(news),
            }
        }
    }

    /// Does something slow beside this thread, which goes on hearing the user.
    fn start(
        &mut self,
        work: impl FnOnce(usize, &Sender<News>) -> Result<String, String> + Send + 'static,
    ) {
        let job = self.job.fetch_add(1, Ordering::SeqCst) + 1;
        let tx = self.tx.clone();
        thread::spawn(move || {
            let done = work(job, &tx);
            let _ = tx.send(News::Did(job, done));
        });
    }

    fn turn(&mut self, text: String) -> Result<(), Halt> {
        let done = self.reply_to(text);
        if let Err(halt) = &done {
            self.job.fetch_add(1, Ordering::SeqCst);
            // Many models refuse a chat in which a call has no result or the user speaks twice.
            self.answer_open_calls();
            let said = match halt {
                Halt::Failed(why) => format!("(No reply: {why})"),
                _ => "(Stopped by the user.)".into(),
            };
            let last = self.history.last().map(|message| &message["role"]);
            if last.is_some_and(|role| role == "user" || role == "tool") {
                self.history
                    .push(json!({"role": "assistant", "content": said}));
            }
        }
        done
    }

    fn answer_open_calls(&mut self) {
        let Some(at) = self
            .history
            .iter()
            .rposition(|message| message["tool_calls"].is_array())
        else {
            return;
        };
        let calls = self.history[at]["tool_calls"].clone();
        for call in calls.as_array().into_iter().flatten() {
            let answered = self.history[at..]
                .iter()
                .any(|message| message["tool_call_id"] == call["id"]);
            if !answered {
                self.result(&call["id"], STOPPED);
            }
        }
    }

    fn result(&mut self, id: &Value, text: &str) {
        let result = json!({"role": "tool", "tool_call_id": id, "content": text});
        self.history.push(result);
    }

    fn reply_to(&mut self, text: String) -> Result<(), Halt> {
        // The user may have started it, or loaded another model, since.
        let known = self.server.as_ref().is_some_and(|server| {
            let wanted = self.model.as_ref();
            wanted.is_none_or(|id| server.models.iter().any(|m| m.id == *id))
        });
        if !known {
            self.find().map_err(Halt::Failed)?;
        }
        // Past turns are over, so their thinking only takes room.
        for message in &mut self.history {
            if let Some(message) = message.as_object_mut() {
                THINKING.iter().for_each(|field| {
                    message.remove(*field);
                });
            }
        }
        self.history
            .push(json!({"role": "user", "content": self.with_skill(text)}));
        let node = tools::node_tools(&self.open.tools);
        let mut offered = tools::list();
        offered.extend(node.iter().cloned());
        // An empty reply is often a slip that does not come twice.
        let mut again = false;
        for _ in 0..STEPS {
            let mut reply = self.reply(&offered)?;
            reply.recover();
            let said = visible(&reply.text).trim().to_string();
            if !said.is_empty() {
                self.event(Event::Text(said.clone()))?;
            }
            if reply.calls.is_empty() {
                // One that was cut had no room left, and another slip is not likely.
                let retry = said.is_empty()
                    && match reply.cut {
                        true => shrink(&mut self.history),
                        false => !std::mem::replace(&mut again, true),
                    };
                if retry {
                    continue;
                }
                if said.is_empty() {
                    return Err(Halt::Failed(match reply.cut {
                        true => NO_ROOM.into(),
                        false => "The model gave an empty reply. Ask again, or choose another \
                                  model."
                            .into(),
                    }));
                }
                self.history
                    .push(json!({"role": "assistant", "content": said}));
                return Ok(());
            }
            let calls: Vec<_> = reply
                .calls
                .into_iter()
                .map(|(name, arguments)| {
                    self.calls += 1;
                    (format!("call-{}", self.calls), name, arguments)
                })
                .collect();
            let told: Vec<_> = calls
                .iter()
                .map(|(id, name, arguments)| {
                    // A server may refuse a chat whose calls it cannot read.
                    let readable = object(arguments).is_some();
                    let arguments = if readable { arguments.as_str() } else { "{}" };
                    json!({"id": id, "type": "function",
                           "function": {"name": name, "arguments": arguments}})
                })
                .collect();
            let mut message = json!({"role": "assistant", "content": said, "tool_calls": told});
            // Without its thinking the model would make its plan anew at each step.
            if let Some((field, thinking)) = reply.thinking {
                message[field] = json!(thinking);
            }
            self.history.push(message);
            for (id, name, arguments) in calls {
                let done = self.call(&id, &name, &arguments, &node)?;
                self.result(&json!(id), &done);
            }
        }
        Err(Halt::Failed(format!(
            "Stopped after {STEPS} steps. Ask it to go on if that is right."
        )))
    }

    /// `/name` at the start brings that skill along.
    fn with_skill(&self, text: String) -> String {
        let name = text.strip_prefix('/').map(|rest| {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            rest[..end].to_string()
        });
        let skill = name.and_then(|name| tools::skill(self.open.skills.as_deref(), &name).ok());
        match skill {
            Some(skill) => format!("<skill>\n{skill}\n</skill>\n\n{text}"),
            None => text,
        }
    }

    /// One call from its question to what the model is told of it.
    fn call(&mut self, id: &str, name: &str, given: &str, node: &[Value]) -> Result<String, Halt> {
        let root = self.open.root.clone();
        let call = match object(given) {
            Some(input) => Call::new(name, &input, &root, node),
            None => Err("The arguments are not a JSON object.".into()),
        };
        let call = match call {
            Ok(call) => call,
            Err(why) => {
                // The user sees that it was tried. Nothing ran.
                let input = object(given).unwrap_or(json!({}));
                let (id, name) = (id.to_string(), name.to_string());
                self.event(Event::Tool {
                    id: id.clone(),
                    name,
                    input,
                })?;
                let error = Some(why.clone());
                self.event(Event::ToolDone { id, error })?;
                return Ok(why);
            }
        };
        let (id, name, input) = (id.to_string(), call.name.clone(), call.input.clone());
        if call.asks {
            let request = id.clone();
            self.event(Event::Ask {
                request: request.clone(),
                id: id.clone(),
                name,
                input,
            })?;
            let allowed = loop {
                match self.news()? {
                    News::Said(Input::Answer { request: r, allow }) if r == request => break allow,
                    _ => {}
                }
            };
            if !allowed {
                let error = Some("Denied.".into());
                self.event(Event::ToolDone { id, error })?;
                return Ok(DENIED.into());
            }
        } else {
            self.event(Event::Tool {
                id: id.clone(),
                name,
                input,
            })?;
        }
        let (skills, socket) = (self.open.skills.clone(), self.open.tools.clone());
        self.start(move |_, _| call.run(&root, skills.as_deref(), &socket));
        let done = loop {
            match self.news() {
                Ok(News::Did(_, done)) => break done,
                Ok(_) => {}
                Err(halt) => {
                    tools::end_command();
                    return Err(halt);
                }
            }
        };
        let error = done.as_ref().err().cloned();
        self.event(Event::ToolDone { id, error })?;
        Ok(done.unwrap_or_else(|why| why))
    }

    /// The model's next reply, with less of the chat when that does not fit.
    fn reply(&mut self, offered: &[Value]) -> Result<Reply, Halt> {
        loop {
            match self.try_reply(offered) {
                Err(Halt::Failed(why)) if too_long(&why) => {
                    if !shrink(&mut self.history) {
                        return Err(Halt::Failed(format!("{NO_ROOM}\n\n{why}")));
                    }
                }
                Err(Halt::Failed(why)) if why.contains("does not support tools") => {
                    return Err(Halt::Failed(format!(
                        "{why}. Choose a model that can use tools."
                    )));
                }
                other => return other,
            }
        }
    }

    fn try_reply(&mut self, offered: &[Value]) -> Result<Reply, Halt> {
        let server = self.server.clone().expect("the turn found one");
        let model = self.model.clone();
        let model = model.filter(|id| server.models.iter().any(|m| m.id == *id));
        let model = model.unwrap_or_else(|| server.models[0].id.clone());
        let (history, offered) = (self.history.clone(), offered.to_vec());
        let current = self.job.clone();
        self.start(move |job, tx| {
            // Leaving the reply unread ends the work on it at the server.
            let more = |piece| {
                current.load(Ordering::SeqCst) == job && tx.send(News::Piece(job, piece)).is_ok()
            };
            server
                .chat(&model, &history, &offered, more)
                .map(|()| String::new())
        });
        let mut reply = Reply::default();
        let (mut shown, mut thinks) = (0, false);
        loop {
            match self.news()? {
                News::Piece(_, piece) => {
                    reply.take(&piece);
                    let text = visible(&reply.text);
                    let text = text.split(CALL).next().unwrap_or_default();
                    if text.is_empty() && !thinks && reply.thinks() {
                        thinks = true;
                        self.event(Event::Thinking)?;
                    }
                    if text.len() > shown {
                        let delta = text[shown..].to_string();
                        shown = text.len();
                        self.event(Event::Delta(delta))?;
                    }
                }
                News::Did(_, Ok(_)) => return Ok(reply),
                News::Did(_, Err(why)) => return Err(Halt::Failed(why)),
                _ => {}
            }
        }
    }
}

const NO_ROOM: &str = "The model ran out of room. Start a new chat, or give the model a larger \
context in your AI server. 32,000 tokens or more work well.";

fn too_long(why: &str) -> bool {
    let why = why.to_lowercase();
    why.contains("context")
        && ["exceed", "length", "size", "overflow"]
            .iter()
            .any(|w| why.contains(w))
}

/// Takes the oldest thing out of a chat that is too long. False when nothing is left to take.
fn shrink(history: &mut Vec<Value>) -> bool {
    const SMALL: usize = 200;
    const GONE: &str = "(Taken out to save room. Look again if you need it.)";
    let results: Vec<_> = (0..history.len())
        .filter(|&ix| history[ix]["role"] == "tool")
        .collect();
    let large = |ix: &&usize| {
        history[**ix]["content"]
            .as_str()
            .is_some_and(|t| t.len() > SMALL)
    };
    // The last one is what the model is about to work with.
    let old = &results[..results.len().saturating_sub(1)];
    if let Some(&ix) = old.iter().find(large) {
        history[ix]["content"] = json!(GONE);
        return true;
    }
    let mut users = (1..history.len()).filter(|&ix| history[ix]["role"] == "user");
    if let (Some(first), Some(second)) = (users.next(), users.next()) {
        history.drain(first..second);
        return true;
    }
    false
}

/// What a model wrote as a call's arguments. One without any may leave them empty.
fn object(arguments: &str) -> Option<Value> {
    if arguments.trim().is_empty() {
        return Some(json!({}));
    }
    serde_json::from_str(arguments)
        .ok()
        .filter(Value::is_object)
}

/// Where servers put a model's thinking: llama.cpp, LM Studio and vLLM, and Ollama.
const THINKING: &[&str] = &["reasoning_content", "reasoning"];

#[derive(Debug, Default)]
struct Reply {
    text: String,
    /// The thinking, with the name that this server has for it.
    thinking: Option<(&'static str, String)>,
    /// Each call's name and arguments.
    calls: Vec<(String, String)>,
    /// The number the server gives each call.
    numbers: Vec<Value>,
    /// The server ended it before the model did.
    cut: bool,
}

/// How many models write a call, which the server turns into one.
const CALL: &str = "<tool_call>";
const CALL_END: &str = "</tool_call>";

impl Reply {
    /// Finds the calls that the server missed at the end of the text or of the thinking.
    /// Small models forget to end their thinking first.
    fn recover(&mut self) {
        if !self.calls.is_empty() {
            return;
        }
        let thinking = self.thinking.as_mut().map(|(_, thinking)| thinking);
        for text in [Some(&mut self.text), thinking].into_iter().flatten() {
            while let Some(rest) = text.trim_end().strip_suffix(CALL_END) {
                let Some((before, call)) = rest.rsplit_once(CALL) else {
                    break;
                };
                let call: Value = serde_json::from_str(call.trim()).unwrap_or_default();
                let Some(name) = call["name"].as_str() else {
                    break;
                };
                let arguments = call["arguments"].to_string();
                self.calls.insert(0, (name.into(), arguments));
                *text = before.trim_end().into();
            }
            if !self.calls.is_empty() {
                return;
            }
        }
    }

    fn thinks(&self) -> bool {
        self.thinking.is_some() || self.text.trim_start().starts_with("<think>")
    }

    fn take(&mut self, piece: &Value) {
        let choice = &piece["choices"][0];
        self.cut |= choice["finish_reason"] == "length";
        let delta = &choice["delta"];
        self.text += delta["content"].as_str().unwrap_or_default();
        for field in THINKING {
            // vLLM may send it under both names.
            let known = self.thinking.as_ref().is_none_or(|(name, _)| name == field);
            if let Some(more) = delta[field].as_str().filter(|t| known && !t.is_empty()) {
                let (_, all) = self.thinking.get_or_insert((field, String::new()));
                *all += more;
            }
        }
        for part in delta["tool_calls"].as_array().into_iter().flatten() {
            let (number, function) = (&part["index"], &part["function"]);
            let name = function["name"].as_str().unwrap_or_default();
            // A server that gives no numbers sends each call whole, with its name.
            let known = match number.is_null() {
                true => self.calls.len().checked_sub(1).filter(|_| name.is_empty()),
                false => self.numbers.iter().position(|n| n == number),
            };
            let at = known.unwrap_or_else(|| {
                self.calls.push(Default::default());
                self.numbers.push(number.clone());
                self.calls.len() - 1
            });
            let call = &mut self.calls[at];
            // Some repeat the name with each piece.
            if call.0.is_empty() {
                call.0 = name.into();
            }
            match &function["arguments"] {
                Value::String(more) => call.1 += more,
                Value::Object(whole) => call.1 = json!(whole).to_string(),
                _ => {}
            }
        }
    }
}

/// A reply without the thinking that some servers leave at its start.
fn visible(text: &str) -> &str {
    let start = text.trim_start();
    if start.starts_with("<think>") {
        return match start.split_once("</think>") {
            Some((_, rest)) => rest.trim_start(),
            None => "",
        };
    }
    // The tag may still be on its way.
    match "<think>".starts_with(start) {
        true => "",
        false => start,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read as _};
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::time::Duration;

    #[test]
    fn a_reply_is_put_together_from_its_pieces() {
        let mut reply = Reply::default();
        let call = |part: Value| json!({"choices": [{"delta": {"tool_calls": [part]}}]});
        reply.take(&json!({"choices": [{"delta": {"content": "a"}}]}));
        reply.take(&call(
            json!({"index": 0, "function": {"name": "Read", "arguments": "{\"a\""}}),
        ));
        reply.take(&call(
            json!({"index": 1, "function": {"name": "List", "arguments": {}}}),
        ));
        reply.take(&call(json!({"index": 0, "function": {"arguments": ":1}"}})));
        assert_eq!(reply.text, "a");
        let calls = [("Read", "{\"a\":1}"), ("List", "{}")];
        assert_eq!(
            reply.calls,
            calls.map(|(n, a)| (n.to_string(), a.to_string()))
        );

        let mut reply = Reply::default();
        for name in ["Read", "Read"] {
            reply.take(&call(
                json!({"function": {"name": name, "arguments": "{}"}}),
            ));
        }
        assert_eq!(reply.calls.len(), 2);
    }

    #[test]
    fn a_call_that_the_server_missed_is_found_at_the_end_only() {
        let call = |name: &str| {
            format!("<tool_call>\n{{\"name\": \"{name}\", \"arguments\": {{}}}}\n</tool_call>\n")
        };
        let calls = |text: &str, thinking: &str| {
            let mut reply = Reply {
                text: text.into(),
                thinking: Some(("reasoning", thinking.into())),
                ..Reply::default()
            };
            reply.recover();
            let names: Vec<_> = reply.calls.into_iter().map(|(name, _)| name).collect();
            (names.join(" "), reply.text, reply.thinking.unwrap().1)
        };
        let found = calls("", &format!("I look. {}{}", call("Read"), call("List")));
        assert_eq!(found, ("Read List".into(), "".into(), "I look.".into()));
        let found = calls(&format!("So: {}", call("Read")), "");
        assert_eq!(found, ("Read".into(), "So:".into(), "".into()));
        assert_eq!(calls("", &format!("{} or not", call("Read"))).0, "");
        assert_eq!(calls("<tool_call>x</tool_call>", "").0, "");
    }

    #[test]
    fn thinking_is_not_shown() {
        assert_eq!(visible("<thi"), "");
        assert_eq!(visible("<think>so"), "");
        assert_eq!(visible("\n<think>so</think>\n\nYes"), "Yes");
        assert_eq!(visible("<b>"), "<b>");
    }

    #[test]
    fn a_long_chat_loses_its_oldest_results_first_and_then_its_first_turn() {
        let long = "x".repeat(500);
        let tool = |text: &str| json!({"role": "tool", "content": text});
        let user = |text: &str| json!({"role": "user", "content": text});
        let mut history = vec![
            json!({"role": "system"}),
            user("1"),
            tool(&long),
            user("2"),
            tool(&long),
        ];
        assert!(shrink(&mut history));
        assert_ne!(history[2]["content"], long.as_str());
        assert_eq!(history[4]["content"], long.as_str());
        assert!(shrink(&mut history));
        assert_eq!(history[1], user("2"));
        assert!(!shrink(&mut history));
        assert!(too_long("the request exceeds the available context size"));
        assert!(!too_long("connection refused"));
    }

    /// Plays an AI server that gives these replies in turn, and keeps what it was asked.
    fn plays(replies: Vec<Result<Value, &'static str>>) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let kept = asked.clone();
        thread::spawn(move || {
            let mut replies = replies.into_iter();
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut first, mut length) = (String::new(), 0);
                reader.read_line(&mut first).unwrap();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim().to_lowercase();
                    if let Some(n) = header.strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    if header.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let (status, body) = if first.starts_with("GET") {
                    (
                        "200 OK",
                        json!({"data": [{"id": "embed-1"}, {"id": "m1"}]}).to_string(),
                    )
                } else {
                    kept.lock()
                        .unwrap()
                        .push(serde_json::from_slice(&body).unwrap());
                    match replies.next().unwrap() {
                        Ok(delta) => {
                            let piece = json!({"choices": [{"delta": delta}]});
                            ("200 OK", format!("data: {piece}\n\ndata: [DONE]\n\n"))
                        }
                        Err(why) => ("400 Bad Request", json!({"error": why}).to_string()),
                    }
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (address, asked)
    }

    struct Panel {
        to: io::PipeWriter,
        from: Receiver<Event>,
    }

    impl Panel {
        fn open(address: String, root: &std::path::Path) -> Panel {
            let (input, to) = io::pipe().unwrap();
            let (output, out) = io::pipe().unwrap();
            thread::spawn(move || run(BufReader::new(input), out));
            let (tx, from) = mpsc::channel();
            thread::spawn(move || {
                for line in BufReader::new(output).lines().map_while(Result::ok) {
                    let _ = tx.send(serde_json::from_str(&line).unwrap());
                }
            });
            let mut panel = Panel { to, from };
            panel.tell(Input::Open(Open {
                address,
                model: None,
                root: root.into(),
                skills: None,
                tools: "/none".into(),
            }));
            panel
        }

        fn tell(&mut self, input: Input) {
            writeln!(self.to, "{}", line(&input)).unwrap();
        }

        fn next(&self) -> Event {
            self.from.recv_timeout(Duration::from_secs(20)).unwrap()
        }
    }

    fn calls(name: &str, input: Value) -> Result<Value, &'static str> {
        let function = json!({"name": name, "arguments": input.to_string()});
        Ok(json!({"tool_calls": [{"index": 0, "id": "same", "function": function}]}))
    }

    #[test]
    fn a_turn_reads_asks_and_writes_only_what_was_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("a"), "one\n").unwrap();
        let edit = json!({"file_path": "a", "old_string": "one", "new_string": "two"});
        let (address, asked) = plays(vec![
            calls("Read", json!({"file_path": "a"})).map(|mut delta| {
                delta["reasoning_content"] = json!("a plan");
                delta
            }),
            calls("Edit", edit.clone()),
            calls("Edit", edit),
            Ok(json!({"content": "Done."})),
        ]);
        let mut panel = Panel::open(address, &root);
        let Event::Models(models) = panel.next() else {
            panic!("no models");
        };
        assert_eq!(models.len(), 1);
        panel.tell(Input::Say("go".into()));
        assert_eq!(panel.next(), Event::Thinking);
        assert!(matches!(panel.next(), Event::Tool { name, .. } if name == "Read"));
        assert!(matches!(panel.next(), Event::ToolDone { error: None, .. }));
        for allow in [false, true] {
            let Event::Ask { request, .. } = panel.next() else {
                panic!("no question");
            };
            assert_eq!(std::fs::read_to_string(root.join("a")).unwrap(), "one\n");
            panel.tell(Input::Answer { request, allow });
            let Event::ToolDone { error, .. } = panel.next() else {
                panic!("not done");
            };
            assert_eq!(error.is_none(), allow);
        }
        assert_eq!(std::fs::read_to_string(root.join("a")).unwrap(), "two\n");
        assert_eq!(panel.next(), Event::Delta("Done.".into()));
        assert_eq!(panel.next(), Event::Text("Done.".into()));
        assert_eq!(panel.next(), Event::Done { error: None });
        let asked = asked.lock().unwrap();
        let last = asked.last().unwrap();
        assert_eq!(last["model"], "m1");
        assert_eq!(last["messages"][2]["reasoning_content"], "a plan");
        let results: Vec<_> = last["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "tool")
            .map(|m| m["content"].as_str().unwrap())
            .collect();
        assert_eq!(results, ["1: one\n", DENIED, "Changed."]);
    }

    #[test]
    fn a_stop_ends_the_turn_and_the_chat_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let (address, asked) = plays(vec![
            calls("Bash", json!({"command": "ls"})),
            Err("the prompt exceeds the context size"),
            Err("no such luck"),
            Ok(json!({"content": "Yes"})),
        ]);
        let mut panel = Panel::open(address, dir.path());
        panel.next();
        panel.tell(Input::Say("one".into()));
        assert!(matches!(panel.next(), Event::Ask { .. }));
        panel.tell(Input::Stop);
        assert_eq!(panel.next(), Event::Done { error: None });
        // The first turn is dropped to make room, and then the server fails.
        panel.tell(Input::Say("two".into()));
        let error = Some("no such luck".into());
        assert_eq!(panel.next(), Event::Done { error });
        panel.tell(Input::Say("three".into()));
        assert_eq!(panel.next(), Event::Delta("Yes".into()));
        let asked = asked.lock().unwrap();
        let roles = |ix: usize| -> Vec<String> {
            let messages = asked[ix]["messages"].as_array().unwrap();
            let roles = messages.iter().map(|m| m["role"].as_str().unwrap().into());
            roles.collect()
        };
        assert_eq!(
            roles(1),
            ["system", "user", "assistant", "tool", "assistant", "user"]
        );
        assert_eq!(roles(2), ["system", "user"]);
        assert_eq!(roles(3), ["system", "user", "assistant", "user"]);
    }

    #[test]
    fn a_server_that_is_missing_is_said_and_looked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut panel = Panel::open("127.0.0.1:1".into(), dir.path());
        assert_eq!(panel.next(), Event::Models(Vec::new()));
        panel.tell(Input::Say("hi".into()));
        let Event::Done { error: Some(why) } = panel.next() else {
            panic!("no error");
        };
        assert!(why.contains("127.0.0.1:1"), "{why}");
    }
}
