use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use beamarium_app::core_client::{
    Backoff, CoreClient, CoreCommand, CoreStatus, CoreUpdate, NodeState, ProcSort,
};
use beamarium_protocol::{ToCore, ToShell};

const DELAYS: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(150),
    Duration::from_millis(300),
];

const ROOT: &str = "/w";

fn fake_core(env: &[(&str, &str)]) -> CoreCommand {
    CoreCommand {
        program: "perl".into(),
        args: vec![concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_core.pl").into()],
        dir: env!("CARGO_MANIFEST_DIR").into(),
        env: [("FAKE_CORE_ROOT", ROOT)]
            .iter()
            .chain(env)
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
    }
}

fn backoff(stable_after: Duration) -> Backoff {
    Backoff {
        delays: DELAYS.to_vec(),
        stable_after,
        hello_timeout: Duration::from_secs(10),
    }
}

fn start_with(
    command: CoreCommand,
    backoff: Backoff,
) -> (CoreClient, Receiver<(Instant, CoreUpdate)>) {
    let (tx, rx) = mpsc::channel();
    let client = CoreClient::start(command, PathBuf::from(ROOT), backoff, move |u| {
        let _ = tx.send((Instant::now(), u));
    })
    .unwrap();
    (client, rx)
}

fn start(life_secs: f64, stable_after: Duration) -> (CoreClient, Receiver<(Instant, CoreUpdate)>) {
    let life = life_secs.to_string();
    start_with(
        fake_core(&[("FAKE_CORE_LIFE", &life)]),
        backoff(stable_after),
    )
}

fn alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only checks whether the pid exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Collects status changes until `until` returns true for one, failing after 10 s.
fn statuses_until(
    rx: &Receiver<(Instant, CoreUpdate)>,
    until: impl Fn(CoreStatus) -> bool,
) -> Vec<(Instant, CoreStatus)> {
    let mut seen = Vec::new();
    loop {
        let (at, update) = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("no status change, saw {seen:?}"));
        if let CoreUpdate::Status(status) = update {
            seen.push((at, status));
            if until(status) {
                return seen;
            }
        }
    }
}

fn labels(seen: &[(Instant, CoreStatus)]) -> Vec<&'static str> {
    seen.iter().map(|(_, s)| s.label()).collect()
}

fn is_connected(s: CoreStatus) -> bool {
    matches!(s, CoreStatus::Connected { .. })
}

#[test]
fn core_client_restarts_with_backoff_then_stops_and_restarts_on_request() {
    let (client, rx) = start(0.2, Duration::from_secs(60));

    let seen = statuses_until(&rx, |s| s == CoreStatus::Stopped);
    assert_eq!(
        labels(&seen),
        [
            "Core starting",
            "Core connected",
            "Core restarting",
            "Core connected",
            "Core restarting",
            "Core connected",
            "Core restarting",
            "Core connected",
            "Core stopped",
        ]
    );
    let downtimes: Vec<Duration> = seen
        .windows(2)
        .filter(|w| w[0].1 == CoreStatus::Restarting)
        .map(|w| w[1].0 - w[0].0)
        .collect();
    assert_eq!(downtimes.len(), DELAYS.len());
    for (downtime, delay) in downtimes.iter().zip(DELAYS) {
        assert!(
            delay <= *downtime && *downtime < delay + Duration::from_millis(250),
            "reconnected after {downtime:?}, backoff is {delay:?}"
        );
    }

    client.restart();
    let seen = statuses_until(&rx, is_connected);
    assert_eq!(labels(&seen), ["Core starting", "Core connected"]);
}

#[test]
fn core_client_sends_open_workspace_and_reports_the_reply() {
    let (_client, rx) = start(30.0, Duration::from_secs(60));
    let projects = loop {
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok((_, CoreUpdate::Workspace(projects))) => break projects,
            Ok((_, CoreUpdate::Status(_))) => {}
            Ok((_, other)) => panic!("unexpected {other:?}"),
            Err(e) => panic!("no workspace reply: {e}"),
        }
    };
    assert_eq!(projects, []);
}

#[test]
fn core_client_gets_no_workspace_when_the_core_rejects_the_request() {
    let (_client, rx) = start_with(
        fake_core(&[("FAKE_CORE_ROOT", "/elsewhere"), ("FAKE_CORE_LIFE", "30")]),
        backoff(Duration::from_secs(60)),
    );
    loop {
        let (_, update) = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the core should stop after repeated rejections");
        match update {
            CoreUpdate::Workspace(projects) => panic!("got a workspace {projects:?}"),
            CoreUpdate::Status(CoreStatus::Stopped) => break,
            CoreUpdate::Status(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn core_client_asks_for_a_toolchain_and_reports_the_reply() {
    let (client, rx) = start_with(
        fake_core(&[("FAKE_CORE_TOOLCHAIN", "1"), ("FAKE_CORE_LIFE", "30")]),
        backoff(Duration::from_secs(60)),
    );
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("an update") {
            (_, CoreUpdate::Workspace(_)) => break,
            (_, CoreUpdate::Status(_)) => {}
            (_, other) => panic!("unexpected {other:?}"),
        }
    }
    client.toolchain_env(ROOT.into());
    let toolchain = loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a toolchain reply")
        {
            (_, CoreUpdate::Toolchain(toolchain)) => break toolchain,
            (_, CoreUpdate::Status(status)) => assert!(status.label() == "Core connected"),
            (_, other) => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(toolchain.project, PathBuf::from(ROOT));
    assert_eq!(toolchain.otp_major, Some(29));
    assert_eq!(toolchain.env["PATH"], "/otp/bin");
}

#[test]
fn core_client_kills_and_restarts_a_core_that_never_says_hello() {
    let pids_file = std::env::temp_dir().join(format!("bm-silent-cores-{}", std::process::id()));
    let _ = std::fs::remove_file(&pids_file);
    let hello_timeout = Duration::from_millis(500);
    let started = Instant::now();
    let (_client, rx) = start_with(
        fake_core(&[("FAKE_CORE_SILENT", pids_file.to_str().unwrap())]),
        Backoff {
            hello_timeout,
            ..backoff(Duration::from_secs(60))
        },
    );

    let seen = statuses_until(&rx, |s| s == CoreStatus::Stopped);
    assert_eq!(
        labels(&seen),
        ["Core starting", "Core restarting", "Core stopped"]
    );
    let spawns = DELAYS.len() as u32 + 1;
    let least = hello_timeout * spawns + DELAYS.iter().sum::<Duration>();
    assert!(started.elapsed() >= least, "stopped before {least:?}");

    let pids = std::fs::read_to_string(&pids_file).unwrap();
    std::fs::remove_file(&pids_file).unwrap();
    let pids: Vec<libc::pid_t> = pids.lines().map(|l| l.parse().unwrap()).collect();
    assert_eq!(pids.len(), spawns as usize, "spawned {pids:?}");
    let living: Vec<_> = pids.iter().filter(|p| alive(**p)).collect();
    assert!(living.is_empty(), "cores {living:?} outlived their timeout");
}

#[test]
fn core_client_removes_socket_dirs_of_dead_shells_only() {
    let mut dead = std::process::Command::new("true").spawn().unwrap();
    dead.wait().unwrap();
    let mut live = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let tmp = std::env::temp_dir();
    let stale = tmp.join(format!("beamarium-{}-0", dead.id()));
    let kept = tmp.join(format!("beamarium-{}-0", live.id()));
    for dir in [&stale, &kept] {
        std::fs::create_dir_all(dir.join("inner")).unwrap();
    }

    let (client, _rx) = start(30.0, Duration::from_secs(60));
    let stale_exists = stale.exists();
    let kept_exists = kept.exists();
    drop(client);
    live.kill().unwrap();
    live.wait().unwrap();
    let _ = std::fs::remove_dir_all(&kept);
    let _ = std::fs::remove_dir_all(&stale);

    assert!(!stale_exists, "{stale:?} of a dead shell survived");
    assert!(kept_exists, "{kept:?} of a live process was removed");
}

#[test]
fn core_client_resets_backoff_after_a_stable_connection() {
    let (_client, rx) = start(0.1, Duration::ZERO);
    let mut connects = 0;
    while connects < DELAYS.len() + 2 {
        let seen = statuses_until(&rx, |s| is_connected(s) || s == CoreStatus::Stopped);
        assert!(
            is_connected(seen.last().unwrap().1),
            "stopped after {connects} connects"
        );
        connects += 1;
    }
}

#[test]
fn core_client_shutdown_kills_the_core_and_removes_its_private_socket_dir() {
    let (client, rx) = start(30.0, Duration::from_secs(60));
    let seen = statuses_until(&rx, is_connected);
    let CoreStatus::Connected { os_pid } = seen.last().unwrap().1 else {
        unreachable!()
    };
    let dir = client.socket_dir().to_path_buf();
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);

    client.shutdown();
    assert!(
        !alive(os_pid as libc::pid_t),
        "core {os_pid} outlived shutdown"
    );
    assert!(!dir.exists(), "socket dir {dir:?} outlived shutdown");
}

#[test]
fn a_request_carries_the_id_it_returns_and_node_messages_reach_the_runtime_panel() {
    let (client, rx) = start_with(
        fake_core(&[("FAKE_CORE_LIFE", "5"), ("FAKE_CORE_PROCS", "1")]),
        backoff(Duration::from_secs(30)),
    );
    statuses_until(&rx, |s| matches!(s, CoreStatus::Connected { .. }));
    let id = client.request(|id| ToCore::Procs {
        id,
        project: ROOT.into(),
        node: "a@localhost".into(),
        sort: ProcSort::Memory,
        limit: 100,
    });
    let mut runtime = vec![];
    while runtime.len() < 2 {
        let (_, update) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        if let CoreUpdate::Runtime(msg) = update {
            runtime.push(msg);
        }
    }
    assert!(matches!(
        &runtime[0],
        ToShell::Node {
            state: NodeState::Stopped,
            ..
        }
    ));
    assert!(
        matches!(&runtime[1], ToShell::ProcList { id: got, .. } if *got == id),
        "{runtime:?}"
    );
    let next = client.request(|id| ToCore::NodeStop {
        id,
        project: ROOT.into(),
    });
    assert!(next > id, "ids never repeat");
}
