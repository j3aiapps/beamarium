use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use beamarium_lsp::lsp_types::request::HoverRequest;
use beamarium_lsp::lsp_types::{
    HoverContents, HoverParams, MarkedString, Position, TextDocumentIdentifier,
    TextDocumentPositionParams,
};
use beamarium_lsp::{Binary, Config, Host, LspClient, Status, TextChange, file_uri};
use beamarium_servers::Version;
use serde_json::Value;

#[derive(Default)]
struct Probe {
    statuses: Mutex<Vec<Status>>,
    changed: Condvar,
    reported: Mutex<Vec<Binary>>,
}

struct TestHost {
    exe: PathBuf,
    probe: Arc<Probe>,
}

impl Host for TestHost {
    fn binary(&self) -> Result<Binary, String> {
        if !self.exe.exists() {
            return Err(format!("not found at {}", self.exe.display()));
        }
        Ok(Binary {
            exe: self.exe.clone(),
            version: Some(Version::parse("0.2.4").unwrap()),
        })
    }

    fn status(&self, status: &Status) {
        self.probe.statuses.lock().unwrap().push(status.clone());
        self.probe.changed.notify_all();
    }

    fn report_failed(&self, binary: &Binary) {
        self.probe.reported.lock().unwrap().push(binary.clone());
    }
}

struct Fixture {
    client: LspClient,
    probe: Arc<Probe>,
    log: PathBuf,
    _dir: TempDir,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn start(name: &str, mode: &str, backoff_ms: u64, exe: Option<PathBuf>) -> Fixture {
    let dir = std::env::temp_dir().join(format!("bm-lsp-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("received.jsonl");
    let mut config = Config::new(
        &beamarium_lsp::SERVERS[0],
        dir.clone(),
        [
            ("FAKE_LSP_LOG".to_string(), log.display().to_string()),
            ("FAKE_LSP_MODE".to_string(), mode.to_string()),
        ]
        .into(),
    );
    config.args = vec![];
    config.backoff = Duration::from_millis(backoff_ms);
    config.init_timeout = Duration::from_secs(10);
    let probe = Arc::new(Probe::default());
    let host = TestHost {
        exe: exe.unwrap_or_else(|| env!("CARGO_BIN_EXE_fake_lsp").into()),
        probe: probe.clone(),
    };
    Fixture {
        client: LspClient::start(config, host),
        probe,
        log,
        _dir: TempDir(dir),
    }
}

impl Fixture {
    /// Waits until the statuses so far satisfy `done`, and returns them.
    fn wait(&self, what: &str, done: impl Fn(&[Status]) -> bool) -> Vec<Status> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut statuses = self.probe.statuses.lock().unwrap();
        while !done(&statuses) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no {what}; statuses {statuses:?}");
            statuses = self.probe.changed.wait_timeout(statuses, left).unwrap().0;
        }
        statuses.clone()
    }

    fn readies(&self, n: usize) {
        self.wait(&format!("Ready number {n}"), |s| {
            s.iter().filter(|s| **s == Status::Ready).count() >= n
        });
    }

    fn kill(&self) {
        let pid = self.client.pid().expect("the server runs");
        // SAFETY: kill(2) on a pid this test's client started.
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
    }

    fn replace(&self, version: i32, text: &str) {
        let change = TextChange {
            range: None,
            text: text.into(),
        };
        self.client
            .change(uri(), version, vec![change], text.into());
    }

    fn received(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

fn uri() -> beamarium_lsp::lsp_types::Uri {
    file_uri(std::path::Path::new("/project/lib/a b.ex"))
}

#[test]
fn a_crash_restarts_and_reopens_the_current_text() {
    let f = start("crash", "ok", 300, None);
    f.client.open(uri(), "elixir", 1, "v1".into());
    f.readies(1);
    f.replace(2, "v2");
    let first_pid = f.client.pid().unwrap();
    f.kill();
    f.wait("Restarting(1)", |s| {
        s.last() == Some(&Status::Restarting(1))
    });
    f.replace(3, "v3");
    f.readies(2);

    let statuses = f.probe.statuses.lock().unwrap().clone();
    assert_eq!(
        statuses,
        [
            Status::Starting,
            Status::Initializing,
            Status::Ready,
            Status::Restarting(1),
            Status::Starting,
            Status::Initializing,
            Status::Ready,
        ]
    );
    let second_pid = f.client.pid().unwrap();
    assert_ne!(first_pid, second_pid);
    let deadline = Instant::now() + Duration::from_secs(5);
    let reopened = loop {
        let opened = f
            .received()
            .into_iter()
            .find(|m| m["pid"] == second_pid && m["method"] == "textDocument/didOpen");
        if let Some(opened) = opened {
            break opened;
        }
        assert!(
            Instant::now() < deadline,
            "no didOpen to the restarted server"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let doc = &reopened["params"]["textDocument"];
    assert_eq!(doc["text"], "v3", "reopen sends the current text");
    assert_eq!(doc["version"], 3);
    assert_eq!(doc["uri"], "file:///project/lib/a%20b.ex");
    assert_eq!(
        beamarium_lsp::file_path(&uri()).unwrap(),
        std::path::Path::new("/project/lib/a b.ex")
    );
    assert!(f.probe.reported.lock().unwrap().is_empty());
}

#[test]
fn six_crashes_in_the_window_fail_and_report_then_restart_recovers() {
    let f = start("six", "ok", 5, None);
    f.readies(1);
    for n in 1..=5 {
        f.kill();
        f.readies(n + 1);
    }
    f.kill();
    let statuses = f.wait("Failed", |s| {
        matches!(s.last(), Some(Status::Failed { .. }))
    });
    let restarts: Vec<_> = statuses
        .iter()
        .filter_map(|s| match s {
            Status::Restarting(n) => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(restarts, [1, 2, 3, 4, 5]);
    let Some(Status::Failed { reason, .. }) = statuses.last() else {
        unreachable!()
    };
    assert!(reason.starts_with("exited 6 times in 180 s"), "{reason}");
    assert_eq!(f.probe.reported.lock().unwrap().len(), 1);
    assert_eq!(f.client.status().text("Expert"), "Expert stopped");

    f.client.restart();
    f.readies(7);
    assert_eq!(f.client.status().text("Expert"), "Expert ready");
}

#[test]
fn two_failed_initialize_calls_fail_and_report() {
    let f = start("init", "fail-init", 5, None);
    let statuses = f.wait("Failed", |s| {
        matches!(s.last(), Some(Status::Failed { .. }))
    });
    assert!(statuses.contains(&Status::Restarting(1)));
    assert!(!statuses.contains(&Status::Ready));
    let Some(Status::Failed { reason, .. }) = statuses.last() else {
        unreachable!()
    };
    assert!(reason.starts_with("initialize failed twice"), "{reason}");
    let reported = f.probe.reported.lock().unwrap().clone();
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].version.as_ref().unwrap().as_str(), "0.2.4");
}

#[test]
fn a_missing_binary_fails_without_reporting() {
    let f = start("missing", "ok", 5, Some("/nonexistent/expert".into()));
    let statuses = f.wait("Failed", |s| {
        matches!(s.last(), Some(Status::Failed { .. }))
    });
    assert_eq!(statuses[0], Status::Starting);
    let Some(Status::Failed { reason, .. }) = statuses.last() else {
        unreachable!()
    };
    assert_eq!(reason, "not found at /nonexistent/expert");
    assert!(f.probe.reported.lock().unwrap().is_empty());
}

#[test]
fn requests_parse_into_lsp_types() {
    let f = start("hover", "ok", 5, None);
    f.readies(1);
    let params = HoverParams {
        text_document_position_params: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: uri() },
            position: Position::new(0, 0),
        },
        work_done_progress_params: Default::default(),
    };
    let hover = futures::executor::block_on(f.client.request::<HoverRequest>(None, params))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        hover.contents,
        HoverContents::Scalar(MarkedString::String("fake hover at null".into()))
    );
    assert!(f.client.capabilities().unwrap().hover_provider.is_some());
}

#[test]
fn dropping_the_client_stops_the_server() {
    let f = start("drop", "ok", 5, None);
    f.readies(1);
    let pid = f.client.pid().unwrap() as i32;
    drop(f.client);
    // SAFETY: signal 0 only checks whether the pid exists.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the server is gone");
    let methods: Vec<_> = std::fs::read_to_string(&f.log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["method"].clone())
        .collect();
    assert!(
        methods.ends_with(&["shutdown".into(), "exit".into()]),
        "{methods:?}"
    );
}

#[test]
fn a_binary_that_cannot_start_fails_and_reports() {
    let exe = std::env::temp_dir().join(format!("bm-lsp-{}-noexec-binary", std::process::id()));
    std::fs::write(&exe, "not a program").unwrap();
    let f = start("noexec", "ok", 5, Some(exe.clone()));
    let statuses = f.wait("Failed", |s| {
        matches!(s.last(), Some(Status::Failed { .. }))
    });
    let _ = std::fs::remove_file(&exe);
    let Some(Status::Failed { reason, .. }) = statuses.last() else {
        unreachable!()
    };
    assert!(reason.starts_with("cannot start"), "{reason}");
    assert_eq!(
        f.probe.reported.lock().unwrap().clone(),
        [Binary {
            exe,
            version: Some(Version::parse("0.2.4").unwrap()),
        }],
        "a version that cannot start rolls back"
    );
}

#[test]
fn kills_during_initialize_are_crashes_not_failed_initialize_calls() {
    let f = start("killinit", "hang-init", 5, None);
    for n in 1..=2 {
        f.wait(&format!("Initializing number {n}"), |s| {
            s.iter().filter(|s| **s == Status::Initializing).count() >= n
        });
        f.kill();
        f.wait(&format!("Restarting({n})"), |s| {
            s.contains(&Status::Restarting(n as u32))
        });
    }
    let statuses = f.probe.statuses.lock().unwrap().clone();
    assert!(
        !statuses.iter().any(|s| matches!(s, Status::Failed { .. })),
        "{statuses:?}"
    );
    assert!(f.probe.reported.lock().unwrap().is_empty());
}

#[test]
fn a_failed_initialize_clears_the_pid_while_restarting() {
    let f = start("initpid", "fail-init", 2_000, None);
    f.wait("Restarting(1)", |s| s.contains(&Status::Restarting(1)));
    assert_eq!(f.client.pid(), None);
}

#[test]
fn opening_an_open_document_again_changes_it() {
    let f = start("reopen", "ok", 5, None);
    f.client.open(uri(), "elixir", 1, "v1".into());
    f.readies(1);
    f.client.open(uri(), "elixir", 2, "v2".into());
    let deadline = Instant::now() + Duration::from_secs(5);
    let changed = loop {
        let received = f.received();
        if let Some(change) = received
            .iter()
            .find(|m| m["method"] == "textDocument/didChange")
        {
            break (received.clone(), change.clone());
        }
        assert!(Instant::now() < deadline, "no didChange");
        std::thread::sleep(Duration::from_millis(10));
    };
    let (received, change) = changed;
    let opens = received
        .iter()
        .filter(|m| m["method"] == "textDocument/didOpen")
        .count();
    assert_eq!(opens, 1, "one didOpen per server");
    assert_eq!(change["params"]["contentChanges"][0]["text"], "v2");
    assert_eq!(change["params"]["textDocument"]["version"], 2);
}

fn big(n: usize) -> String {
    "x".repeat(n)
}

#[test]
fn a_server_that_stops_reading_cannot_hang_stop() {
    let f = start("deaf", "deaf", 5, None);
    f.client.open(uri(), "elixir", 1, "v1".into());
    f.readies(1);
    let pid = f.client.pid().unwrap() as i32;
    for version in 2..7 {
        f.replace(version, &big(200 * 1024));
    }
    let (done_tx, done) = std::sync::mpsc::channel();
    let client = f.client;
    std::thread::spawn(move || {
        drop(client);
        let _ = done_tx.send(());
    });
    done.recv_timeout(Duration::from_secs(5))
        .expect("dropping the client finishes within 5 s");
    // SAFETY: signal 0 only checks whether the pid exists.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the server is gone");
}

#[test]
fn a_server_that_stops_reading_restarts_past_the_queue_bound() {
    let f = start("deafmax", "deaf", 5, None);
    f.client.open(uri(), "elixir", 1, "v1".into());
    f.readies(1);
    let chunk = 1024 * 1024;
    for version in 0..=beamarium_lsp::client::MAX_QUEUED / chunk {
        f.replace(version as i32 + 2, &big(chunk));
    }
    f.wait("Restarting(1)", |s| s.contains(&Status::Restarting(1)));
    f.readies(2);
}
