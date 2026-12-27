//! `LspClient` runs one language server for one project and keeps it running.
//!
//! ```text
//! Starting → Initializing → Ready → Restarting(n) → Ready
//!                                 ↘ Failed { reason, log_tail }
//! ```
//!
//! One supervisor thread owns the process and every open document. On `Ready` it clears its
//! diagnostics and sends `didOpen` with the current text of every document, which is safe to
//! repeat, so a restart converges however many edits it missed.
//!
//! Document versions are the buffer's own. A request names the version it was asked at and
//! waits until the server has that version, so its positions mean what the asker meant. The
//! server knows each text by a wire version, which equals the buffer's until the client sends
//! a text again without a new buffer version, after the server finishes a build.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::ops::Range;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_channel::oneshot;
use lsp_types::{
    ClientCapabilities, ClientInfo, Diagnostic, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    InitializeParams, InitializeResult, PublishDiagnosticsParams, ServerCapabilities,
    TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncSaveOptions, Uri,
    VersionedTextDocumentIdentifier, WindowClientCapabilities, WorkspaceFolder,
};
use ropey::Rope;
use serde_json::Value;

use crate::position;

use crate::servers::{Binary, Server};
use crate::wire::{self, Decoder, Id, Message, ResponseError};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Starting,
    Initializing,
    Ready,
    /// The server exited `n` times in the window and restarts after a backoff.
    Restarting(u32),
    Failed {
        reason: String,
        log_tail: Vec<String>,
    },
}

impl Status {
    /// The status bar text, such as `Expert ready`.
    pub fn text(&self, name: &str) -> String {
        match self {
            Status::Starting | Status::Initializing => format!("{name} starting"),
            Status::Ready => format!("{name} ready"),
            Status::Restarting(n) => format!("{name} restarting ({n})"),
            Status::Failed { .. } => format!("{name} stopped"),
        }
    }

    fn key(&self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Initializing => "initializing",
            Status::Ready => "ready",
            Status::Restarting(_) => "restarting",
            Status::Failed { .. } => "failed",
        }
    }
}

/// One edit to a document: replace the bytes in `range` of the text just before it, or the
/// whole text when `range` is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChange {
    pub range: Option<Range<usize>>,
    pub text: String,
}

/// Why a request has no answer.
#[derive(Debug, Clone, PartialEq)]
pub enum RequestError {
    /// No server is ready: it is starting, restarting, or stopped.
    Restarting,
    /// The document moved past the version the request was asked at, or closed.
    Stale,
    /// The server answered with an error.
    Failed(ResponseError),
}

/// A server's diagnostics for one document, with each range in bytes of the document's text
/// at `version`. `version` and the ranges are `None` for a document that is not open.
#[derive(Debug, Clone)]
pub struct Published {
    pub uri: Uri,
    pub version: Option<i32>,
    pub diagnostics: Vec<(Option<Range<usize>>, Diagnostic)>,
    /// When the server's message arrived.
    pub received: Instant,
    /// When the server was sent the text the diagnostics describe.
    pub sent: Option<Instant>,
}

/// A request's answer, and how long the server took to give it.
#[derive(Debug)]
pub struct Answered<T> {
    pub result: Result<T, RequestError>,
    /// From sending the request to its answer arriving. `None` when the server never got it.
    pub server: Option<Duration>,
}

/// What the client needs from its owner. Every call comes from the supervisor thread.
pub trait Host: Send + 'static {
    /// The binary to run, asked before every start so a rollback takes effect.
    fn binary(&self) -> Result<Binary, String>;
    fn status(&self, _status: &Status) {}
    fn diagnostics(&self, _published: Published) {}
    /// `binary` could not start, failed `initialize` twice, or exited too often.
    fn report_failed(&self, _binary: &Binary) {}
}

#[derive(Debug, Clone)]
pub struct Config {
    /// For logs, such as `expert`.
    pub name: String,
    pub args: Vec<String>,
    pub root: PathBuf,
    /// Set on top of the shell's own environment, from the core's `toolchain_env`.
    pub env: BTreeMap<String, String>,
    /// The first restart waits this long, and each later one twice the one before.
    pub backoff: Duration,
    pub window: Duration,
    /// More exits than this within `window` is `Failed`.
    pub max_exits: usize,
    pub init_timeout: Duration,
    /// Titles of the server's progress that end in a build. The server drops edits it got
    /// while building, so each open document is sent again when one ends.
    pub rebuilds: &'static [&'static str],
}

impl Config {
    pub fn new(server: &Server, root: PathBuf, env: BTreeMap<String, String>) -> Config {
        Config {
            name: server.kind.key().into(),
            args: server.args.iter().map(|a| a.to_string()).collect(),
            root,
            env,
            backoff: Duration::from_millis(500),
            window: Duration::from_secs(180),
            max_exits: 5,
            init_timeout: Duration::from_secs(120),
            rebuilds: server.rebuilds,
        }
    }
}

/// `file://` URI for an absolute path.
pub fn file_uri(path: &Path) -> Uri {
    let mut uri = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(byte as char)
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    Uri::from_str(&uri).expect("a percent-encoded path is a valid URI")
}

/// The path of a `file://` URI, or `None` for any other scheme.
pub fn file_path(uri: &Uri) -> Option<PathBuf> {
    let encoded = uri.as_str().strip_prefix("file://")?;
    let bytes = encoded.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (
            bytes[i],
            bytes.get(i + 1).copied(),
            bytes.get(i + 2).copied(),
        ) {
            (b'%', Some(hi), Some(lo)) if hex(hi).is_some() && hex(lo).is_some() => {
                decoded.push((hex(hi).unwrap() * 16 + hex(lo).unwrap()) as u8);
                i += 3;
            }
            (byte, _, _) => {
                decoded.push(byte);
                i += 1;
            }
        }
    }
    use std::os::unix::ffi::OsStringExt as _;
    Some(PathBuf::from(std::ffi::OsString::from_vec(decoded)))
}

const LOG_LINES: usize = 500;
/// Bytes waiting for a server that stopped reading its input. Past this the server is killed
/// and restarts, so a stuck server costs bounded memory.
pub const MAX_QUEUED: usize = 16 * 1024 * 1024;
const TAIL_LINES: usize = 20;
/// Texts each document keeps from recent versions, to read diagnostics that name one.
const HISTORY: usize = 32;
/// Requests waiting for a version. Past this the oldest is answered `Stale`.
const MAX_WAITING: usize = 64;
/// A publish with no version that arrives this soon after a change may describe the text
/// before the change. It waits this long after the change, and a newer publish replaces it.
const AMBIGUOUS: Duration = Duration::from_millis(60);

#[derive(Default)]
struct Shared {
    status: Mutex<Option<Status>>,
    pid: Mutex<Option<u32>>,
    binary: Mutex<Option<Binary>>,
    capabilities: Mutex<Option<ServerCapabilities>>,
    log: Mutex<VecDeque<String>>,
}

impl Shared {
    fn log(&self, line: String) {
        let mut log = self.log.lock().unwrap();
        if log.len() == LOG_LINES {
            log.pop_front();
        }
        log.push_back(line);
    }

    fn tail(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        log.iter()
            .skip(log.len().saturating_sub(TAIL_LINES))
            .cloned()
            .collect()
    }
}

type Reply = Box<dyn FnOnce(Result<Value, RequestError>, Option<Duration>) + Send>;

struct Request {
    method: &'static str,
    params: Value,
    reply: Reply,
    /// Whether the asker dropped its receiver.
    canceled: Box<dyn Fn() -> bool + Send>,
}

impl Request {
    fn canceled(&self) -> bool {
        (self.canceled)()
    }
}

enum Event {
    Open {
        uri: Uri,
        language_id: String,
        version: i32,
        text: Rope,
    },
    Change {
        uri: Uri,
        version: i32,
        changes: Vec<TextChange>,
        text: Rope,
    },
    Close {
        uri: Uri,
    },
    Saved {
        uri: Uri,
    },
    Request {
        at: Option<(Uri, i32)>,
        request: Request,
    },
    Restart,
    Shutdown,
    Incoming {
        generation: u64,
        msg: Message,
        received: Instant,
    },
    Exited {
        generation: u64,
    },
}

pub struct LspClient {
    handle: Handle,
    thread: Option<JoinHandle<()>>,
}

/// Sends documents and requests to a client from anywhere. It does not keep the server
/// running: once the client is dropped, requests answer `Restarting` and the rest is ignored.
#[derive(Clone)]
pub struct Handle {
    tx: Sender<Event>,
    shared: Arc<Shared>,
}

impl LspClient {
    pub fn start(config: Config, host: impl Host) -> LspClient {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let supervisor = Supervisor {
            config,
            host: Box::new(host),
            shared: shared.clone(),
            rx,
            tx: tx.clone(),
            docs: BTreeMap::new(),
            waiting: VecDeque::new(),
            deferred: BTreeMap::new(),
            diagnosed: BTreeSet::new(),
            exits: VecDeque::new(),
            failed_inits: 0,
            generation: 0,
        };
        let thread = thread::spawn(move || supervisor.run());
        LspClient {
            handle: Handle { tx, shared },
            thread: Some(thread),
        }
    }

    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }
}

impl std::ops::Deref for LspClient {
    type Target = Handle;

    fn deref(&self) -> &Handle {
        &self.handle
    }
}

impl Handle {
    pub fn status(&self) -> Status {
        self.shared
            .status
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(Status::Starting)
    }

    /// The running server's OS pid.
    pub fn pid(&self) -> Option<u32> {
        *self.shared.pid.lock().unwrap()
    }

    /// The binary the latest start ran.
    pub fn binary(&self) -> Option<Binary> {
        self.shared.binary.lock().unwrap().clone()
    }

    pub fn capabilities(&self) -> Option<ServerCapabilities> {
        self.shared.capabilities.lock().unwrap().clone()
    }

    /// The server's recent stderr and log messages.
    pub fn log(&self) -> Vec<String> {
        self.shared.log.lock().unwrap().iter().cloned().collect()
    }

    /// Opens a document at `version`. Opening an open document changes it to `text`.
    pub fn open(&self, uri: Uri, language_id: &str, version: i32, text: Rope) {
        self.send(Event::Open {
            uri,
            language_id: language_id.into(),
            version,
            text,
        });
    }

    /// Moves a document to `version` by `changes`, applied in order, after which it reads
    /// `text`. The server gets the changes when they apply cleanly, else the whole text.
    pub fn change(&self, uri: Uri, version: i32, changes: Vec<TextChange>, text: Rope) {
        self.send(Event::Change {
            uri,
            version,
            changes,
            text,
        });
    }

    pub fn close(&self, uri: Uri) {
        self.send(Event::Close { uri });
    }

    /// Tells the server the document was written to disk.
    pub fn saved(&self, uri: Uri) {
        self.send(Event::Saved { uri });
    }

    /// Stops the server and starts it again, with a fresh exit count. Restart leaves `Failed`.
    pub fn restart(&self) {
        self.send(Event::Restart);
    }

    /// Sends a request. With `at`, it waits until the server has that version of the
    /// document, and answers `Stale` once the document moves past it. A request while no
    /// server is ready answers `Restarting` at once. A dropped receiver cancels the wait.
    pub fn request<R: lsp_types::request::Request>(
        &self,
        at: Option<(Uri, i32)>,
        params: R::Params,
    ) -> oneshot::Receiver<Result<R::Result, RequestError>> {
        let (tx, rx) = oneshot::channel();
        self.ask::<R, _>(at, params, tx, |answered| answered.result);
        rx
    }

    /// [`Handle::request`], with the server's own time for this request.
    pub fn request_timed<R: lsp_types::request::Request>(
        &self,
        at: Option<(Uri, i32)>,
        params: R::Params,
    ) -> oneshot::Receiver<Answered<R::Result>> {
        let (tx, rx) = oneshot::channel();
        self.ask::<R, _>(at, params, tx, |answered| answered);
        rx
    }

    fn ask<R: lsp_types::request::Request, T: Send + 'static>(
        &self,
        at: Option<(Uri, i32)>,
        params: R::Params,
        tx: oneshot::Sender<T>,
        shape: fn(Answered<R::Result>) -> T,
    ) {
        let tx = Arc::new(Mutex::new(Some(tx)));
        let watch = tx.clone();
        let reply: Reply = Box::new(move |result, server| {
            let result = result.and_then(|value| {
                wire::parse(value).map_err(|e| {
                    RequestError::Failed(ResponseError {
                        code: -32700,
                        message: e.to_string(),
                    })
                })
            });
            if let Some(tx) = tx.lock().unwrap().take() {
                let _ = tx.send(shape(Answered { result, server }));
            }
        });
        self.send(Event::Request {
            at,
            request: Request {
                method: R::METHOD,
                params: serde_json::to_value(params).expect("LSP params always serialize"),
                reply,
                canceled: Box::new(move || {
                    watch
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_none_or(oneshot::Sender::is_canceled)
                }),
            },
        });
    }

    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.handle.send(Event::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One text of a document: the buffer's version, the version the server knows it by, and
/// when the server got it, `None` until it has.
#[derive(Clone)]
struct Text {
    version: i32,
    wire: i32,
    rope: Rope,
    sent: Option<Instant>,
}

struct Doc {
    language_id: String,
    current: Text,
    /// Recent texts, oldest first, at most [`HISTORY`].
    history: VecDeque<Text>,
}

impl Doc {
    fn new(language_id: String, version: i32, rope: Rope) -> Doc {
        Doc {
            language_id,
            current: Text {
                version,
                wire: version,
                rope,
                sent: None,
            },
            history: VecDeque::new(),
        }
    }

    fn version(&self) -> i32 {
        self.current.version
    }

    /// Moves to `version`. Its wire version follows the buffer's, and always grows.
    fn set(&mut self, version: i32, rope: Rope) {
        let wire = version.max(self.current.wire.saturating_add(1));
        self.push(Text {
            version,
            wire,
            rope,
            sent: None,
        });
    }

    /// The same text under a new wire version, for sending it again.
    fn again(&mut self) {
        let mut text = self.current.clone();
        text.wire = text.wire.saturating_add(1);
        text.sent = None;
        self.push(text);
    }

    fn push(&mut self, text: Text) {
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        let old = std::mem::replace(&mut self.current, text);
        self.history.push_back(old);
    }

    fn at_wire(&self, wire: i32) -> Option<&Text> {
        std::iter::once(&self.current)
            .chain(self.history.iter().rev())
            .find(|t| t.wire == wire)
    }

    fn did_open(&mut self, uri: &Uri) -> Message {
        self.current.sent = Some(Instant::now());
        Message::notification(
            "textDocument/didOpen",
            DidOpenTextDocumentParams {
                text_document: TextDocumentItem {
                    uri: uri.clone(),
                    language_id: self.language_id.clone(),
                    version: self.current.wire,
                    text: self.current.rope.to_string(),
                },
            },
        )
    }

    /// The whole current text as a change.
    fn did_change_whole(&mut self, uri: &Uri) -> Message {
        self.did_change(uri, whole(&self.current.rope))
    }

    fn did_change(
        &mut self,
        uri: &Uri,
        content_changes: Vec<TextDocumentContentChangeEvent>,
    ) -> Message {
        self.current.sent = Some(Instant::now());
        let params = DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier {
                uri: uri.clone(),
                version: self.current.wire,
            },
            content_changes,
        };
        Message::notification("textDocument/didChange", params)
    }
}

fn whole(text: &Rope) -> Vec<TextDocumentContentChangeEvent> {
    vec![TextDocumentContentChangeEvent {
        range: None,
        range_length: None,
        text: text.to_string(),
    }]
}

/// The server's form of `changes`, or `None` when one does not fit the text it applies to
/// or together they do not make `after`, so the server never drifts from the buffer.
fn content_changes(
    before: &Rope,
    changes: &[TextChange],
    after: &Rope,
) -> Option<Vec<TextDocumentContentChangeEvent>> {
    let mut text = before.clone();
    let mut events = Vec::with_capacity(changes.len());
    for change in changes {
        let Some(range) = &change.range else {
            text = Rope::from_str(&change.text);
            events.push(TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: change.text.clone(),
            });
            continue;
        };
        let fits = range.start <= range.end
            && range.end <= text.len()
            && text.is_char_boundary(range.start)
            && text.is_char_boundary(range.end);
        if !fits {
            return None;
        }
        events.push(TextDocumentContentChangeEvent {
            range: Some(lsp_types::Range {
                start: position::to_lsp(&text, range.start),
                end: position::to_lsp(&text, range.end),
            }),
            range_length: None,
            text: change.text.clone(),
        });
        text.remove(range.clone());
        text.insert(range.start, &change.text);
    }
    (text.len() == after.len() && text == *after).then_some(events)
}

struct Running {
    child: Child,
    /// Frames for the thread that owns stdin, so a server that stops reading never blocks
    /// the supervisor.
    out: Sender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
    generation: u64,
    next_id: i64,
    init_id: i64,
    ready: bool,
    /// Whether the server takes ranged changes, from its `initialize` answer.
    incremental: bool,
    /// Whether `didSave` carries the text, from its `initialize` answer.
    save_text: bool,
    /// The title of each progress the server has begun and not ended.
    progress: HashMap<String, String>,
    pending: HashMap<i64, (Instant, Reply)>,
}

impl Running {
    fn send(&mut self, msg: &Message) {
        let frame = wire::encode(msg);
        let queued = self.queued.fetch_add(frame.len(), Ordering::Relaxed) + frame.len();
        if queued > MAX_QUEUED {
            // The reader sees the exit and the supervisor restarts the server.
            self.signal_group();
            return;
        }
        let _ = self.out.send(frame);
    }

    fn request(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&Message::request(id, method, params));
        id
    }

    /// SIGKILLs the server's process group. Only called before `wait` reaps the leader, so
    /// the group id cannot belong to anyone else yet.
    fn signal_group(&self) {
        // SAFETY: kill(2) with a negative pid signals the process group; no memory is shared.
        unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
    }

    /// Kills the server's whole process group, so helpers it started go with it, and reaps it.
    fn kill(&mut self) {
        self.signal_group();
        let _ = self.child.wait();
    }

    /// Whether the server exited, without reaping it.
    fn exited(&self) -> bool {
        // SAFETY: an all-zero siginfo_t is valid for waitid to overwrite.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid(2) writes only into `info`. WNOWAIT leaves the child unreaped.
        let found = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        // SAFETY: waitid filled `info`, or left it zeroed.
        found != 0 || unsafe { info.si_pid() } != 0
    }

    /// Asks the server to shut down and exit, then kills whatever is left after a second.
    fn stop(mut self) {
        self.request("shutdown", Value::Null);
        self.send(&Message::notification("exit", Value::Null));
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && !self.exited() {
            thread::sleep(Duration::from_millis(20));
        }
        for (_, (_, reply)) in self.pending.drain() {
            reply(Err(RequestError::Restarting), None);
        }
        self.kill();
    }

    fn send_request(&mut self, request: Request) {
        let id = self.request(request.method, request.params);
        self.pending.insert(id, (Instant::now(), request.reply));
    }
}

enum End {
    /// `init_failed` when `initialize` answered with an error or not at all. An exit before
    /// `Ready`, such as a kill, counts only as an exit.
    Exited {
        init_failed: bool,
        reason: String,
    },
    Restart,
    Shutdown,
}

enum Wake {
    Timeout,
    Restart,
    Shutdown,
}

struct Supervisor {
    config: Config,
    host: Box<dyn Host>,
    shared: Arc<Shared>,
    rx: Receiver<Event>,
    tx: Sender<Event>,
    docs: BTreeMap<Uri, Doc>,
    /// Requests waiting for their document to reach a version, oldest first.
    waiting: VecDeque<(Uri, i32, Request)>,
    /// Publishes without a version that came too soon after a change to tell which text
    /// they describe, held until [`AMBIGUOUS`] after the latest change.
    deferred: BTreeMap<Uri, (Vec<Diagnostic>, Instant)>,
    /// Documents this server has published diagnostics for, cleared on the next `Ready`.
    diagnosed: BTreeSet<Uri>,
    /// When the server exited, within the last `window`.
    exits: VecDeque<Instant>,
    failed_inits: u32,
    generation: u64,
}

impl Supervisor {
    fn run(mut self) {
        loop {
            let end = self.run_once();
            *self.shared.pid.lock().unwrap() = None;
            match end {
                End::Shutdown => return,
                End::Restart => self.reset(),
                End::Exited {
                    init_failed,
                    reason,
                } => {
                    self.shared.log(format!("{} {reason}", self.config.name));
                    let now = Instant::now();
                    self.exits.push_back(now);
                    while self
                        .exits
                        .front()
                        .is_some_and(|t| now.duration_since(*t) > self.config.window)
                    {
                        self.exits.pop_front();
                    }
                    if init_failed {
                        self.failed_inits += 1;
                    }
                    let failed = if self.failed_inits >= 2 {
                        Some(format!("initialize failed twice: {reason}"))
                    } else if self.exits.len() > self.config.max_exits {
                        Some(format!(
                            "exited {} times in {} s: {reason}",
                            self.exits.len(),
                            self.config.window.as_secs()
                        ))
                    } else {
                        None
                    };
                    if let Some(reason) = failed {
                        if let Some(binary) = self.shared.binary.lock().unwrap().clone() {
                            self.host.report_failed(&binary);
                        }
                        if !self.fail(reason) {
                            return;
                        }
                        self.reset();
                        continue;
                    }
                    let n = self.exits.len() as u32;
                    self.set(Status::Restarting(n));
                    let delay = self.config.backoff * 2u32.saturating_pow(n - 1);
                    match self.idle(Some(Instant::now() + delay)) {
                        Wake::Timeout => {}
                        Wake::Restart => self.reset(),
                        Wake::Shutdown => return,
                    }
                }
            }
        }
    }

    fn reset(&mut self) {
        self.exits.clear();
        self.failed_inits = 0;
    }

    fn set(&self, status: Status) {
        let pid = self.shared.pid.lock().unwrap().unwrap_or(0);
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        eprintln!(
            "beamarium: lsp {} {} pid={pid} unix_ms={ms}",
            self.config.name,
            status.key()
        );
        *self.shared.status.lock().unwrap() = Some(status.clone());
        self.host.status(&status);
    }

    /// Shows `Failed` and waits for Restart. False on shutdown.
    fn fail(&mut self, reason: String) -> bool {
        eprintln!("beamarium: {} stopped: {reason}", self.config.name);
        self.set(Status::Failed {
            reason,
            log_tail: self.shared.tail(),
        });
        matches!(self.idle(None), Wake::Restart)
    }

    /// Keeps documents current while no server runs, until `deadline` or a Restart.
    fn idle(&mut self, deadline: Option<Instant>) -> Wake {
        loop {
            let event = match deadline {
                None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => self
                    .rx
                    .recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            match event {
                Err(RecvTimeoutError::Timeout) => return Wake::Timeout,
                Err(RecvTimeoutError::Disconnected) | Ok(Event::Shutdown) => return Wake::Shutdown,
                Ok(Event::Restart) => return Wake::Restart,
                Ok(event) => self.document(event, None),
            }
        }
    }

    fn run_once(&mut self) -> End {
        self.set(Status::Starting);
        let binary = match self.host.binary() {
            Ok(binary) => binary,
            Err(reason) => {
                return if self.fail(reason) {
                    End::Restart
                } else {
                    End::Shutdown
                };
            }
        };
        *self.shared.binary.lock().unwrap() = Some(binary.clone());
        let mut running = match self.spawn(&binary) {
            Ok(running) => running,
            Err(e) => {
                let reason = format!("cannot start {}: {e}", binary.exe.display());
                self.host.report_failed(&binary);
                return if self.fail(reason) {
                    End::Restart
                } else {
                    End::Shutdown
                };
            }
        };
        self.set(Status::Initializing);
        running.init_id = running.request("initialize", self.initialize_params());
        let deadline = Instant::now() + self.config.init_timeout;
        loop {
            let event = match (running.ready, self.next_due()) {
                (true, None) => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                (true, Some(due)) => self
                    .rx
                    .recv_timeout(due.saturating_duration_since(Instant::now())),
                (false, _) => self
                    .rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now())),
            };
            let event = match event {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) if running.ready => {
                    self.release_deferred();
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => {
                    running.kill();
                    return End::Exited {
                        init_failed: true,
                        reason: "did not answer initialize".into(),
                    };
                }
                Err(RecvTimeoutError::Disconnected) => {
                    running.stop();
                    return End::Shutdown;
                }
            };
            match event {
                Event::Shutdown => {
                    running.stop();
                    return End::Shutdown;
                }
                Event::Restart => {
                    running.stop();
                    return End::Restart;
                }
                Event::Exited { generation } if generation == running.generation => {
                    running.kill();
                    self.deferred.clear();
                    let status = running.child.wait().ok();
                    for (_, (_, reply)) in running.pending.drain() {
                        reply(Err(RequestError::Restarting), None);
                    }
                    return End::Exited {
                        init_failed: false,
                        reason: match status {
                            Some(status) => format!("exited ({status})"),
                            None => "exited".into(),
                        },
                    };
                }
                Event::Incoming {
                    generation,
                    msg,
                    received,
                } if generation == running.generation => {
                    if let Err(reason) = self.incoming(&mut running, msg, received) {
                        running.kill();
                        return End::Exited {
                            init_failed: true,
                            reason,
                        };
                    }
                }
                Event::Incoming { .. } | Event::Exited { .. } => {}
                event => self.document(event, Some(&mut running)),
            }
        }
    }

    fn spawn(&mut self, binary: &Binary) -> std::io::Result<Running> {
        let mut child = Command::new(&binary.exe)
            .args(&self.config.args)
            .current_dir(&self.config.root)
            .envs(&self.config.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        self.generation += 1;
        let generation = self.generation;
        *self.shared.pid.lock().unwrap() = Some(child.id());
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let tx = self.tx.clone();
        let name = self.config.name.clone();
        let shared = self.shared.clone();
        thread::spawn(move || {
            let mut decoder = Decoder::default();
            let mut buf = vec![0; 64 * 1024];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                for msg in decoder.push(&buf[..n]) {
                    match msg {
                        Ok(msg) => {
                            let _ = tx.send(Event::Incoming {
                                generation,
                                msg,
                                received: Instant::now(),
                            });
                        }
                        Err(e) => shared.log(format!("{name}: {e}")),
                    }
                }
            }
            let _ = tx.send(Event::Exited { generation });
        });
        let shared = self.shared.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                shared.log(line);
            }
        });
        let (out, frames) = mpsc::channel::<Vec<u8>>();
        let queued = Arc::new(AtomicUsize::new(0));
        let written = queued.clone();
        // A broken pipe means the server is exiting; the reader reports the exit.
        thread::spawn(move || {
            for frame in frames {
                let sent = stdin.write_all(&frame).and_then(|()| stdin.flush());
                written.fetch_sub(frame.len(), Ordering::Relaxed);
                if sent.is_err() {
                    return;
                }
            }
        });
        Ok(Running {
            child,
            out,
            queued,
            generation,
            next_id: 1,
            init_id: 0,
            ready: false,
            incremental: false,
            save_text: false,
            progress: HashMap::new(),
            pending: HashMap::new(),
        })
    }

    fn initialize_params(&self) -> Value {
        let root = file_uri(&self.config.root);
        let name = self
            .config
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        #[allow(deprecated)]
        let params = InitializeParams {
            process_id: Some(std::process::id()),
            root_uri: Some(root.clone()),
            workspace_folders: Some(vec![WorkspaceFolder { uri: root, name }]),
            capabilities: ClientCapabilities {
                window: Some(WindowClientCapabilities {
                    work_done_progress: Some(true),
                    ..Default::default()
                }),
                text_document: Some(Default::default()),
                ..Default::default()
            },
            client_info: Some(ClientInfo {
                name: "Beamarium".into(),
                version: Some(env!("CARGO_PKG_VERSION").into()),
            }),
            ..Default::default()
        };
        serde_json::to_value(params).expect("initialize params serialize")
    }

    /// Handles one message from the server. An `Err` is a failed `initialize`.
    fn incoming(
        &mut self,
        running: &mut Running,
        msg: Message,
        received: Instant,
    ) -> Result<(), String> {
        match msg {
            Message::Response {
                id: Id::Number(id),
                result,
            } if id == running.init_id && !running.ready => {
                let result = result.map_err(|e| format!("initialize failed: {e}"))?;
                let init: InitializeResult =
                    wire::parse(result).map_err(|e| format!("initialize answered badly: {e}"))?;
                running.incremental = matches!(
                    &init.capabilities.text_document_sync,
                    Some(TextDocumentSyncCapability::Kind(
                        TextDocumentSyncKind::INCREMENTAL
                    ))
                ) || matches!(
                    &init.capabilities.text_document_sync,
                    Some(TextDocumentSyncCapability::Options(options))
                        if options.change == Some(TextDocumentSyncKind::INCREMENTAL)
                );
                running.save_text = matches!(
                    &init.capabilities.text_document_sync,
                    Some(TextDocumentSyncCapability::Options(options))
                        if matches!(
                            &options.save,
                            Some(TextDocumentSyncSaveOptions::SaveOptions(save))
                                if save.include_text == Some(true)
                        )
                );
                *self.shared.capabilities.lock().unwrap() = Some(init.capabilities);
                running.send(&Message::notification("initialized", serde_json::json!({})));
                running.ready = true;
                self.failed_inits = 0;
                self.deferred.clear();
                for uri in std::mem::take(&mut self.diagnosed) {
                    self.host.diagnostics(Published {
                        version: self.docs.get(&uri).map(Doc::version),
                        uri,
                        diagnostics: vec![],
                        received,
                        sent: None,
                    });
                }
                for (uri, doc) in &mut self.docs {
                    running.send(&doc.did_open(uri));
                }
                self.set(Status::Ready);
            }
            Message::Response {
                id: Id::Number(id),
                result,
            } => {
                if let Some((sent, reply)) = running.pending.remove(&id) {
                    reply(
                        result.map_err(RequestError::Failed),
                        Some(received.saturating_duration_since(sent)),
                    );
                }
            }
            Message::Response { .. } => {}
            Message::Request { id, method, params } => {
                let result = match method.as_str() {
                    "workspace/configuration" => {
                        let items = params["items"].as_array().map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; items])
                    }
                    _ => Value::Null,
                };
                running.send(&Message::Response {
                    id,
                    result: Ok(result),
                });
            }
            Message::Notification { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    match wire::parse::<PublishDiagnosticsParams>(params) {
                        Ok(params) => self.publish(params, received),
                        Err(e) => self.shared.log(format!("{}: {e}", self.config.name)),
                    }
                }
                "$/progress" => self.progress(running, &params),
                "window/logMessage" | "window/showMessage" => {
                    if let Some(text) = params["message"].as_str() {
                        self.shared.log(text.into());
                    }
                }
                _ => {}
            },
        }
        Ok(())
    }

    /// Takes a server's diagnostics for one document. Ones that name a text the client no
    /// longer has are dropped, since no text is left to read them against. Ones that name no
    /// text describe the newest, unless a change went out too recently to tell; those wait.
    fn publish(&mut self, params: PublishDiagnosticsParams, received: Instant) {
        let uri = params.uri;
        self.deferred.remove(&uri);
        let Some(doc) = self.docs.get(&uri) else {
            self.diagnosed.insert(uri.clone());
            let diagnostics = params.diagnostics.into_iter().map(|d| (None, d)).collect();
            self.host.diagnostics(Published {
                uri,
                version: None,
                diagnostics,
                received,
                sent: None,
            });
            return;
        };
        let text = match params.version {
            Some(wire) => match doc.at_wire(wire) {
                Some(text) => text,
                None => return,
            },
            None => {
                if doc
                    .current
                    .sent
                    .is_some_and(|sent| received.saturating_duration_since(sent) < AMBIGUOUS)
                {
                    self.deferred.insert(uri, (params.diagnostics, received));
                    return;
                }
                &doc.current
            }
        };
        let published = read(uri, text, params.diagnostics, received);
        self.diagnosed.insert(published.uri.clone());
        self.host.diagnostics(published);
    }

    /// When the oldest held publish may be read against the newest text.
    fn next_due(&self) -> Option<Instant> {
        self.deferred
            .keys()
            .filter_map(|uri| self.docs.get(uri)?.current.sent)
            .min()
            .map(|sent| sent + AMBIGUOUS)
    }

    /// Reads each held publish against the newest text once no change went out for
    /// [`AMBIGUOUS`] before it was due.
    fn release_deferred(&mut self) {
        let now = Instant::now();
        let due: Vec<Uri> = self
            .deferred
            .keys()
            .filter(|uri| {
                self.docs
                    .get(*uri)
                    .is_none_or(|d| d.current.sent.is_none_or(|sent| sent + AMBIGUOUS <= now))
            })
            .cloned()
            .collect();
        for uri in due {
            let (diagnostics, received) = self.deferred.remove(&uri).expect("listed above");
            if let Some(doc) = self.docs.get(&uri) {
                let published = read(uri, &doc.current, diagnostics, received);
                self.diagnosed.insert(published.uri.clone());
                self.host.diagnostics(published);
            }
        }
    }

    /// Tracks the server's progress. When one that ends in a build ends, sends every open
    /// document again under a new version, because the server dropped the edits it got
    /// while it built.
    fn progress(&mut self, running: &mut Running, params: &Value) {
        let token = params["token"].to_string();
        let value = &params["value"];
        match value["kind"].as_str() {
            Some("begin") => {
                let title = value["title"].as_str().unwrap_or_default().to_string();
                running.progress.insert(token, title);
            }
            Some("end") => {
                let Some(title) = running.progress.remove(&token) else {
                    return;
                };
                if !self.config.rebuilds.iter().any(|t| title.starts_with(t)) {
                    return;
                }
                self.shared.log(format!(
                    "{}: {title} ended; sending open documents again",
                    self.config.name
                ));
                for (uri, doc) in &mut self.docs {
                    doc.again();
                    running.send(&doc.did_change_whole(uri));
                }
            }
            _ => {}
        }
    }

    /// Applies a document event, and forwards it when a server is ready for it.
    fn document(&mut self, event: Event, running: Option<&mut Running>) {
        let mut running = running.filter(|r| r.ready);
        match event {
            Event::Open {
                uri, version, text, ..
            } if self.docs.contains_key(&uri) => {
                let changes = vec![TextChange {
                    range: None,
                    text: text.to_string(),
                }];
                self.document(
                    Event::Change {
                        uri,
                        version,
                        changes,
                        text,
                    },
                    running,
                );
            }
            Event::Open {
                uri,
                language_id,
                version,
                text,
            } => {
                let mut doc = Doc::new(language_id, version, text);
                if let Some(running) = running.as_deref_mut() {
                    running.send(&doc.did_open(&uri));
                }
                self.docs.insert(uri.clone(), doc);
                self.release(&uri, running);
            }
            Event::Change {
                uri,
                version,
                changes,
                text,
            } => {
                // Versions only grow. A change at a version the document already has was
                // folded into a later open.
                let Some(doc) = self.docs.get_mut(&uri).filter(|d| version > d.version()) else {
                    return;
                };
                let before = doc.current.rope.clone();
                doc.set(version, text);
                if let Some(running) = running.as_deref_mut() {
                    let after = &doc.current.rope;
                    let content_changes = running
                        .incremental
                        .then(|| content_changes(&before, &changes, after))
                        .flatten()
                        .unwrap_or_else(|| whole(after));
                    running.send(&doc.did_change(&uri, content_changes));
                }
                self.release(&uri, running);
            }
            Event::Close { uri } => {
                if self.docs.remove(&uri).is_some()
                    && let Some(running) = running.as_deref_mut()
                {
                    let params = DidCloseTextDocumentParams {
                        text_document: TextDocumentIdentifier { uri: uri.clone() },
                    };
                    running.send(&Message::notification("textDocument/didClose", params));
                }
                self.deferred.remove(&uri);
                self.release(&uri, running);
            }
            Event::Saved { uri } => {
                if let (Some(doc), Some(running)) = (self.docs.get(&uri), running) {
                    let params = DidSaveTextDocumentParams {
                        text_document: TextDocumentIdentifier { uri },
                        text: running.save_text.then(|| doc.current.rope.to_string()),
                    };
                    running.send(&Message::notification("textDocument/didSave", params));
                }
            }
            Event::Request { at: None, request } => match running {
                Some(running) => running.send_request(request),
                None => (request.reply)(Err(RequestError::Restarting), None),
            },
            Event::Request {
                at: Some((uri, version)),
                request,
            } => {
                self.waiting.retain(|(_, _, r)| !r.canceled());
                if self.waiting.len() == MAX_WAITING
                    && let Some((_, _, oldest)) = self.waiting.pop_front()
                {
                    (oldest.reply)(Err(RequestError::Stale), None);
                }
                self.waiting.push_back((uri.clone(), version, request));
                self.release(&uri, running);
            }
            Event::Restart | Event::Shutdown | Event::Incoming { .. } | Event::Exited { .. } => {}
        }
    }

    /// Sends the requests waiting on `uri` that its current version satisfies, and answers
    /// `Stale` to those it moved past or that wait on a closed document.
    fn release(&mut self, uri: &Uri, mut running: Option<&mut Running>) {
        let current = self.docs.get(uri).map(Doc::version);
        let waiting = std::mem::take(&mut self.waiting);
        for (waits_on, version, request) in waiting {
            if waits_on != *uri {
                self.waiting.push_back((waits_on, version, request));
                continue;
            }
            match current {
                Some(current) if current < version => {
                    self.waiting.push_back((waits_on, version, request))
                }
                Some(current) if current == version => match running.as_deref_mut() {
                    Some(running) => running.send_request(request),
                    None => (request.reply)(Err(RequestError::Restarting), None),
                },
                _ => (request.reply)(Err(RequestError::Stale), None),
            }
        }
    }
}

/// Diagnostics read against `text`.
fn read(uri: Uri, text: &Text, diagnostics: Vec<Diagnostic>, received: Instant) -> Published {
    let rope = &text.rope;
    Published {
        uri,
        version: Some(text.version),
        diagnostics: diagnostics
            .into_iter()
            .map(|d| {
                let range =
                    position::from_lsp(rope, d.range.start)..position::from_lsp(rope, d.range.end);
                (Some(range), d)
            })
            .collect(),
        received,
        sent: text.sent,
    }
}
