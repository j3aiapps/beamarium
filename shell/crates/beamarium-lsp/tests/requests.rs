use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use beamarium_lsp::lsp_types::request::HoverRequest;
use beamarium_lsp::lsp_types::{
    HoverContents, HoverParams, MarkedString, Position, TextDocumentIdentifier,
    TextDocumentPositionParams,
};
use beamarium_lsp::{
    Binary, Config, Host, LspClient, Published, RequestError, Rope, Status, TextChange, file_uri,
};
use serde_json::Value;

#[derive(Default)]
struct Probe {
    statuses: Mutex<Vec<Status>>,
    published: Mutex<Vec<Published>>,
    changed: Condvar,
    diagnosed: Condvar,
}

struct TestHost(Arc<Probe>);

impl Host for TestHost {
    fn binary(&self) -> Result<Binary, String> {
        Ok(Binary {
            exe: env!("CARGO_BIN_EXE_fake_lsp").into(),
            version: None,
        })
    }

    fn status(&self, status: &Status) {
        self.0.statuses.lock().unwrap().push(status.clone());
        self.0.changed.notify_all();
    }

    fn diagnostics(&self, published: Published) {
        self.0.published.lock().unwrap().push(published);
        self.0.diagnosed.notify_all();
    }
}

struct Fixture {
    client: LspClient,
    probe: Arc<Probe>,
    log: PathBuf,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn start(name: &str, mode: &str, backoff: Duration) -> Fixture {
    let dir = std::env::temp_dir().join(format!("bm-lsp-req-{}-{name}", std::process::id()));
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
    config.backoff = backoff;
    config.init_timeout = Duration::from_secs(10);
    let probe = Arc::new(Probe::default());
    Fixture {
        client: LspClient::start(config, TestHost(probe.clone())),
        probe,
        log,
        dir,
    }
}

impl Fixture {
    fn wait_status(&self, what: &str, done: impl Fn(&[Status]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut statuses = self.probe.statuses.lock().unwrap();
        while !done(&statuses) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "no {what}; statuses {statuses:?}");
            statuses = self.probe.changed.wait_timeout(statuses, left).unwrap().0;
        }
    }

    fn ready(&self) {
        self.wait_status("Ready", |s| s.contains(&Status::Ready));
    }

    fn replace(&self, version: i32, text: &str) {
        let change = TextChange {
            range: None,
            text: text.into(),
        };
        self.client
            .change(uri(), version, vec![change], text.into());
    }

    fn hover_at(&self, version: i32) -> Pending {
        let params = HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri() },
                position: Position::new(0, 0),
            },
            work_done_progress_params: Default::default(),
        };
        Pending(
            self.client
                .request::<HoverRequest>(Some((uri(), version)), params),
        )
    }

    fn received(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// Waits until the server has received a message that satisfies `found`.
    fn wait_received(&self, what: &str, found: impl Fn(&Value) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let received = self.received();
            if received.iter().any(&found) {
                return received;
            }
            assert!(Instant::now() < deadline, "the server got no {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

type Answer = Result<Option<beamarium_lsp::lsp_types::Hover>, RequestError>;

struct Pending(futures::channel::oneshot::Receiver<Answer>);

impl Pending {
    fn now(&mut self) -> Option<Answer> {
        self.0.try_recv().expect("the client answers")
    }

    fn within(mut self, limit: Duration) -> Answer {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(answer) = self.now() {
                return answer;
            }
            assert!(Instant::now() < deadline, "no answer within {limit:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn uri() -> beamarium_lsp::lsp_types::Uri {
    file_uri(std::path::Path::new("/project/lib/a.ex"))
}

fn hover_text(answer: Answer) -> String {
    match answer.unwrap().unwrap().contents {
        HoverContents::Scalar(MarkedString::String(text)) => text,
        other => panic!("unexpected hover {other:?}"),
    }
}

#[test]
fn a_request_at_version_7_is_sent_only_after_did_change_7() {
    let f = start("seven", "ok", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 5, "v5".into());
    f.ready();
    let mut pending = f.hover_at(7);
    f.replace(6, "v6");
    f.wait_received("didChange 6", |m| {
        m["params"]["textDocument"]["version"] == 6
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(pending.now().is_none(), "the request waits for version 7");
    assert!(
        !f.received()
            .iter()
            .any(|m| m["method"] == "textDocument/hover"),
        "no hover reached the server before version 7"
    );
    f.replace(7, "v7");
    assert_eq!(
        hover_text(pending.within(Duration::from_secs(5))),
        "fake hover at 7"
    );
    let methods: Vec<_> = f
        .received()
        .iter()
        .filter(|m| m["method"] != "initialized")
        .map(|m| {
            (
                m["method"].clone(),
                m["params"]["textDocument"]["version"].clone(),
            )
        })
        .collect();
    let change_7 = methods
        .iter()
        .position(|(m, v)| m == "textDocument/didChange" && *v == 7)
        .unwrap();
    let hover = methods
        .iter()
        .position(|(m, _)| m == "textDocument/hover")
        .unwrap();
    assert!(change_7 < hover, "{methods:?}");
}

#[test]
fn a_request_the_document_moved_past_is_stale() {
    let f = start("stale", "ok", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 7, "v7".into());
    f.ready();
    assert_eq!(
        f.hover_at(6).within(Duration::from_secs(5)),
        Err(RequestError::Stale)
    );
    let pending = f.hover_at(8);
    f.replace(9, "v9");
    assert_eq!(
        pending.within(Duration::from_secs(5)),
        Err(RequestError::Stale)
    );
    let pending = f.hover_at(10);
    f.client.close(uri());
    assert_eq!(
        pending.within(Duration::from_secs(5)),
        Err(RequestError::Stale)
    );
}

#[test]
fn a_request_during_restart_returns_restarting() {
    let f = start("restart", "ok", Duration::from_secs(3));
    f.client.open(uri(), "elixir", 1, "v1".into());
    f.ready();
    let pid = f.client.pid().unwrap();
    // SAFETY: kill(2) on a pid this test's client started.
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
    f.wait_status("Restarting(1)", |s| s.contains(&Status::Restarting(1)));
    assert_eq!(
        f.hover_at(1).within(Duration::from_secs(1)),
        Err(RequestError::Restarting)
    );
    f.wait_status("Ready again", |s| {
        s.iter().filter(|s| **s == Status::Ready).count() == 2
    });
    assert_eq!(
        hover_text(f.hover_at(1).within(Duration::from_secs(5))),
        "fake hover at 1"
    );
}

#[test]
fn ranged_changes_reach_the_server_in_utf16_columns() {
    let f = start("utf16", "ok", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "a😀b\nc".into());
    f.ready();
    let at = "a😀".len();
    let text = Rope::from_str("a😀!b\nc");
    f.client.change(
        uri(),
        2,
        vec![TextChange {
            range: Some(at..at),
            text: "!".into(),
        }],
        text,
    );
    let received = f.wait_received("didChange 2", |m| {
        m["params"]["textDocument"]["version"] == 2
    });
    let change = received
        .iter()
        .find(|m| m["method"] == "textDocument/didChange")
        .unwrap();
    let event = &change["params"]["contentChanges"][0];
    assert_eq!(
        event["range"]["start"],
        serde_json::json!({"line": 0, "character": 3})
    );
    assert_eq!(
        event["range"]["end"],
        serde_json::json!({"line": 0, "character": 3})
    );
    assert_eq!(event["text"], "!");
}

#[test]
fn a_change_that_does_not_fit_sends_the_whole_text() {
    let f = start("unfit", "ok", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "ab".into());
    f.ready();
    f.client.change(
        uri(),
        2,
        vec![TextChange {
            range: Some(5..9),
            text: "x".into(),
        }],
        "abx".into(),
    );
    let received = f.wait_received("didChange 2", |m| {
        m["params"]["textDocument"]["version"] == 2
    });
    let change = received
        .iter()
        .find(|m| m["method"] == "textDocument/didChange")
        .unwrap();
    assert_eq!(
        change["params"]["contentChanges"],
        serde_json::json!([{"text": "abx"}])
    );
}

#[test]
fn diagnostics_come_back_in_bytes_of_the_version_they_name() {
    let f = start("diagnose", "diagnose", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "a😀bc".into());
    f.ready();
    f.replace(2, "a😀xy");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut published = f.probe.published.lock().unwrap();
    while published.is_empty() {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no diagnostics");
        published = f.probe.diagnosed.wait_timeout(published, left).unwrap().0;
    }
    let first = &published[0];
    assert_eq!(first.version, Some(2));
    let start = "a😀".len();
    assert_eq!(first.diagnostics[0].0, Some(start..start + 1));
    assert_eq!(first.diagnostics[0].1.message, "fake error");
}

#[test]
fn changes_that_do_not_make_the_new_text_send_the_whole_text() {
    let f = start("drift", "ok", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "ab".into());
    f.ready();
    f.client.change(
        uri(),
        2,
        vec![TextChange {
            range: Some(0..0),
            text: "x".into(),
        }],
        "xxab".into(),
    );
    let received = f.wait_received("didChange 2", |m| {
        m["params"]["textDocument"]["version"] == 2
    });
    let change = received
        .iter()
        .find(|m| m["method"] == "textDocument/didChange")
        .unwrap();
    assert_eq!(
        change["params"]["contentChanges"],
        serde_json::json!([{"text": "xxab"}])
    );
}

#[test]
fn a_change_at_a_version_the_document_has_is_not_sent() {
    let f = start("again", "ok", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 3, "v3".into());
    f.ready();
    f.replace(3, "v3");
    f.replace(4, "v4");
    let received = f.wait_received("didChange 4", |m| {
        m["params"]["textDocument"]["version"] == 4
    });
    let changes: Vec<_> = received
        .iter()
        .filter(|m| m["method"] == "textDocument/didChange")
        .map(|m| m["params"]["textDocument"]["version"].clone())
        .collect();
    assert_eq!(changes, [4]);
}

impl Fixture {
    /// Every publish the host got within `limit`.
    fn published_within(&self, limit: Duration) -> Vec<Published> {
        std::thread::sleep(limit);
        self.probe.published.lock().unwrap().clone()
    }
}

#[test]
fn documents_are_sent_again_when_the_server_finishes_building() {
    let f = start("build", "build", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "v1".into());
    f.ready();
    f.replace(2, "v2 broken");
    let received = f.wait_received("the text again after the build", |m| {
        m["method"] == "textDocument/didChange" && m["params"]["textDocument"]["version"] == 3
    });
    let again = received
        .iter()
        .find(|m| m["params"]["textDocument"]["version"] == 3)
        .unwrap();
    assert_eq!(
        again["params"]["contentChanges"],
        serde_json::json!([{"text": "v2 broken"}])
    );
    assert_eq!(
        hover_text(f.hover_at(2).within(Duration::from_secs(5))),
        "fake hover at 3",
        "requests at the buffer's version still go out after the text is sent again"
    );
    f.replace(3, "v3");
    let received = f.wait_received("the next edit", |m| {
        m["params"]["textDocument"]["version"] == 4
    });
    let versions: Vec<_> = received
        .iter()
        .filter(|m| m["method"] == "textDocument/didChange")
        .map(|m| m["params"]["textDocument"]["version"].as_i64().unwrap())
        .collect();
    assert_eq!(versions, [2, 3, 4], "versions on the wire keep growing");
}

#[test]
fn a_save_reaches_the_server() {
    let f = start("save", "ok", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "v1".into());
    f.ready();
    f.client.saved(uri());
    let received = f.wait_received("didSave", |m| m["method"] == "textDocument/didSave");
    let save = received
        .iter()
        .find(|m| m["method"] == "textDocument/didSave")
        .unwrap();
    assert_eq!(save["params"]["textDocument"]["uri"], uri().as_str());
}

#[test]
fn diagnostics_for_a_text_no_longer_kept_are_dropped() {
    let f = start("old", "diagnose-first", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "abcdef".into());
    f.ready();
    f.replace(2, "abcdef2");
    let kept = f.published_within(Duration::from_millis(300));
    assert_eq!(
        kept.iter().map(|p| p.version).collect::<Vec<_>>(),
        [Some(1)],
        "a publish naming a kept version is read at that version"
    );
    f.probe.published.lock().unwrap().clear();
    for version in 3..=40 {
        f.replace(version, &format!("abcdef{version}"));
    }
    f.wait_received("didChange 40", |m| {
        m["params"]["textDocument"]["version"] == 40
    });
    let late = f.published_within(Duration::from_millis(300));
    assert!(
        late.iter().all(|p| p.version == Some(1)),
        "a publish naming version 1 is never read against a newer text: {:?}",
        late.iter().map(|p| p.version).collect::<Vec<_>>()
    );
}

#[test]
fn an_unversioned_publish_right_after_a_change_waits_for_the_next() {
    let f = start(
        "unversioned",
        "diagnose-unversioned",
        Duration::from_millis(5),
    );
    f.client.open(uri(), "elixir", 1, "abcdef".into());
    f.ready();
    f.replace(2, "xyzabcdef");
    f.replace(3, "xyzabcdef!");
    f.wait_received("didChange 3", |m| {
        m["params"]["textDocument"]["version"] == 3
    });
    let published = f.published_within(Duration::from_millis(400));
    let versions: Vec<_> = published.iter().map(|p| p.version).collect();
    assert_eq!(
        versions,
        [Some(3)],
        "the publish for version 2 gives way to the one for version 3"
    );
    let p = &published[0];
    assert!(p.sent.is_some_and(|sent| p.received >= sent));
}

#[test]
fn each_answer_carries_the_server_time_of_its_own_request() {
    let f = start("timed", "slow-hover", Duration::from_millis(5));
    f.client.open(uri(), "elixir", 1, "a\nb".into());
    f.ready();
    let hover = |line| {
        f.client.request_timed::<HoverRequest>(
            Some((uri(), 1)),
            HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri() },
                    position: Position::new(line, 0),
                },
                work_done_progress_params: Default::default(),
            },
        )
    };
    let slow = hover(1);
    std::thread::sleep(Duration::from_millis(200));
    let quick = hover(0);
    let slow = futures::executor::block_on(slow).unwrap();
    let quick = futures::executor::block_on(quick).unwrap();
    assert!(slow.result.is_ok() && quick.result.is_ok());
    let (slow, quick) = (slow.server.unwrap(), quick.server.unwrap());
    assert!(slow >= Duration::from_millis(250), "slow took {slow:?}");
    assert!(
        quick < Duration::from_millis(200),
        "the quick request waited only behind the slow one: {quick:?}"
    );
}
