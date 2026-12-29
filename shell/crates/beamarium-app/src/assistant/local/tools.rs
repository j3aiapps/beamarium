//! What a local model can do: look around in the project, and ask to change it.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use ignore::WalkBuilder;
use serde_json::{Value, json};

use super::super::session::{LOOKS, NODE_TOOL};

/// The most of a result the model gets. Local models have little room, often 8,000 to
/// 32,000 tokens for the whole chat.
const RESULT: usize = 12_000;
const LINES: usize = 300;
const FILES: usize = 200;
const MATCHES: usize = 60;
/// A longer line is cut, such as one of a minified file.
const LINE: usize = 300;
/// The largest file that is searched or read.
const FILE: u64 = 4 * 1024 * 1024;
const COMMAND: Duration = Duration::from_secs(300);

/// The process group of the command that runs, or 0.
static RUNNING: AtomicI32 = AtomicI32::new(0);

pub fn end_command() {
    let group = RUNNING.swap(0, Ordering::SeqCst);
    if group > 0 {
        // SAFETY: only sends a signal. The number is set while its process is not waited for.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    }
}

fn tool(name: &str, about: &str, fields: Value, required: &[&str]) -> Value {
    json!({"type": "function", "function": {
        "name": name,
        "description": about,
        "parameters": {"type": "object", "properties": fields, "required": required},
    }})
}

pub fn list() -> Vec<Value> {
    let text = |about: &str| json!({"type": "string", "description": about});
    let path = || text("Path from the project's folder");
    vec![
        tool(
            "Read",
            "Read a text file, with line numbers.",
            json!({
                "file_path": path(),
                "offset": {"type": "integer", "description": "First line, from 1"},
                "limit": {"type": "integer", "description": "Number of lines"},
            }),
            &["file_path"],
        ),
        tool(
            "List",
            "List the files under a folder. Files that Git ignores are left out.",
            json!({"path": text("Folder from the project's folder. Leave out for all of it")}),
            &[],
        ),
        tool(
            "Search",
            "Search the project's files for a regular expression. Gives file:line: text.",
            json!({
                "pattern": text("Regular expression"),
                "path": text("Folder or file to search. Leave out for the whole project"),
            }),
            &["pattern"],
        ),
        tool(
            "Edit",
            "Replace text in a file. old_string must be in the file exactly once, with the \
             same spaces, and without line numbers.",
            json!({
                "file_path": path(),
                "old_string": text("The text to replace"),
                "new_string": text("The new text"),
            }),
            &["file_path", "old_string", "new_string"],
        ),
        tool(
            "Write",
            "Write a new file, or all of an existing one.",
            json!({"file_path": path(), "content": text("The whole text of the file")}),
            &["file_path", "content"],
        ),
        tool(
            "Bash",
            "Run one shell command in the project's folder, such as mix test.",
            json!({"command": text("The command")}),
            &["command"],
        ),
        tool(
            "Skill",
            "Load the instructions of a skill.",
            json!({"skill": text("The skill's name")}),
            &["skill"],
        ),
    ]
}

/// A call that is ready to run or to be asked about.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub name: String,
    pub input: Value,
    /// It waits for the user.
    pub asks: bool,
}

fn field<'a>(input: &'a Value, name: &str) -> Result<&'a str, String> {
    let text = input[name].as_str();
    text.ok_or_else(|| format!("{name} is missing, or is not text."))
}

/// `path` from the project's folder, with `.` and `..` worked out.
fn resolve(root: &Path, path: &str) -> PathBuf {
    let mut whole = PathBuf::new();
    for part in root.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                whole.pop();
            }
            part => whole.push(part),
        }
    }
    whole
}

/// Whether the file is in the project after its links are followed.
fn inside(root: &Path, path: &Path) -> bool {
    let real = path.canonicalize();
    let root = root.canonicalize();
    real.is_ok_and(|real| root.is_ok_and(|root| real.starts_with(root)))
}

impl Call {
    /// Checks what the model asked for, so the user is not asked about a call that cannot
    /// work. The input that comes out is what the user sees and what runs.
    pub fn new(name: &str, given: &Value, root: &Path, node: &[Value]) -> Result<Call, String> {
        let call = |input: Value, asks: bool| Call {
            name: name.into(),
            input,
            asks,
        };
        let file = || field(given, "file_path").map(|path| resolve(root, path));
        Ok(match name {
            "Read" => {
                let path = file()?;
                if !path.is_file() {
                    return Err(format!("There is no file {}.", path.display()));
                }
                let mut input = json!({"file_path": path});
                for name in ["offset", "limit"] {
                    // Some models put numbers in quotes.
                    let given = &given[name];
                    let number = given.as_u64();
                    if let Some(n) = number.or_else(|| given.as_str()?.parse().ok()) {
                        input[name] = json!(n);
                    }
                }
                let asks = !inside(root, &path);
                call(input, asks)
            }
            "List" | "Search" => {
                let path = resolve(root, given["path"].as_str().unwrap_or_default());
                if !inside(root, &path) {
                    return Err("Only the project's own files can be looked through.".into());
                }
                let mut input = json!({"path": path});
                if name == "Search" {
                    let pattern = field(given, "pattern")?;
                    regex::Regex::new(pattern).map_err(|e| e.to_string())?;
                    input["pattern"] = json!(pattern);
                }
                call(input, false)
            }
            "Edit" => {
                let input = json!({
                    "file_path": file()?,
                    "old_string": field(given, "old_string")?,
                    "new_string": field(given, "new_string")?,
                });
                edited(&input)?;
                call(input, true)
            }
            "Write" => call(
                json!({"file_path": file()?, "content": field(given, "content")?}),
                true,
            ),
            "Bash" => {
                let command = field(given, "command")?;
                if command.trim().is_empty() {
                    return Err("The command is empty.".into());
                }
                call(json!({"command": command}), true)
            }
            "Skill" => call(json!({"skill": field(given, "skill")?}), false),
            _ if node.iter().any(|tool| tool["function"]["name"] == name) => {
                let looks = name
                    .strip_prefix(NODE_TOOL)
                    .is_some_and(|tool| LOOKS.contains(&tool));
                call(given.clone(), !looks)
            }
            _ => return Err(format!("There is no tool {name}.")),
        })
    }

    /// Does it. An error is told to the model too.
    pub fn run(&self, root: &Path, skills: Option<&Path>, node: &Path) -> Result<String, String> {
        let input = &self.input;
        let path = || Path::new(input["file_path"].as_str().unwrap_or_default());
        let done = match self.name.as_str() {
            "Read" => read(path(), input),
            "List" => Ok(files(root, Path::new(field(input, "path")?))),
            "Search" => search(
                root,
                Path::new(field(input, "path")?),
                field(input, "pattern")?,
            ),
            "Edit" => {
                std::fs::write(path(), edited(input)?).map_err(|e| e.to_string())?;
                Ok("Changed.".into())
            }
            "Write" => {
                if let Some(folder) = path().parent() {
                    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
                }
                std::fs::write(path(), field(input, "content")?).map_err(|e| e.to_string())?;
                Ok("Written.".into())
            }
            "Bash" => command(field(input, "command")?, root),
            "Skill" => skill(skills, field(input, "skill")?),
            name => {
                let name = name.strip_prefix(NODE_TOOL).unwrap_or(name);
                on_node(node, name, input)
            }
        };
        match done {
            Ok(text) => Ok(shortened(text)),
            Err(text) => Err(shortened(text)),
        }
    }
}

/// Keeps the ends, since a command says what went wrong last.
fn shortened(text: String) -> String {
    let count = text.chars().count();
    if count <= RESULT {
        return text;
    }
    let head: String = text.chars().take(RESULT / 3).collect();
    let tail: String = text.chars().skip(count - RESULT * 2 / 3).collect();
    format!("{head}\n[... cut ...]\n{tail}")
}

fn text_of(path: &Path) -> Result<String, String> {
    let size = path.metadata().map_err(|e| e.to_string())?.len();
    if size > FILE {
        return Err("The file is too large.".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "It is not a text file.".into())
}

fn cut(line: &str) -> String {
    match line.char_indices().nth(LINE) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.into(),
    }
}

fn read(path: &Path, input: &Value) -> Result<String, String> {
    let text = text_of(path)?;
    let from = input["offset"].as_u64().unwrap_or(1).max(1) as usize;
    let limit = input["limit"].as_u64().unwrap_or(LINES as u64) as usize;
    let total = text.lines().count();
    let mut shown = String::new();
    let mut next = from;
    for line in text.lines().skip(from - 1).take(limit.clamp(1, LINES)) {
        if shown.len() > RESULT / 2 {
            break;
        }
        shown += &format!("{next}: {}\n", cut(line));
        next += 1;
    }
    if next <= total {
        shown += &format!("[The file has {total} lines. Go on with offset {next}.]\n");
    }
    Ok(match shown.is_empty() {
        true => "The file has no such lines.".into(),
        false => shown,
    })
}

/// The files under `dir`, by their paths from `root`.
fn walk(root: &Path, dir: &Path) -> impl Iterator<Item = (PathBuf, String)> {
    let root = root.to_path_buf();
    // What Git ignores is left out, unless it is asked for, such as a folder in deps.
    WalkBuilder::new(dir)
        .parents(dir == root)
        .require_git(false)
        .sort_by_file_path(|a, b| a.cmp(b))
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(move |entry| {
            let path = entry.into_path();
            let short = path.strip_prefix(&root).unwrap_or(&path);
            let short = short.display().to_string();
            (path, short)
        })
}

fn files(root: &Path, dir: &Path) -> String {
    let mut names: Vec<_> = walk(root, dir)
        .map(|(_, name)| name)
        .take(FILES + 1)
        .collect();
    if names.is_empty() {
        return "There are no files.".into();
    }
    if names.len() > FILES {
        names[FILES] = "[There are more. List a folder.]".into();
    }
    names.join("\n")
}

fn search(root: &Path, dir: &Path, pattern: &str) -> Result<String, String> {
    let pattern = regex::Regex::new(pattern).map_err(|e| e.to_string())?;
    let mut found = Vec::new();
    for (path, name) in walk(root, dir) {
        let Ok(text) = text_of(&path) else { continue };
        for (ix, line) in text.lines().enumerate() {
            if !pattern.is_match(line) {
                continue;
            }
            if found.len() == MATCHES {
                found.push("[There are more. Search for less.]".into());
                return Ok(found.join("\n"));
            }
            found.push(format!("{name}:{}: {}", ix + 1, cut(line.trim())));
        }
    }
    Ok(match found.is_empty() {
        true => "Nothing matches.".into(),
        false => found.join("\n"),
    })
}

/// The file's text after the edit.
fn edited(input: &Value) -> Result<String, String> {
    let (old, new) = (field(input, "old_string")?, field(input, "new_string")?);
    let path = field(input, "file_path")?;
    let text = text_of(Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
    if old == new {
        return Err("old_string and new_string are the same.".into());
    }
    match text.matches(old).count() {
        _ if old.is_empty() => Err("old_string is empty. Use Write for a new file.".into()),
        1 => Ok(text.replacen(old, new, 1)),
        0 => Err("old_string is not in the file. Read the file again and copy it exactly.".into()),
        n => Err(format!(
            "old_string is in the file {n} times. Take in more lines around it."
        )),
    }
}

fn command(line: &str, root: &Path) -> Result<String, String> {
    let (mut output, writer) = std::io::pipe().map_err(|e| e.to_string())?;
    let mut shell = Command::new("/bin/sh");
    shell
        .args(["-c", line])
        .current_dir(root)
        // Nobody is there to turn pages or to type.
        .envs([("PAGER", "cat"), ("GIT_PAGER", "cat"), ("TERM", "dumb")])
        .stdin(Stdio::null())
        .stdout(writer.try_clone().map_err(|e| e.to_string())?)
        .stderr(writer)
        .process_group(0);
    let mut child = shell.spawn().map_err(|e| e.to_string())?;
    // The writing ends in this process would keep the output open.
    drop(shell);
    RUNNING.store(child.id() as i32, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0; 8192];
        while let Ok(n @ 1..) = output.read(&mut chunk) {
            if tx.send(chunk[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    let by = Instant::now() + COMMAND;
    let mut said = Vec::new();
    let mut late = false;
    let status = loop {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
            said.extend(chunk);
            // The middle is cut later, so a flood need not be kept.
            if said.len() > 1024 * 1024 {
                said.drain(..512 * 1024);
            }
        }
        match child.try_wait() {
            Ok(None) if Instant::now() < by => {}
            Ok(None) => {
                late = true;
                end_command();
                break child.wait().ok();
            }
            Ok(status) => break status,
            Err(_) => break None,
        }
    };
    // What it left in the background ends with it, as nobody would see it again.
    end_command();
    // One that left its group may hold the output open.
    while let Ok(chunk) = rx.recv_timeout(Duration::from_millis(200)) {
        said.extend(chunk);
        if said.len() > 2 * 1024 * 1024 {
            break;
        }
    }
    let said = String::from_utf8_lossy(&said).trim().to_string();
    let status = status.unwrap_or_default();
    match (status.code(), status.signal()) {
        _ if late => Err(format!("{said}\n[Ended after 5 minutes.]")),
        (Some(0), _) if said.is_empty() => Ok("Done, with no output.".into()),
        (Some(0), _) => Ok(said),
        (Some(code), _) => Err(format!("{said}\n[Exit code {code}.]")),
        (None, signal) => Err(format!(
            "{said}\n[Ended by signal {}.]",
            signal.unwrap_or(0)
        )),
    }
}

/// A skill's instructions, by the name people and the panel use for it.
pub fn skill(skills: Option<&Path>, name: &str) -> Result<String, String> {
    let name = name.trim_start_matches("beamarium:");
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let file = skills.filter(|_| !name.is_empty() && name.chars().all(plain));
    let file = file.map(|dir| dir.join("skills").join(name).join("SKILL.md"));
    let text = file.and_then(|file| std::fs::read_to_string(file).ok());
    text.ok_or_else(|| format!("There is no skill {name}."))
}

/// Asks the core's tool server one thing.
fn request(socket: &Path, method: &str, params: Value) -> Result<Value, String> {
    let gone = |e: std::io::Error| format!("Beamarium's core did not answer: {e}");
    let mut stream = UnixStream::connect(socket).map_err(gone)?;
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    stream
        .write_all(format!("{request}\n").as_bytes())
        .map_err(gone)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(gone)?;
    let answer: Value = serde_json::from_str(&line).unwrap_or_default();
    match answer["error"]["message"].as_str() {
        Some(why) => Err(why.into()),
        None => Ok(answer["result"].clone()),
    }
}

/// The core's tools, in the form a model gets them. None while the core is not there.
pub fn node_tools(socket: &Path) -> Vec<Value> {
    let listed = request(socket, "tools/list", json!({})).unwrap_or_default();
    let tools = listed["tools"].as_array().into_iter().flatten();
    tools
        .filter_map(|tool| {
            Some(json!({"type": "function", "function": {
                "name": format!("{NODE_TOOL}{}", tool["name"].as_str()?),
                "description": tool["description"],
                "parameters": tool["inputSchema"],
            }}))
        })
        .collect()
}

fn on_node(socket: &Path, name: &str, input: &Value) -> Result<String, String> {
    let params = json!({"name": name, "arguments": input});
    let result = request(socket, "tools/call", params)?;
    let parts = result["content"].as_array().into_iter().flatten();
    let text: Vec<_> = parts.filter_map(|part| part["text"].as_str()).collect();
    match result["isError"] == true {
        true => Err(text.join("\n")),
        false => Ok(text.join("\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("p");
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::create_dir_all(root.join("deps/x")).unwrap();
        std::fs::write(root.join("lib/a.ex"), "one\ntwo\ntwo\n").unwrap();
        std::fs::write(root.join("deps/x/x.ex"), "two\n").unwrap();
        std::fs::write(root.join(".gitignore"), "/deps/\n").unwrap();
        std::fs::write(root.join("../secret"), "two\n").unwrap();
        (dir, root)
    }

    fn run(root: &Path, name: &str, input: Value) -> Result<String, String> {
        Call::new(name, &input, root, &[])?.run(root, None, Path::new("/none"))
    }

    #[test]
    fn looking_in_the_project_needs_no_question_and_outside_it_does() {
        let (_dir, root) = project();
        std::os::unix::fs::symlink(root.join("../secret"), root.join("link")).unwrap();
        let asks = |path: &str| {
            let call = Call::new("Read", &json!({"file_path": path}), &root, &[]);
            call.unwrap().asks
        };
        assert!(!asks("lib/a.ex"));
        assert!(!asks("lib/../lib/a.ex"));
        assert!(asks("../secret"));
        assert!(asks("link"));
        assert!(run(&root, "List", json!({"path": ".."})).is_err());
        assert!(run(&root, "Search", json!({"pattern": "two", "path": "link"})).is_err());
    }

    #[test]
    fn what_changes_or_runs_something_asks() {
        let (_dir, root) = project();
        let node: Vec<_> = ["evaluate", "node_status", "new_one"]
            .iter()
            .map(|name| json!({"function": {"name": format!("{NODE_TOOL}{name}")}}))
            .collect();
        for (name, input, asks) in [
            ("Write", json!({"file_path": "b", "content": ""}), true),
            ("Bash", json!({"command": "ls"}), true),
            ("mcp__beamarium__evaluate", json!({"code": "1"}), true),
            ("mcp__beamarium__new_one", json!({}), true),
            ("mcp__beamarium__node_status", json!({}), false),
        ] {
            assert_eq!(Call::new(name, &input, &root, &node).unwrap().asks, asks);
        }
        assert!(Call::new("mcp__beamarium__other", &json!({}), &root, &node).is_err());
    }

    #[test]
    fn a_file_is_read_in_parts_and_searched() {
        let (_dir, root) = project();
        let part = run(
            &root,
            "Read",
            json!({"file_path": "lib/a.ex", "offset": "2", "limit": 1}),
        );
        assert_eq!(
            part.unwrap(),
            "2: two\n[The file has 3 lines. Go on with offset 3.]\n"
        );
        let found = run(&root, "Search", json!({"pattern": "^t.o$"})).unwrap();
        assert_eq!(found, "lib/a.ex:2: two\nlib/a.ex:3: two");
        let found = run(&root, "Search", json!({"pattern": "two", "path": "deps/x"}));
        assert_eq!(found.unwrap(), "deps/x/x.ex:1: two");
        assert_eq!(run(&root, "List", json!({})).unwrap(), "lib/a.ex");
    }

    #[test]
    fn an_edit_must_fit_one_place() {
        let (_dir, root) = project();
        let edit = |old: &str, new: &str| {
            let input = json!({"file_path": "lib/a.ex", "old_string": old, "new_string": new});
            run(&root, "Edit", input)
        };
        assert!(edit("two", "2").unwrap_err().contains("2 times"));
        assert!(edit("none", "2").unwrap_err().contains("not in the file"));
        edit("one\n", "1\n").unwrap();
        let text = std::fs::read_to_string(root.join("lib/a.ex")).unwrap();
        assert_eq!(text, "1\ntwo\ntwo\n");
        run(
            &root,
            "Write",
            json!({"file_path": "new/b.ex", "content": "b"}),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(root.join("new/b.ex")).unwrap(), "b");
    }

    #[test]
    fn a_command_tells_its_output_and_how_it_ended() {
        let (_dir, root) = project();
        let sh = |line: &str| run(&root, "Bash", json!({"command": line}));
        assert_eq!(sh("ls lib; echo e >&2").unwrap(), "a.ex\ne");
        assert_eq!(sh("echo no; exit 3").unwrap_err(), "no\n[Exit code 3.]");
        // What goes to the background does not hold up the answer.
        let started = Instant::now();
        assert_eq!(sh("sleep 20 & echo ok").unwrap(), "ok");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_skill_is_only_one_that_ships() {
        let skills = super::super::super::session::skills();
        assert!(
            skill(skills.as_deref(), "beamarium:debug-live")
                .unwrap()
                .contains("running node")
        );
        assert!(skill(skills.as_deref(), "../skills/debug-live").is_err());
    }
}
