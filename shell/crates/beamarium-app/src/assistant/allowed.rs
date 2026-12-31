//! What the user chose to always allow in a project.
//!
//! The choices are kept in the app's own folder, never in the project, so a repository that
//! someone opens cannot bring its own.

use std::collections::BTreeMap;
use std::io;
use std::path::{Component, Path, PathBuf};

use super::chat::Call;
use super::session::NODE_TOOL;

/// One kind of call. It is kept as its words, which are also what the user reads.
pub type Rule = String;

type Projects = BTreeMap<PathBuf, Vec<Rule>>;

pub struct Allowed {
    file: PathBuf,
    root: PathBuf,
    pub rules: Vec<Rule>,
}

impl Allowed {
    pub fn load(file: PathBuf, root: &Path) -> Self {
        let rules = read(&file).ok().and_then(|mut all| all.remove(root));
        Allowed {
            file,
            root: root.to_path_buf(),
            rules: rules.unwrap_or_default(),
        }
    }

    pub fn covers(&self, call: &Call) -> bool {
        let Some(rule) = rule(call, &self.root) else {
            return false;
        };
        // The very same command counts too, since a choice may be older than the wider words.
        let same = |r: &Rule| {
            let line = r.strip_prefix(EXACTLY);
            call.name == "Bash"
                && line.is_some()
                && line == call.input["command"].as_str().map(str::trim)
        };
        self.rules.iter().any(|r| *r == rule || same(r))
    }

    /// The choice holds in this window even when it cannot be saved.
    pub fn add(&mut self, rule: Rule) -> io::Result<()> {
        if !self.rules.contains(&rule) {
            self.rules.push(rule);
        }
        self.save()
    }

    pub fn remove(&mut self, rule: &str) -> io::Result<()> {
        self.rules.retain(|r| r != rule);
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        // Another window may have saved its own project since. A file that cannot be read is
        // left alone.
        let mut all = read(&self.file)?;
        match self.rules.is_empty() {
            true => all.remove(&self.root),
            false => all.insert(self.root.clone(), self.rules.clone()),
        };
        let part = self.file.with_extension("json.part");
        std::fs::write(&part, serde_json::to_string_pretty(&all)?)?;
        std::fs::rename(part, &self.file)
    }
}

fn read(file: &Path) -> io::Result<Projects> {
    match std::fs::read(file) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Projects::new()),
        Err(e) => Err(e),
    }
}

/// What "always" means for a call: as wide as is useful, and no wider than its words say.
/// None is for a call that asks each time.
pub fn rule(call: &Call, root: &Path) -> Option<Rule> {
    let text = |field: &str| call.input[field].as_str().filter(|t| !t.is_empty());
    if let Some(tool) = call.name.strip_prefix(NODE_TOOL) {
        return match tool {
            "evaluate" => Some("Evaluate any code on the running node".into()),
            "trace_function" => Some("Trace any function".into()),
            _ => None,
        };
    }
    match call.name.as_str() {
        "Edit" | "Write" => inside(Path::new(text("file_path")?), root)
            .then(|| "Change this project's files".into()),
        // A deletion asks each time.
        "Patch" => {
            let ours = !call.files().is_empty()
                && call.files().iter().all(|file| inside(file, root))
                && call
                    .changes()
                    .all(|change| change["kind"]["type"] != "delete");
            ours.then(|| "Change this project's files".into())
        }
        "Read" => Some(format!("Read {}", text("file_path")?)),
        "Bash" => {
            // Such as running in the background: more than the command says.
            let plain = ["command", "description", "timeout"];
            let known = call
                .input
                .as_object()?
                .keys()
                .all(|k| plain.contains(&k.as_str()));
            known.then(|| command(text("command").unwrap_or_default()))?
        }
        "WebSearch" => Some("Search the web".into()),
        "WebFetch" => Some(format!("Open pages of {}", host(text("url")?)?)),
        _ => None,
    }
}

const EXACTLY: &str = "Run exactly: ";

/// Settings that change how a build tool waits or prints, and not what it runs.
const HARMLESS: &[&str] = &[
    "HEX_HTTP_CONCURRENCY",
    "HEX_HTTP_TIMEOUT",
    "HEX_OFFLINE",
    "MIX_DEBUG",
    "MIX_OS_CONCURRENCY_LOCK",
    "MIX_QUIET",
    "NO_COLOR",
];

/// The name in `NAME=value`, which a shell takes as a setting when it leads a command.
fn setting(word: &str) -> Option<&str> {
    let (name, _) = word.split_once('=')?;
    let plain = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
    (name.starts_with(|c: char| c.is_ascii_uppercase()) && name.chars().all(plain)).then_some(name)
}

/// A build tool's task with any arguments, or else the very same command. Settings before the
/// tool stay in the words, but for the harmless ones.
fn command(line: &str) -> Option<Rule> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    // These run whatever their arguments say.
    const OPEN: &[&str] = &["do", "run", "eval", "cmd", "as", "shell", "escript.install"];
    let simple = line
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " _-./:=,@+".contains(c));
    let mut words = line.split_whitespace().peekable();
    let mut settings = String::new();
    while let Some(word) = words.next_if(|w| setting(w).is_some()) {
        if !setting(word).is_some_and(|name| HARMLESS.contains(&name)) {
            settings += word;
            settings.push(' ');
        }
    }
    if let (true, Some(tool @ ("mix" | "rebar3")), Some(task)) =
        (simple, words.next(), words.next())
        && task.starts_with(|c: char| c.is_ascii_lowercase())
        && !OPEN.contains(&task)
        && !task.contains([',', '/', '='])
        // `rebar3 a, b` and `mix a + b` chain tasks.
        && !words.any(|w| w == "+" || w.contains(','))
    {
        return Some(format!("Run {settings}{tool} {task} with any arguments"));
    }
    Some(format!("{EXACTLY}{line}"))
}

fn host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    (!host.is_empty() && host.chars().all(plain)).then_some(host)
}

/// Whether `path` is an ordinary file of the project. Hidden files and folders are not:
/// Git, editors and tools run what some of them say.
fn inside(path: &Path, root: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let ordinary = |c: Component| match c {
        Component::Normal(name) => !name.to_string_lossy().starts_with('.'),
        _ => false,
    };
    if rel.as_os_str().is_empty() || !rel.components().all(ordinary) {
        return false;
    }
    // A link could lead out of the project, so the nearest part that exists is resolved.
    let Ok(real_root) = root.canonicalize() else {
        return false;
    };
    let exists = path.ancestors().find(|p| p.symlink_metadata().is_ok());
    let Some(Ok(real)) = exists.map(Path::canonicalize) else {
        return false;
    };
    real.strip_prefix(real_root)
        .is_ok_and(|rel| rel.components().all(ordinary))
}

#[cfg(test)]
mod tests {
    use super::super::chat::State;
    use super::*;
    use serde_json::{Value, json};

    fn call(name: &str, input: Value) -> Call {
        Call {
            id: "1".into(),
            name: name.into(),
            input,
            state: State::Asking("r".into()),
            before: None,
        }
    }

    fn bash(line: &str) -> Option<Rule> {
        rule(&call("Bash", json!({"command": line})), Path::new("/p"))
    }

    #[test]
    fn a_build_task_is_allowed_with_any_arguments_and_others_word_for_word() {
        let test = bash("mix test").unwrap();
        assert_eq!(
            bash("mix test test/a_test.exs:42 --seed 0"),
            Some(test.clone())
        );
        for other in [
            "mix test; rm -rf x",
            "mix test && rm x",
            "mix test $(rm x)",
            "mix test > lib/a.ex",
            "mix test\nrm x",
            "mix test | sh",
            "mix compile",
            "MIX_ENV=prod mix test",
            "mix do test, run",
            "mix test + run -e x",
            "rebar3 eunit, shell",
        ] {
            assert_ne!(bash(other), Some(test.clone()), "{other}");
        }
        for open in [
            "mix run a.exs",
            "mix do test",
            "mix cmd ls",
            "rm -r a",
            "git push",
        ] {
            assert_eq!(bash(open), Some(format!("Run exactly: {open}")));
        }
        let hidden = json!({"command": "mix test", "run_in_background": true});
        assert_eq!(rule(&call("Bash", hidden), Path::new("/p")), None);
        assert_eq!(bash(" "), None);
    }

    #[test]
    fn settings_before_a_build_tool_ask_again_only_when_they_matter() {
        let get = bash("mix deps.get").unwrap();
        for same in [
            "MIX_OS_CONCURRENCY_LOCK=0 mix deps.get",
            "HEX_OFFLINE=1 MIX_OS_CONCURRENCY_LOCK=0 mix deps.get --only test",
        ] {
            assert_eq!(bash(same), Some(get.clone()), "{same}");
        }
        assert_eq!(
            bash("HEX_OFFLINE=1 MIX_ENV=prod mix deps.get --force"),
            Some("Run MIX_ENV=prod mix deps.get with any arguments".into())
        );
        for other in [
            "MIX_ENV=prod mix deps.get",
            "MIX_EXS=b.exs mix deps.get",
            "PATH=/x mix deps.get",
            "HEX_OFFLINE=1 rm mix deps.get",
            "HEX_OFFLINE=$(rm x) mix deps.get",
            "HEX_OFFLINE=1; mix deps.get",
            "HEX_OFFLINE=1\nmix deps.get",
            "HEX_OFFLINE=1",
        ] {
            assert_ne!(bash(other), Some(get.clone()), "{other}");
        }
        let open = "HEX_OFFLINE=1 mix run a.exs";
        assert_eq!(bash(open), Some(format!("Run exactly: {open}")));
    }

    #[test]
    fn an_older_choice_of_the_very_same_command_still_counts() {
        let dir = tempfile::tempdir().unwrap();
        let mut allowed = Allowed::load(dir.path().join("a.json"), Path::new("/p"));
        let line = "MIX_OS_CONCURRENCY_LOCK=0 mix test";
        allowed.add(format!("Run exactly: {line}")).unwrap();
        assert!(allowed.covers(&call("Bash", json!({"command": line}))));
        assert!(!allowed.covers(&call("Bash", json!({"command": "mix test"}))));
        let hidden = json!({"command": line, "cwd": "/elsewhere"});
        assert!(!allowed.covers(&call("Bash", hidden)));
    }

    #[test]
    fn edits_are_allowed_only_for_ordinary_files_of_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let (root, out) = (dir.path().join("p"), dir.path().join("out"));
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(root.join("lib/a.ex"), "").unwrap();
        std::os::unix::fs::symlink(&out, root.join("link")).unwrap();
        std::os::unix::fs::symlink(out.join("gone"), root.join("dangling")).unwrap();
        std::os::unix::fs::symlink(root.join(".git"), root.join("dotgit")).unwrap();
        let covered =
            |path: PathBuf| rule(&call("Edit", json!({"file_path": path})), &root).is_some();
        assert!(covered(root.join("lib/a.ex")));
        assert!(covered(root.join("lib/new/deep/b.ex")));
        for refused in [
            "../out/a",
            ".git/hooks/pre-commit",
            ".mcp.json",
            "link/a",
            "dangling",
            "dotgit/config",
            "lib/../../out/a",
            "",
        ] {
            assert!(!covered(root.join(refused)), "{refused}");
        }
        assert!(!covered(out.join("a")));

        let patch =
            |changes: Value| rule(&call("Patch", json!({"changes": changes})), &root).is_some();
        let (a, b) = (root.join("lib/a.ex"), root.join("lib/b.ex"));
        let update = |to: Value| json!({"type": "update", "move_path": to});
        assert!(patch(json!([{"path": a, "kind": update(json!(b))}])));
        assert!(!patch(
            json!([{"path": a, "kind": update(json!(out.join("b")))}])
        ));
        assert!(!patch(json!([{"path": a, "kind": {"type": "delete"}}])));
        assert!(!patch(json!([
            {"path": a, "kind": update(Value::Null)},
            {"path": root.join(".git/config"), "kind": update(Value::Null)},
        ])));
        assert!(!patch(json!([])));
    }

    #[test]
    fn a_site_is_allowed_by_its_exact_host() {
        let host_rule = |url: &str| rule(&call("WebFetch", json!({"url": url})), Path::new("/p"));
        assert_eq!(
            host_rule("https://hexdocs.pm/a"),
            Some("Open pages of hexdocs.pm".into())
        );
        assert_eq!(host_rule("https://hexdocs.pm@evil.com/a"), None);
        assert_eq!(host_rule("http://hexdocs.pm/a"), None);
    }

    #[test]
    fn choices_are_kept_for_each_project_and_can_be_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("assistant.json");
        let evaluate = call("mcp__beamarium__evaluate", json!({"code": "1"}));
        let (a, b) = (Path::new("/a"), Path::new("/b"));
        let mut first = Allowed::load(file.clone(), a);
        let mut second = Allowed::load(file.clone(), b);
        assert!(!first.covers(&evaluate));
        first.add(rule(&evaluate, a).unwrap()).unwrap();
        second.add("Search the web".into()).unwrap();
        let mut again = Allowed::load(file.clone(), a);
        assert!(again.covers(&evaluate));
        assert!(!Allowed::load(file.clone(), b).covers(&evaluate));
        let words = again.rules[0].clone();
        again.remove(&words).unwrap();
        assert!(!Allowed::load(file.clone(), a).covers(&evaluate));
        assert_eq!(Allowed::load(file.clone(), b).rules, ["Search the web"]);

        // A damaged file allows nothing and is not written over.
        std::fs::write(&file, "{oops").unwrap();
        let mut damaged = Allowed::load(file.clone(), b);
        assert!(damaged.rules.is_empty());
        assert!(damaged.add("Search the web".into()).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{oops");
    }
}
