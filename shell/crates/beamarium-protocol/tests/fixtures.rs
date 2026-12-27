use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use beamarium_protocol::{
    BuildDiagnostic, BuildState, Completion, CompletionKind, Edge, EdgeKind, Graph, GraphDiff,
    Lang, ModuleReload, NodeRole, NodeState, OldCodeProc, ProcAction, ProcInfo, ProcRow, ProcSort,
    Project, ProjectKind, SavedFile, Severity, Shown, TestOutcome, TestResult, ToCore, ToShell,
    TraceEvent, TraceKind, TracePoint, Vertex, VertexInfo, View, decode, encode, read_frame,
    write_frame,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

fn to_core_name(m: &ToCore) -> &'static str {
    match m {
        ToCore::OpenWorkspace { .. } => "open_workspace",
        ToCore::ToolchainEnv { .. } => "toolchain_env",
        ToCore::NodeStart { .. } => "node_start",
        ToCore::NodeAttach { .. } => "node_attach",
        ToCore::NodeStop { .. } => "node_stop",
        ToCore::Procs { .. } => "procs",
        ToCore::ProcDetail { .. } => "proc_detail",
        ToCore::ProcAct { .. } => "proc_act",
        ToCore::Eval { .. } => "eval",
        ToCore::Complete { .. } => "complete",
        ToCore::EvalStop { .. } => "eval_stop",
        ToCore::Expand { .. } => "expand",
        ToCore::BuildProject { .. } => "build_project",
        ToCore::Test { .. } => "test",
        ToCore::TestStop { .. } => "test_stop",
        ToCore::TraceToggle { .. } => "trace_toggle",
        ToCore::TraceClear { .. } => "trace_clear",
        ToCore::Subscribe { view, .. } => match view {
            View::Cluster => "subscribe_cluster",
            View::Tree { .. } => "subscribe_tree",
            View::Neighborhood { .. } => "subscribe_neighborhood",
        },
        ToCore::Unsubscribe { .. } => "unsubscribe",
        ToCore::Saved { .. } => "saved",
        ToCore::KillOldCode { .. } => "kill_old_code",
    }
}

fn to_shell_name(m: &ToShell) -> &'static str {
    match m {
        ToShell::Hello { .. } => "hello",
        ToShell::Workspace { .. } => "workspace",
        ToShell::Toolchain { .. } => "toolchain",
        ToShell::Node { state, .. } => match state {
            NodeState::Stopped => "node_stopped",
            NodeState::Building => "node_building",
            NodeState::BuildFailed { .. } => "node_build_failed",
            NodeState::Stopping { .. } => "node_stopping",
            NodeState::Booting { .. } => "node_booting",
            NodeState::Up { .. } => "node_up",
            NodeState::Lost { .. } => "node_lost",
            NodeState::Exited { .. } => "node_exited",
            NodeState::Refused { .. } => "node_refused",
        },
        ToShell::ProcList { .. } => "proc_list",
        ToShell::ProcView { .. } => "proc_view",
        ToShell::ProcActed { .. } => "proc_acted",
        ToShell::Evaluated { .. } => "evaluated",
        ToShell::Completed { .. } => "completed",
        ToShell::Expanded { .. } => "expanded",
        ToShell::TestOutput { .. } => "test_output",
        ToShell::Tested { .. } => "tested",
        ToShell::Traced { .. } => "traced",
        ToShell::TraceEvents { .. } => "trace_events",
        ToShell::Snapshot { graph, .. } => match graph.vertices.first().map(|v| &v.info) {
            Some(VertexInfo::Node { .. }) => "snapshot_cluster",
            Some(VertexInfo::Process { .. }) => "snapshot_neighborhood",
            _ => "snapshot_tree",
        },
        ToShell::Diff { .. } => "diff",
        ToShell::Ended { .. } => "ended",
        ToShell::Build { build, .. } => match build {
            BuildState::Running => "build_running",
            BuildState::Ok { .. } => "build_ok",
            BuildState::Failed { .. } => "build_failed",
        },
        ToShell::Reload { .. } => "reload",
        ToShell::Unknown => unreachable!("Unknown is never encoded"),
    }
}

fn to_core_examples() -> Vec<ToCore> {
    vec![
        ToCore::OpenWorkspace {
            id: 1,
            root: "/work/toy_umbrella".into(),
        },
        ToCore::ToolchainEnv {
            id: 2,
            project: "/work/toy_rebar3".into(),
        },
        ToCore::NodeStart {
            id: 3,
            project: "/work/toy_mix".into(),
            flags: vec!["+S".into(), "2".into()],
        },
        ToCore::NodeAttach {
            id: 4,
            project: "/work/toy_mix".into(),
            name: "ext".into(),
            cookie: "c".into(),
        },
        ToCore::NodeStop {
            id: 5,
            project: "/work/toy_mix".into(),
        },
        ToCore::Procs {
            id: 6,
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
            sort: ProcSort::Memory,
            limit: 100,
        },
        ToCore::Eval {
            id: 12,
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
            lang: Lang::Elixir,
            code: "IO.puts(\"hi\"); 1 + 2".into(),
        },
        ToCore::Complete {
            id: 16,
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
            lang: Lang::Elixir,
            code: "Enum.ma".into(),
        },
        ToCore::EvalStop {
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
        },
        ToCore::BuildProject {
            project: "/work/toy_mix".into(),
        },
        ToCore::Test {
            id: 14,
            project: "/work/toy_mix".into(),
            file: Some("/work/toy_mix/test/toy_mix_test.exs".into()),
            line: Some(5),
            failed: false,
        },
        ToCore::TestStop {
            project: "/work/toy_mix".into(),
        },
        ToCore::TraceToggle {
            id: 15,
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
            file: "/work/toy_mix/lib/toy_mix/counter.ex".into(),
            line: 12,
        },
        ToCore::TraceClear {
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
        },
        ToCore::Expand {
            id: 13,
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
            text: "unless x, do: :low\n".into(),
            line: 1,
            column: 3,
        },
        ToCore::ProcDetail {
            id: 7,
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
            pid: "<0.215.0>".into(),
        },
        ToCore::ProcAct {
            id: 21,
            project: "/work/toy_mix".into(),
            node: "beamarium_toy_mix_k3x9@localhost".into(),
            pid: "<0.215.0>".into(),
            action: ProcAction::Restart,
        },
        ToCore::Subscribe {
            sub: 8,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            view: View::Cluster,
        },
        ToCore::Subscribe {
            sub: 9,
            project: "/work/many_procs".into(),
            node: NODE.into(),
            view: View::Tree {
                app: None,
                page_size: 50,
                shown: vec![Shown {
                    supervisor: format!("{NODE}/ManyProcs.Supervisor/ManyProcs.Workers"),
                    count: 150,
                }],
            },
        },
        ToCore::Subscribe {
            sub: 10,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            view: View::Neighborhood {
                pid: "<0.215.0>".into(),
                depth: 1,
            },
        },
        ToCore::Unsubscribe { sub: 9 },
        ToCore::Saved {
            project: "/work/toy_mix".into(),
            path: COUNTER.into(),
            version: 12,
        },
        ToCore::KillOldCode {
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            module: "ToyMix.Waiter".into(),
            pids: vec!["<0.230.0>".into()],
        },
    ]
}

const COUNTER: &str = "/work/toy_mix/lib/toy_mix/counter.ex";

fn syntax_error() -> BuildDiagnostic {
    BuildDiagnostic {
        file: COUNTER.into(),
        line: Some(7),
        column: Some(22),
        severity: Severity::Error,
        message: "** (MismatchedDelimiterError) mismatched delimiter found on counter.ex:14:1:"
            .into(),
    }
}

fn build_examples() -> Vec<ToShell> {
    let saved = || {
        Some(SavedFile {
            path: COUNTER.into(),
            version: 12,
        })
    };
    let build = |build| ToShell::Build {
        project: "/work/toy_mix".into(),
        saved: saved(),
        build,
    };
    vec![
        build(BuildState::Running),
        build(BuildState::Ok {
            ms: 342,
            diagnostics: vec![BuildDiagnostic {
                file: COUNTER.into(),
                line: Some(9),
                column: None,
                severity: Severity::Warning,
                message: "variable \"count\" is unused".into(),
            }],
        }),
        build(BuildState::Failed {
            ms: 298,
            diagnostics: vec![syntax_error()],
        }),
        ToShell::Reload {
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            saved: saved(),
            ms: 4,
            modules: vec![
                ModuleReload::Loaded {
                    module: "ToyMix.Counter".into(),
                },
                ModuleReload::Blocked {
                    module: "ToyMix.Waiter".into(),
                    procs: vec![OldCodeProc {
                        pid: "<0.230.0>".into(),
                        name: "ToyMix.Waiter".into(),
                    }],
                    loaded: true,
                },
                ModuleReload::StillBlocked {
                    module: "ToyMix.Poller".into(),
                    procs: vec![OldCodeProc {
                        pid: "<0.231.0>".into(),
                        name: "ToyMix.Poller".into(),
                    }],
                },
                ModuleReload::Failed {
                    module: "toy_rebar3_counter".into(),
                    reason: "cannot load: not_purged".into(),
                },
            ],
            error: None,
        },
    ]
}

fn vertex(id: &str, label: &str, rank: u32, pid: Option<&str>, info: VertexInfo) -> Vertex {
    Vertex {
        id: id.into(),
        label: label.into(),
        rank,
        pid: pid.map(Into::into),
        info,
    }
}

fn edge(from: &str, to: &str, kind: EdgeKind) -> Edge {
    Edge {
        from: from.into(),
        to: to.into(),
        kind,
    }
}

fn diagram_examples() -> Vec<ToShell> {
    let sup = format!("{NODE}/ManyProcs.Supervisor");
    let dyn_sup = format!("{sup}/ManyProcs.Workers");
    let worker = format!("{dyn_sup}/<0.300.0>");
    let group = format!("{dyn_sup}/+more");
    let counter = format!("{NODE}/ToyMix.Supervisor/ToyMix.Counter");
    vec![
        ToShell::Snapshot {
            sub: 9,
            seq: 1,
            cost_us: 1_100,
            graph: Graph {
                vertices: vec![
                    vertex(
                        &sup,
                        "ManyProcs.Supervisor",
                        0,
                        Some("<0.210.0>"),
                        VertexInfo::Supervisor {
                            strategy: Some("one_for_one".into()),
                            children: 1,
                        },
                    ),
                    vertex(
                        &dyn_sup,
                        "ManyProcs.Workers",
                        0,
                        Some("<0.211.0>"),
                        VertexInfo::Supervisor {
                            strategy: None,
                            children: 10_000,
                        },
                    ),
                    vertex(
                        &worker,
                        "ManyProcs.Worker",
                        0,
                        Some("<0.300.0>"),
                        VertexInfo::Worker { mailbox: 0 },
                    ),
                    vertex(
                        &group,
                        "+9,999 more",
                        1,
                        None,
                        VertexInfo::Group {
                            supervisor: dyn_sup.clone(),
                            shown: 1,
                            hidden: 9_999,
                        },
                    ),
                ],
                edges: vec![
                    edge(&sup, &dyn_sup, EdgeKind::Supervises),
                    edge(&dyn_sup, &worker, EdgeKind::Supervises),
                    edge(&dyn_sup, &group, EdgeKind::Supervises),
                ],
            },
        },
        ToShell::Snapshot {
            sub: 8,
            seq: 1,
            cost_us: 900,
            graph: Graph {
                vertices: vec![
                    vertex(
                        NODE,
                        NODE,
                        0,
                        None,
                        VertexInfo::Node {
                            role: NodeRole::Target,
                            otp_release: Some("29".into()),
                            procs: Some(87),
                            memory: Some(31_457_280),
                        },
                    ),
                    vertex(
                        "peer@localhost",
                        "peer@localhost",
                        1,
                        None,
                        VertexInfo::Node {
                            role: NodeRole::Peer,
                            otp_release: None,
                            procs: None,
                            memory: None,
                        },
                    ),
                ],
                edges: vec![edge(NODE, "peer@localhost", EdgeKind::Distribution)],
            },
        },
        ToShell::Snapshot {
            sub: 10,
            seq: 1,
            cost_us: 80,
            graph: Graph {
                vertices: vec![
                    vertex(
                        "<0.215.0>",
                        "ToyMix.Counter",
                        0,
                        Some("<0.215.0>"),
                        VertexInfo::Process {
                            mailbox: Some(0),
                            hidden: 0,
                        },
                    ),
                    vertex(
                        "<0.214.0>",
                        "ToyMix.Supervisor",
                        1,
                        Some("<0.214.0>"),
                        VertexInfo::Process {
                            mailbox: Some(0),
                            hidden: 0,
                        },
                    ),
                ],
                edges: vec![
                    edge("<0.214.0>", "<0.215.0>", EdgeKind::Link),
                    edge("<0.214.0>", "<0.215.0>", EdgeKind::Monitor),
                ],
            },
        },
        ToShell::Diff {
            sub: 9,
            seq: 2,
            cost_us: 1_050,
            diff: GraphDiff {
                added: vec![],
                changed: vec![vertex(
                    &counter,
                    "ToyMix.Counter",
                    0,
                    Some("<0.230.0>"),
                    VertexInfo::Worker { mailbox: 0 },
                )],
                removed: vec![format!("{dyn_sup}/<0.301.0>")],
                restarted: vec![counter.clone()],
                edges_added: vec![],
                edges_removed: vec![edge(
                    &dyn_sup,
                    &format!("{dyn_sup}/<0.301.0>"),
                    EdgeKind::Supervises,
                )],
            },
        },
        ToShell::Ended {
            sub: 9,
            reason: "The node is not up".into(),
        },
    ]
}

fn to_shell_examples() -> Vec<ToShell> {
    vec![
        ToShell::Hello { os_pid: 4242 },
        ToShell::Workspace {
            id: 1,
            root: "/work/toy_umbrella".into(),
            projects: vec![
                Project {
                    kind: ProjectKind::Umbrella,
                    path: "/work/toy_umbrella".into(),
                    apps: vec!["/work/toy_umbrella/apps/toy_app".into()],
                },
                Project {
                    kind: ProjectKind::Rebar3,
                    path: "/work/toy_umbrella".into(),
                    apps: vec![],
                },
            ],
        },
        ToShell::Toolchain {
            id: 2,
            project: "/work/toy_rebar3".into(),
            env: [
                ("PATH", "/opt/erlang/29.1.3/bin:/usr/bin:/bin"),
                ("MIX_HOME", "/opt/elixir/.mix"),
            ]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into(),
            otp_major: Some(29),
        },
    ]
    .into_iter()
    .chain(node_states().into_iter().map(|state| ToShell::Node {
        project: "/work/toy_mix".into(),
        state,
    }))
    .chain([
        ToShell::ProcList {
            id: 6,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            sort: ProcSort::Mailbox,
            total: 10_042,
            rows: vec![ProcRow {
                pid: "<0.215.0>".into(),
                name: "ToyMix.Counter".into(),
                current: "gen_server:loop/7".into(),
                memory: 2_840,
                mailbox: 0,
                reductions: 61,
            }],
            error: None,
        },
        ToShell::Evaluated {
            id: 12,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            output: "hi\n".into(),
            value: Some("3".into()),
            error: None,
        },
        ToShell::Completed {
            id: 16,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            size: 2,
            items: vec![
                Completion {
                    label: "map".into(),
                    kind: CompletionKind::Function,
                    detail: "/2".into(),
                },
                Completion {
                    label: "map_join".into(),
                    kind: CompletionKind::Function,
                    detail: "/2, /3".into(),
                },
            ],
            error: None,
        },
        ToShell::TestOutput {
            id: 14,
            text: "$ mix test test/toy_mix_test.exs:5\n".into(),
        },
        ToShell::Traced {
            id: 15,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            points: vec![point()],
            error: None,
        },
        ToShell::TraceEvents {
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            points: vec![point()],
            events: vec![
                TraceEvent {
                    pid: "<0.215.0>".into(),
                    name: "ToyMix.Counter".into(),
                    kind: TraceKind::Call,
                    module: "ToyMix.Counter".into(),
                    function: "handle_call".into(),
                    arity: 3,
                    depth: 0,
                    at_us: 1_796_797_473_903_120,
                    text: "ToyMix.Counter.handle_call(:bump, {#PID<0.300.0>, ...}, 4)".into(),
                    to: None,
                },
                TraceEvent {
                    pid: "<0.215.0>".into(),
                    name: "ToyMix.Counter".into(),
                    kind: TraceKind::Return,
                    module: "ToyMix.Counter".into(),
                    function: "handle_call".into(),
                    arity: 3,
                    depth: 0,
                    at_us: 1_796_797_473_903_180,
                    text: "{:reply, 5, 5}".into(),
                    to: None,
                },
                TraceEvent {
                    pid: "<0.215.0>".into(),
                    name: "ToyMix.Counter".into(),
                    kind: TraceKind::Send,
                    module: "erlang".into(),
                    function: "send".into(),
                    arity: 2,
                    depth: 0,
                    at_us: 1_796_797_473_903_190,
                    text: "{[:alias | #Reference<0.1.2.3>], 5}".into(),
                    to: Some("<0.300.0>".into()),
                },
            ],
            dropped: 0,
            notice: None,
        },
        ToShell::Tested {
            id: 14,
            project: "/work/toy_mix".into(),
            status: Some(2),
            ms: 412,
            error: None,
            results: Some(vec![
                TestResult {
                    module: "CartTest".into(),
                    name: "test adds".into(),
                    file: Some("/work/toy_mix/test/cart_test.exs".into()),
                    line: Some(4),
                    outcome: TestOutcome::Failed,
                    us: 1376,
                    message: Some(
                        "Assertion with == failed\ncode:  assert x == 3\nleft:  2\nright: 3".into(),
                    ),
                    failed_at: Some(6),
                },
                TestResult {
                    module: "CartTest".into(),
                    name: "test empties".into(),
                    file: Some("/work/toy_mix/test/cart_test.exs".into()),
                    line: Some(9),
                    outcome: TestOutcome::Passed,
                    us: 12,
                    message: None,
                    failed_at: None,
                },
            ]),
        },
        ToShell::Expanded {
            id: 13,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            name: "unless".into(),
            once: "if x do\n  nil\nelse\n  :low\nend".into(),
            full: "case x do\n  x when x in [false, nil] -> :low\n  _ -> nil\nend".into(),
            error: None,
        },
        ToShell::ProcView {
            id: 7,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            pid: "<0.215.0>".into(),
            detail: Some(Box::new(ProcInfo {
                pid: "<0.215.0>".into(),
                name: "ToyMix.Counter".into(),
                status: "waiting".into(),
                memory: 2_840,
                mailbox: 0,
                reductions: 61,
                current: "gen_server:loop/7".into(),
                initial_call: "ToyMix.Counter.init/1".into(),
                links: vec!["<0.214.0>".into()],
                monitors: vec![],
                state: Some("0".into()),
                state_note: None,
                actions: vec![
                    ProcAction::Kill,
                    ProcAction::Gc,
                    ProcAction::Suspend,
                    ProcAction::Restart,
                ],
                confirm: None,
            })),
            error: None,
        },
        ToShell::ProcActed {
            id: 21,
            project: "/work/toy_mix".into(),
            node: NODE.into(),
            pid: "<0.215.0>".into(),
            action: ProcAction::Restart,
            note: Some("Restarted as <0.311.0>.".into()),
            select: Some("<0.311.0>".into()),
            error: None,
        },
    ])
    .chain(diagram_examples())
    .chain(build_examples())
    .collect()
}

const NODE: &str = "beamarium_toy_mix_k3x9@localhost";

fn point() -> TracePoint {
    TracePoint {
        module: "ToyMix.Counter".into(),
        function: "handle_call".into(),
        arity: 3,
        file: "/work/toy_mix/lib/toy_mix/counter.ex".into(),
        line: 12,
    }
}

fn node_states() -> Vec<NodeState> {
    vec![
        NodeState::Stopped,
        NodeState::Building,
        NodeState::BuildFailed {
            diagnostics: vec![syntax_error()],
        },
        NodeState::Stopping { node: NODE.into() },
        NodeState::Booting {
            node: NODE.into(),
            managed: true,
        },
        NodeState::Up {
            node: NODE.into(),
            managed: true,
            otp_release: "29".into(),
            boot_ms: Some(812),
        },
        NodeState::Lost {
            node: NODE.into(),
            managed: false,
            since_ms: 1_764_806_400_000,
        },
        NodeState::Exited {
            node: NODE.into(),
            status: Some(137),
            log_tail: vec!["** (RuntimeError) boom".into()],
        },
        NodeState::Refused {
            node: "ext@localhost".into(),
            reason: "Connection refused. Check the cookie.".into(),
        },
    ]
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/fixtures")
}

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(msg: &T) -> Vec<u8> {
    let bytes = encode(msg);
    assert_eq!(&decode::<T>(&bytes).unwrap(), msg, "JSON round trip");

    let mut wire = Vec::new();
    write_frame(&mut wire, msg).unwrap();
    assert_eq!(&wire[..4], &(bytes.len() as u32).to_be_bytes());
    let mut r = Cursor::new(wire);
    assert_eq!(read_frame(&mut r).unwrap().as_deref(), Some(&bytes[..]));
    assert_eq!(
        read_frame(&mut r).unwrap(),
        None,
        "clean EOF after the frame"
    );
    bytes
}

#[test]
fn every_message_round_trips_and_is_written_as_a_fixture() {
    let mut written = BTreeSet::new();
    let mut out: Vec<(&str, Vec<u8>)> = Vec::new();
    for m in to_core_examples() {
        out.push((to_core_name(&m), round_trip(&m)));
    }
    for m in to_shell_examples() {
        out.push((to_shell_name(&m), round_trip(&m)));
    }

    let dir = fixtures_dir();
    fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in out {
        assert!(
            written.insert(name),
            "one example per message, {name} twice"
        );
        fs::write(dir.join(format!("{name}.json")), bytes).unwrap();
    }

    let on_disk: BTreeSet<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    let expected: BTreeSet<String> = written.iter().map(|n| format!("{n}.json")).collect();
    assert_eq!(
        on_disk, expected,
        "protocol/fixtures holds exactly one file per message"
    );
}

#[test]
fn encoding_sorts_keys_at_every_level() {
    let bytes = encode(&to_shell_examples()[1]);
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        r#"{"id":1,"projects":[{"apps":["/work/toy_umbrella/apps/toy_app"],"kind":"umbrella","path":"/work/toy_umbrella"},{"apps":[],"kind":"rebar3","path":"/work/toy_umbrella"}],"root":"/work/toy_umbrella","type":"workspace"}"#
    );
}

#[test]
fn oversized_frame_is_rejected() {
    let mut r = Cursor::new(u32::MAX.to_be_bytes().to_vec());
    assert_eq!(
        read_frame(&mut r).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

#[test]
fn a_stream_cut_inside_a_frame_header_is_an_error() {
    for cut in 1..4 {
        let mut r = Cursor::new(vec![0u8; cut]);
        assert_eq!(
            read_frame(&mut r).unwrap_err().kind(),
            std::io::ErrorKind::UnexpectedEof,
            "{cut} header bytes"
        );
    }
}

#[test]
fn an_unknown_message_type_decodes_but_a_malformed_known_one_does_not() {
    let unknown = decode::<ToShell>(br#"{"type":"from_a_newer_core","x":1}"#).unwrap();
    assert_eq!(unknown, ToShell::Unknown);
    assert!(decode::<ToShell>(br#"{"type":"hello"}"#).is_err());
    assert!(decode::<ToShell>(br#"{"os_pid":1}"#).is_err());
}
