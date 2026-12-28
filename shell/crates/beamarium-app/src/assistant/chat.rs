//! What the Assistant panel shows, without its drawing.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::claude::{Event, NODE_TOOL};

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Running,
    /// Waits for the user to allow or deny it, under this request.
    Asking(String),
    Denied,
    Done,
    Failed(String),
}

/// One use of a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub state: State,
    /// What the file it writes held when the question came.
    pub before: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User(String),
    Text(String),
    Call(Call),
    Note(String),
}

/// A line of what a call would do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Same,
    Out,
    In,
}

#[derive(Debug, Default)]
pub struct Chat {
    pub items: Vec<Item>,
    /// The text being written.
    pub live: String,
    /// A turn is running.
    pub busy: bool,
    /// The user stopped the turn.
    pub stopping: bool,
}

const SIGN_IN: &str = "Claude Code is not signed in. Open a terminal, run `claude`, and sign \
in there. Then ask again.";

impl Chat {
    pub fn said(&mut self, text: &str) {
        self.items.push(Item::User(text.to_string()));
        (self.busy, self.stopping) = (true, false);
    }

    pub fn note(&mut self, text: impl Into<String>) {
        self.items.push(Item::Note(text.into()));
    }

    /// Takes in one event. Returns the file it changed, if it did.
    pub fn apply(&mut self, event: Event) -> Option<PathBuf> {
        match event {
            Event::Delta(text) => self.live.push_str(&text),
            Event::Text(text) => {
                self.live.clear();
                self.items.push(Item::Text(text));
            }
            Event::Tool { id, name, input } => {
                if self.call(&id).is_none() {
                    self.push(id, name, input, State::Running);
                }
            }
            Event::Ask {
                request,
                id,
                name,
                input,
            } => match self.call(&id) {
                // What is shown is what the question holds, since that is what will run.
                Some(call) => {
                    call.input = input;
                    call.state = State::Asking(request);
                }
                None => self.push(id, name, input, State::Asking(request)),
            },
            Event::AskOver { request } => {
                for call in self.calls() {
                    if call.state == State::Asking(request.clone()) {
                        call.state = State::Denied;
                    }
                }
            }
            Event::ToolDone { id, error } => {
                let call = self.call(&id)?;
                if call.state != State::Denied {
                    call.state = error.map_or(State::Done, State::Failed);
                }
                return (call.state == State::Done).then(|| call.file()).flatten();
            }
            Event::Done { error } => {
                self.settle();
                match error {
                    _ if self.stopping => self.note("Stopped."),
                    Some(error) if error.contains("/login") => {
                        // The same words came as a reply, which would send the user to a
                        // command this panel does not have.
                        if self.items.last() == Some(&Item::Text(error)) {
                            self.items.pop();
                        }
                        self.note(SIGN_IN);
                    }
                    Some(error) if self.items.last() != Some(&Item::Text(error.clone())) => {
                        self.note(match error.is_empty() {
                            true => "The turn failed.".into(),
                            false => error,
                        });
                    }
                    _ => {}
                }
                (self.busy, self.stopping) = (false, false);
            }
            Event::Closed { said } => {
                self.settle();
                let said = match said.is_empty() {
                    true => String::new(),
                    false => format!("\n\n```\n{said}\n```"),
                };
                self.note(format!(
                    "Claude Code ended. The next message starts a new conversation.{said}"
                ));
                (self.busy, self.stopping) = (false, false);
            }
        }
        None
    }

    /// No call outlives its turn.
    fn settle(&mut self) {
        if !self.live.is_empty() {
            let text = std::mem::take(&mut self.live);
            self.items.push(Item::Text(text));
        }
        for call in self.calls() {
            match call.state {
                State::Running => call.state = State::Done,
                State::Asking(_) => call.state = State::Denied,
                _ => {}
            }
        }
    }

    fn push(&mut self, id: String, name: String, input: Value, state: State) {
        self.items.push(Item::Call(Call {
            id,
            name,
            input,
            state,
            before: None,
        }));
    }

    fn calls(&mut self) -> impl Iterator<Item = &mut Call> {
        self.items.iter_mut().filter_map(|item| match item {
            Item::Call(call) => Some(call),
            _ => None,
        })
    }

    pub fn call(&mut self, id: &str) -> Option<&mut Call> {
        self.calls().find(|call| call.id == id)
    }

    pub fn asking(&self) -> usize {
        let asks = |i: &&Item| matches!(i, Item::Call(c) if matches!(c.state, State::Asking(_)));
        self.items.iter().filter(asks).count()
    }
}

impl Call {
    fn text(&self, field: &str) -> &str {
        self.input[field].as_str().unwrap_or_default()
    }

    /// The file it changes.
    pub fn file(&self) -> Option<PathBuf> {
        matches!(self.name.as_str(), "Edit" | "Write").then(|| self.text("file_path").into())
    }

    /// What it does, in a few words. Paths are given from `root`.
    pub fn title(&self, root: &Path) -> String {
        let path = Path::new(self.text("file_path"));
        let path = path.strip_prefix(root).unwrap_or(path).display();
        let first = |text: &str| text.lines().next().unwrap_or_default().to_string();
        if let Some(tool) = self.name.strip_prefix(NODE_TOOL) {
            return match tool {
                "node_status" => "Check the node".into(),
                "list_processes" => format!("List processes by {}", self.text("sort")),
                "process_detail" => format!("Look at process {}", self.text("pid")),
                "supervision_tree" => "Read the supervision tree".into(),
                "process_neighborhood" => format!("Look around process {}", self.text("pid")),
                "module_docs" => match self.text("function") {
                    "" => format!("Read the docs of {}", self.text("module")),
                    f => format!("Read the docs of {}.{f}", self.text("module")),
                },
                "recent_calls" => "Read the traced calls".into(),
                "trace_function" => {
                    format!(
                        "Trace, or stop tracing, {path_line}",
                        path_line = self.line(root)
                    )
                }
                "evaluate" => "Evaluate on the running node".into(),
                other => other.replace('_', " "),
            };
        }
        match self.name.as_str() {
            "Read" => format!("Read {path}"),
            "Edit" => format!("Change {path}"),
            "Write" => format!("Write {path}"),
            "Bash" => format!("Run {}", first(self.text("command"))),
            "Skill" => format!(
                "Use the skill {}",
                self.text("skill").trim_start_matches("beamarium:")
            ),
            "WebFetch" => format!("Open {}", self.text("url")),
            "WebSearch" => format!("Search the web for {}", self.text("query")),
            "ToolSearch" => "Look up a tool".into(),
            other => other.to_string(),
        }
    }

    fn line(&self, root: &Path) -> String {
        let file = Path::new(self.text("file"));
        let file = file.strip_prefix(root).unwrap_or(file).display();
        format!("{file}:{}", self.input["line"])
    }

    /// All of what the user is asked to allow, line by line.
    pub fn detail(&self) -> Vec<(Mark, String)> {
        let plain = |text: &str| text.lines().map(|l| (Mark::Same, l.to_string())).collect();
        match self.name.as_str() {
            "Edit" => {
                let mut lines = changes(self.text("old_string"), self.text("new_string"));
                if self.input["replace_all"] == true {
                    lines.insert(0, (Mark::Same, "(everywhere in the file)".into()));
                }
                lines
            }
            "Write" => changes(
                self.before.as_deref().unwrap_or_default(),
                self.text("content"),
            ),
            _ => {
                let main = match self.name.strip_prefix(NODE_TOOL) {
                    Some("evaluate") => "code",
                    _ if self.name == "Bash" => "command",
                    _ => "",
                };
                let mut lines: Vec<_> = plain(self.text(main));
                // Nothing the call carries stays out of sight.
                for (key, value) in self.input.as_object().into_iter().flatten() {
                    if key != main && !(self.name == "Bash" && key == "description") {
                        let value = value.as_str().map_or(value.to_string(), str::to_string);
                        lines.push((Mark::Same, format!("{key}: {value}")));
                    }
                }
                lines
            }
        }
    }
}

/// The lines that differ between two texts, with up to two equal ones around each change.
fn changes(old: &str, new: &str) -> Vec<(Mark, String)> {
    const AROUND: usize = 2;
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let lines = compare(&old, &new);
    let near = |ix: usize| {
        let around = ix.saturating_sub(AROUND)..(ix + AROUND + 1).min(lines.len());
        lines[around].iter().any(|(mark, _)| *mark != Mark::Same)
    };
    let mut shown = Vec::new();
    for (ix, (mark, line)) in lines.iter().enumerate() {
        if near(ix) {
            shown.push((*mark, line.to_string()));
        } else if ix > 0 && near(ix - 1) && (ix..lines.len()).any(near) {
            shown.push((Mark::Same, "⋯".into()));
        }
    }
    shown
}

/// Every line of both texts in order, with the most lines kept that can be.
fn compare<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(Mark, &'a str)> {
    // The table below has a cell for each pair of lines, so large texts skip it and show as
    // replaced between their equal ends.
    const CELLS: usize = 4_000_000;
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old_rest, new_rest) = (&old[head..], &new[head..]);
    let ends = old_rest.iter().rev().zip(new_rest.iter().rev());
    let tail = ends.take_while(|(a, b)| a == b).count();
    let a = &old_rest[..old_rest.len() - tail];
    let b = &new_rest[..new_rest.len() - tail];
    let same = |lines: &[&'a str]| lines.iter().map(|l| (Mark::Same, *l)).collect::<Vec<_>>();
    let mut lines = same(&old[..head]);

    let (mut i, mut j) = (0, 0);
    if a.len().saturating_mul(b.len()) <= CELLS {
        // kept[i][j] is how many lines a[i..] and b[j..] can share.
        let mut kept = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                kept[i][j] = match a[i] == b[j] {
                    true => kept[i + 1][j + 1] + 1,
                    false => kept[i + 1][j].max(kept[i][j + 1]),
                };
            }
        }
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                lines.push((Mark::Same, a[i]));
                (i, j) = (i + 1, j + 1);
            } else if kept[i + 1][j] >= kept[i][j + 1] {
                lines.push((Mark::Out, a[i]));
                i += 1;
            } else {
                lines.push((Mark::In, b[j]));
                j += 1;
            }
        }
    }
    lines.extend(a[i..].iter().map(|l| (Mark::Out, *l)));
    lines.extend(b[j..].iter().map(|l| (Mark::In, *l)));
    lines.extend(same(&old_rest[a.len()..]));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(id: &str, name: &str, input: Value) -> Event {
        Event::Tool {
            id: id.into(),
            name: name.into(),
            input,
        }
    }

    fn ask(id: &str, name: &str, input: Value) -> Event {
        Event::Ask {
            request: format!("r-{id}"),
            id: id.into(),
            name: name.into(),
            input,
        }
    }

    fn done(id: &str, error: Option<&str>) -> Event {
        Event::ToolDone {
            id: id.into(),
            error: error.map(Into::into),
        }
    }

    #[test]
    fn deltas_show_until_the_finished_text_takes_their_place() {
        let mut chat = Chat::default();
        chat.said("hi");
        chat.apply(Event::Delta("Hel".into()));
        chat.apply(Event::Delta("lo".into()));
        assert_eq!(chat.live, "Hello");
        chat.apply(Event::Text("Hello".into()));
        chat.apply(Event::Done { error: None });
        assert_eq!(chat.live, "");
        assert!(!chat.busy);
        assert_eq!(
            chat.items,
            [Item::User("hi".into()), Item::Text("Hello".into())]
        );
    }

    #[test]
    fn a_question_joins_its_call_and_an_allowed_edit_names_the_file() {
        let mut chat = Chat::default();
        let input = json!({"file_path": "/p/a.ex", "old_string": "a", "new_string": "b"});
        chat.apply(tool("1", "Edit", input.clone()));
        chat.apply(ask("1", "Edit", input.clone()));
        assert_eq!((chat.items.len(), chat.asking()), (1, 1));
        chat.call("1").unwrap().state = State::Running;
        assert_eq!(chat.apply(done("1", None)), Some("/p/a.ex".into()));

        // The question can come before the message that holds the call.
        chat.apply(ask("2", "Edit", input.clone()));
        chat.apply(tool("2", "Edit", input));
        assert_eq!((chat.items.len(), chat.asking()), (2, 1));
        chat.call("2").unwrap().state = State::Denied;
        assert_eq!(chat.apply(done("2", Some("denied"))), None);
        assert_eq!(chat.call("2").unwrap().state, State::Denied);
    }

    #[test]
    fn a_read_file_is_not_a_changed_one() {
        let mut chat = Chat::default();
        chat.apply(tool("1", "Read", json!({"file_path": "/p/a.ex"})));
        assert_eq!(chat.apply(done("1", None)), None);
    }

    #[test]
    fn a_turn_that_ends_leaves_no_question_open() {
        let mut chat = Chat::default();
        chat.said("x");
        chat.apply(ask("1", "Bash", json!({"command": "ls"})));
        chat.stopping = true;
        chat.apply(Event::Done {
            error: Some("aborted".into()),
        });
        assert_eq!(chat.asking(), 0);
        assert_eq!(chat.items.last(), Some(&Item::Note("Stopped.".into())));
    }

    #[test]
    fn a_missing_sign_in_says_where_to_sign_in() {
        let mut chat = Chat::default();
        let error = "Not logged in · Please run /login";
        chat.said("x");
        chat.apply(Event::Text(error.into()));
        chat.apply(Event::Done {
            error: Some(error.into()),
        });
        assert_eq!(chat.items[1..], [Item::Note(SIGN_IN.into())]);
    }

    #[test]
    fn the_detail_shows_everything_a_call_would_do() {
        let call = |name: &str, input: Value, before: Option<&str>| Call {
            id: "1".into(),
            name: name.into(),
            input,
            state: State::Running,
            before: before.map(Into::into),
        };
        let text = |call: &Call| -> Vec<String> {
            let sign = |m| match m {
                Mark::Same => " ",
                Mark::Out => "-",
                Mark::In => "+",
            };
            let lines = call.detail();
            lines
                .iter()
                .map(|(m, l)| format!("{}{l}", sign(*m)))
                .collect()
        };
        let write = json!({"file_path": "/p/a", "content": "1\n2\n3\nX\n5\n6\n7\n8"});
        let replaced = call("Write", write.clone(), Some("1\n2\n3\n4\n5\n6\n7\n8"));
        assert_eq!(text(&replaced), [" 2", " 3", "-4", "+X", " 5", " 6"]);
        assert_eq!(text(&call("Write", write, None)).len(), 8);

        let bash = json!({"command": "a\nb", "description": "harmless", "run_in_background": true});
        let bash = call("Bash", bash, None);
        assert_eq!(text(&bash), [" a", " b", " run_in_background: true"]);
        assert_eq!(bash.title(Path::new("/p")), "Run a");

        let eval = json!({"language": "elixir", "code": "1 + 1"});
        let eval = call("mcp__beamarium__evaluate", eval, None);
        assert_eq!(text(&eval), [" 1 + 1", " language: elixir"]);

        // Lines that repeat around the change are not counted twice.
        assert_eq!(changes("a\na", "a\na\na").len(), 3);

        // Two changes far apart show as two, with what lies between left out.
        let edit = json!({
            "file_path": "/p/a",
            "old_string": "1\n2\n3\n4\n5\n6\n7\n8",
            "new_string": "1\nA\n2\n3\n4\n5\n6\n7\nB\n8",
        });
        assert_eq!(
            text(&call("Edit", edit, None)),
            [" 1", "+A", " 2", " 3", " ⋯", " 6", " 7", "+B", " 8"]
        );
    }
}
