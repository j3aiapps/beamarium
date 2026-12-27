//! Every message between the shell and the core. Frames are a 4-byte big-endian length
//! followed by one JSON object whose `type` names the message.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const MAX_FRAME: usize = 64 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToCore {
    OpenWorkspace {
        id: u64,
        root: PathBuf,
    },
    /// Asks for the environment to start a language server in for `project`.
    ToolchainEnv {
        id: u64,
        project: PathBuf,
    },
    /// Starts `project`'s managed node with extra emulator `flags`. Status arrives as `node`.
    NodeStart {
        id: u64,
        project: PathBuf,
        flags: Vec<String>,
    },
    /// Attaches `project` to a node someone else started. A `name` without `@` is on this host.
    NodeAttach {
        id: u64,
        project: PathBuf,
        name: String,
        cookie: String,
    },
    /// Stops a managed node, or detaches from an attached one.
    NodeStop {
        id: u64,
        project: PathBuf,
    },
    /// Asks for the top `limit` processes of `node`, which must still be `project`'s node.
    Procs {
        id: u64,
        project: PathBuf,
        node: String,
        sort: ProcSort,
        limit: u32,
    },
    ProcDetail {
        id: u64,
        project: PathBuf,
        node: String,
        pid: String,
    },
    /// Does `action` to `pid` on `node`, which must still be `project`'s node. The reply is
    /// `proc_acted`.
    ProcAct {
        id: u64,
        project: PathBuf,
        node: String,
        pid: String,
        action: ProcAction,
    },
    /// Evaluates `code` in the REPL of `node`, which must still be `project`'s node that is
    /// up. The reply is `evaluated`, when the code ends. The node runs one at a time.
    Eval {
        id: u64,
        project: PathBuf,
        node: String,
        lang: Lang,
        code: String,
    },
    /// Asks which names `code`, the REPL's input up to the cursor, can end in on `node`. The
    /// reply is `completed`. None of the code runs.
    Complete {
        id: u64,
        project: PathBuf,
        node: String,
        lang: Lang,
        code: String,
    },
    /// Expands the Elixir macro call at `line` and `column` of `text`, both counted from 1,
    /// on `node`, which has the project's macros loaded. The reply is `expanded`.
    Expand {
        id: u64,
        project: PathBuf,
        node: String,
        text: String,
        line: u32,
        column: u32,
    },
    /// Builds `project` now, as a save does. The answers are `build` and `reload`.
    BuildProject {
        project: PathBuf,
    },
    /// Runs the unit tests of `project`: all of them, those of `file`, the one at `line` of
    /// `file`, counted from 1, or with `failed`, those that failed when they last ran. The
    /// answers are `test_output`, then one `tested`. A new run of a project ends the one before
    /// it.
    Test {
        id: u64,
        project: PathBuf,
        file: Option<PathBuf>,
        line: Option<u32>,
        /// Only the tests that failed when they last ran, as the test tool remembers them.
        failed: bool,
    },
    /// Traces the function that `line` of `file`, counted from 1, is in, on `node`, or ends
    /// its trace when it has one. The reply is `traced`; the calls come in `trace_events`.
    TraceToggle {
        id: u64,
        project: PathBuf,
        node: String,
        file: PathBuf,
        line: u32,
    },
    /// Ends every trace on `node`.
    TraceClear {
        project: PathBuf,
        node: String,
    },
    /// Ends the test run of `project`, which then answers `tested` with an error.
    TestStop {
        project: PathBuf,
    },
    /// Ends the evaluation running in `node`'s REPL, which then answers with an error.
    EvalStop {
        project: PathBuf,
        node: String,
    },
    /// Starts diagram subscription `sub` on `node`, which must still be `project`'s node that
    /// is up. The core sends a `snapshot`, then a `diff` after every poll, until `unsubscribe`
    /// or `ended`. A subscription never changes: expanding or recentering subscribes anew.
    Subscribe {
        sub: u64,
        project: PathBuf,
        node: String,
        view: View,
    },
    Unsubscribe {
        sub: u64,
    },
    /// The shell wrote `path` at buffer `version`. The core builds `project` and reports it
    /// as `build`, then hot-loads a managed node that is up and reports that as `reload`.
    Saved {
        project: PathBuf,
        path: PathBuf,
        version: u64,
    },
    /// The user confirmed killing `pids`, which still run `module`'s old code on `node`. The
    /// core kills those of them that still do, then builds and loads again.
    KillOldCode {
        project: PathBuf,
        node: String,
        module: String,
        pids: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToShell {
    Hello {
        os_pid: u32,
    },
    Workspace {
        id: u64,
        root: PathBuf,
        projects: Vec<Project>,
    },
    /// The reply to `toolchain_env`. `otp_major` is `None` when no `erl` was found.
    Toolchain {
        id: u64,
        project: PathBuf,
        env: BTreeMap<String, String>,
        otp_major: Option<u8>,
    },
    /// `project`'s node changed state. Sent on every change and once per project after
    /// `open_workspace`.
    Node {
        project: PathBuf,
        state: NodeState,
    },
    /// The reply to `procs`. `error` is set, and `rows` empty, when the node could not answer.
    ProcList {
        id: u64,
        project: PathBuf,
        node: String,
        sort: ProcSort,
        total: u64,
        rows: Vec<ProcRow>,
        error: Option<String>,
    },
    /// The reply to `proc_detail`. `detail` is `None` when the process is gone or the node
    /// could not answer, and `error` says which.
    ProcView {
        id: u64,
        project: PathBuf,
        node: String,
        pid: String,
        detail: Option<Box<ProcInfo>>,
        error: Option<String>,
    },
    /// The reply to `proc_act`. `note` says what happened, or `error` why nothing did.
    /// `select` is the process to show next, as after a restart.
    ProcActed {
        id: u64,
        project: PathBuf,
        node: String,
        pid: String,
        action: ProcAction,
        note: Option<String>,
        select: Option<String>,
        error: Option<String>,
    },
    /// The reply to `eval`. `output` is what the code printed. Then `value` is its result
    /// as text, or `error` says why there is none.
    Evaluated {
        id: u64,
        project: PathBuf,
        node: String,
        output: String,
        value: Option<String>,
        error: Option<String>,
    },
    /// The reply to `complete`. An item's label replaces the last `size` bytes of the code.
    Completed {
        id: u64,
        project: PathBuf,
        node: String,
        size: usize,
        items: Vec<Completion>,
        error: Option<String>,
    },
    /// The reply to `expand`: the macro's `name`, its call expanded `once`, and expanded in
    /// `full`, with the calls inside it expanded too. Or `error` says why there is none.
    Expanded {
        id: u64,
        project: PathBuf,
        node: String,
        name: String,
        once: String,
        full: String,
        error: Option<String>,
    },
    /// The answer to `trace_toggle` `id`: every function traced on `node` now, or why the
    /// toggle did nothing.
    Traced {
        id: u64,
        project: PathBuf,
        node: String,
        points: Vec<TracePoint>,
        error: Option<String>,
    },
    /// The calls traced functions saw on `node` since the last message, the functions
    /// traced now, how many calls were dropped for coming too fast, and why tracing ended,
    /// if it did. An empty `points` means nothing is traced any more.
    TraceEvents {
        project: PathBuf,
        node: String,
        points: Vec<TracePoint>,
        events: Vec<TraceEvent>,
        dropped: u64,
        notice: Option<String>,
    },
    /// More output of test run `id`, in whole lines and without colour codes.
    TestOutput {
        id: u64,
        text: String,
    },
    /// Test run `id` ended. `status` is the test tool's exit status, 0 when every test
    /// passed. `error` says why there is none: the run was stopped or could not start.
    /// `results` has each test's result when the test tool reported them one by one, which
    /// `mix test` does.
    Tested {
        id: u64,
        project: PathBuf,
        status: Option<i32>,
        ms: u64,
        error: Option<String>,
        results: Option<Vec<TestResult>>,
    },
    /// The first message of subscription `sub`. `cost_us` is the poll's time on the node.
    Snapshot {
        sub: u64,
        seq: u64,
        cost_us: u64,
        graph: Graph,
    },
    /// What changed since message `seq - 1` of `sub`. Sent after every poll, empty or not.
    Diff {
        sub: u64,
        seq: u64,
        cost_us: u64,
        diff: GraphDiff,
    },
    /// The core dropped subscription `sub`, for example because its node is no longer up.
    Ended {
        sub: u64,
        reason: String,
    },
    /// A build of `project` started or ended. `saved` is the latest save it covers, so its
    /// diagnostics describe that version of that file; `None` for a build asked for by Start.
    Build {
        project: PathBuf,
        saved: Option<SavedFile>,
        build: BuildState,
    },
    /// What loading a green build into `node` did. `modules` lists only the modules that
    /// changed. `ms` is the load's time, from the core asking to the node answering.
    Reload {
        project: PathBuf,
        node: String,
        saved: Option<SavedFile>,
        ms: u64,
        modules: Vec<ModuleReload>,
        error: Option<String>,
    },
    /// A message type this shell does not know, from a newer core. The shell skips it.
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub kind: ProjectKind,
    pub path: PathBuf,
    /// The app folders of an umbrella or a multi-app rebar3 project. Empty for a single app.
    pub apps: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Mix,
    Umbrella,
    Rebar3,
}

/// A project node's lifecycle. `managed` nodes were started by Beamarium; the others were
/// attached by name and never get hot-loaded code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum NodeState {
    Stopped,
    /// Start asked for a build, and the node launches only if it is green.
    Building,
    /// Start found the build broken, so no node started. A failed compile deletes beams.
    BuildFailed {
        diagnostics: Vec<BuildDiagnostic>,
    },
    /// A managed node asked to stop, until its OS process is gone.
    Stopping {
        node: String,
    },
    /// Starting or attaching. A managed node stays here until its applications have started.
    Booting {
        node: String,
        managed: bool,
    },
    /// `boot_ms` is how long the project took to boot, for a node this core started.
    Up {
        node: String,
        managed: bool,
        otp_release: String,
        boot_ms: Option<u64>,
    },
    /// The connection dropped while the node's OS process still runs. `since_ms` is Unix time.
    Lost {
        node: String,
        managed: bool,
        since_ms: u64,
    },
    /// The node's OS process ended. `status` is its exit status when the core saw it.
    Exited {
        node: String,
        status: Option<i32>,
        log_tail: Vec<String>,
    },
    /// Attaching failed, for example on a wrong cookie.
    Refused {
        node: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    pub path: PathBuf,
    pub version: u64,
}

/// `ms` is the compile subprocess's wall time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BuildState {
    Running,
    Ok {
        ms: u64,
        diagnostics: Vec<BuildDiagnostic>,
    },
    Failed {
        ms: u64,
        diagnostics: Vec<BuildDiagnostic>,
    },
}

/// A name the REPL's input can end in. `detail` is a function's arities, such as `/1, /2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionKind {
    Variable,
    Function,
    Macro,
    Module,
    /// A key of a map or a struct.
    Field,
}

/// A traced function. `line`, counted from 1, is where it starts in `file`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TracePoint {
    pub module: String,
    pub function: String,
    pub arity: u32,
    pub file: PathBuf,
    pub line: u32,
}

/// How one test ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestOutcome {
    Passed,
    Failed,
    Skipped,
    /// Left out of this run, as the other tests of a file are when one test runs.
    Excluded,
    /// Not run, because the setup of its module failed.
    Invalid,
}

/// One test of a run. `line` is where the test is defined and `failed_at` the line of its
/// file the failure came from, when the failure passed through that file. `message` is
/// the failure as the test tool printed it, without the test's name and place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub module: String,
    pub name: String,
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
    pub outcome: TestOutcome,
    pub us: u64,
    pub message: Option<String>,
    pub failed_at: Option<u32>,
}

/// What a traced call did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceKind {
    Call,
    Return,
    Exception,
    /// A message from one process that runs a traced function to another.
    Send,
}

/// One call to a traced function, its return, its exception, or a message sent between two
/// processes that run traced functions. `text` is the call with its arguments, the value
/// returned, the exception, or the message, and `to` the message's receiver. `depth` counts the traced calls of
/// the same process that this one is inside. `at_us` is the node's clock in microseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceEvent {
    pub pid: String,
    pub name: String,
    pub kind: TraceKind,
    pub module: String,
    pub function: String,
    pub arity: u32,
    pub depth: u32,
    pub at_us: u64,
    pub text: String,
    pub to: Option<String>,
}

/// One compiler message. `line` and `column` count from 1; `None` when the compiler did not
/// place it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildDiagnostic {
    pub file: PathBuf,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub severity: Severity,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// What loading one changed module did. `Blocked` names the processes that still run its
/// old code: when `loaded`, the new code is in and they stay on the old until they end;
/// otherwise older code was still in use and the new code waits. `StillBlocked` is code an
/// earlier reload loaded that still waits on such processes, so this reload loaded nothing
/// of it. Nothing was killed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum ModuleReload {
    Loaded {
        module: String,
    },
    Blocked {
        module: String,
        procs: Vec<OldCodeProc>,
        loaded: bool,
    },
    StillBlocked {
        module: String,
        procs: Vec<OldCodeProc>,
    },
    Failed {
        module: String,
        reason: String,
    },
}

/// A process running old code. `name` is its registered name, else its initial call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OldCodeProc {
    pub pid: String,
    pub name: String,
}

/// A language the REPL evaluates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    Elixir,
    Erlang,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcSort {
    Memory,
    Mailbox,
    Reductions,
}

/// What the IDE can do to one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcAction {
    Kill,
    Gc,
    Suspend,
    Resume,
    Restart,
}

/// One process, rendered on the node. `name` is the registered name, else the initial call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcRow {
    pub pid: String,
    pub name: String,
    pub current: String,
    pub memory: u64,
    pub mailbox: u64,
    pub reductions: u64,
}

/// One process in detail. `state` is the rendered OTP state, cut to a size limit on the node.
/// `state_note` says why there is no state, or that it was cut.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcInfo {
    pub pid: String,
    pub name: String,
    pub status: String,
    pub memory: u64,
    pub mailbox: u64,
    pub reductions: u64,
    pub current: String,
    pub initial_call: String,
    pub links: Vec<String>,
    pub monitors: Vec<String>,
    pub state: Option<String>,
    pub state_note: Option<String>,
    /// The actions the node offers for this process now.
    pub actions: Vec<ProcAction>,
    /// Why a kill needs a second press, as for a supervisor.
    pub confirm: Option<String>,
}

/// What a diagram subscription watches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "view", rename_all = "snake_case")]
pub enum View {
    /// The node and every node connected to it, without the IDE's own node.
    Cluster,
    /// The supervision tree of `app`, or of the project's own application when `None`. Each
    /// supervisor lists `page_size` children, or the count `shown` gives it.
    Tree {
        app: Option<String>,
        page_size: u32,
        shown: Vec<Shown>,
    },
    /// `pid` and the processes linked to it, monitoring it, or monitored by it, to `depth`.
    Neighborhood { pid: String, depth: u32 },
}

/// How many children of `supervisor` (a vertex id) a tree lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub supervisor: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Graph {
    pub vertices: Vec<Vertex>,
    pub edges: Vec<Edge>,
}

/// A vertex's `id` is stable across polls. In a tree it is the node name and the path of
/// child ids, so a new `pid` under the same id is a restart. A child without an id, such as
/// a DynamicSupervisor's, is keyed by its pid instead, so it never restarts in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vertex {
    pub id: String,
    pub label: String,
    /// Order among siblings. A group card comes last.
    pub rank: u32,
    pub pid: Option<String>,
    pub info: VertexInfo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VertexInfo {
    /// A node of the cluster. A peer that did not answer has no numbers.
    Node {
        role: NodeRole,
        otp_release: Option<String>,
        procs: Option<u64>,
        memory: Option<u64>,
    },
    /// `strategy` is set only when the node exposes it.
    Supervisor {
        strategy: Option<String>,
        children: u64,
    },
    Worker {
        mailbox: u64,
    },
    /// "+9,950 more": `supervisor` lists `shown` children and `hidden` more.
    Group {
        supervisor: String,
        shown: u32,
        hidden: u64,
    },
    /// A process of a neighborhood. `hidden` counts its neighbors left out by the cap.
    Process {
        mailbox: Option<u64>,
        hidden: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeRole {
    /// The project's node.
    Target,
    Peer,
}

/// Distribution and link edges have no direction. A monitor points from the monitoring
/// process to the monitored one, and supervises from supervisor to child.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Distribution,
    Supervises,
    Link,
    Monitor,
}

/// `changed` holds the whole new vertex. `restarted` names the ids in `changed` whose pid
/// changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphDiff {
    pub added: Vec<Vertex>,
    pub changed: Vec<Vertex>,
    pub removed: Vec<String>,
    pub restarted: Vec<String>,
    pub edges_added: Vec<Edge>,
    pub edges_removed: Vec<Edge>,
}

/// Compact JSON with object keys sorted, the same bytes Elixir's `JSON.encode!/1` gives
/// for the core's maps, so fixtures compare byte for byte on both sides.
pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut value = serde_json::to_value(msg).expect("protocol messages always serialize");
    value.sort_all_objects();
    serde_json::to_vec(&value).expect("a JSON value always serializes")
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    serde_json::from_slice(bytes)
}

pub fn write_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let body = encode(msg);
    w.write_all(&(body.len() as u32).to_be_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

/// Reads one frame. `Ok(None)` means the peer closed the stream between frames. A stream
/// that ends anywhere inside a frame is an `UnexpectedEof` error.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    loop {
        match r.read(&mut len[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    r.read_exact(&mut len[1..])?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame of {len} bytes exceeds {MAX_FRAME}"),
        ));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}
