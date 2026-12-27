//! Starts the core, keeps it connected, and restarts it with backoff when it dies.
//!
//! One supervisor thread owns all state. Every other thread only sends it `Event`s.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufReader};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use beamarium_protocol::{Project, ToCore, ToShell, decode, read_frame, write_frame};

pub use beamarium_protocol::{NodeState, ProcInfo, ProcRow, ProcSort};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreStatus {
    Starting,
    Connected { os_pid: u32 },
    Restarting,
    Stopped,
}

impl CoreStatus {
    pub fn label(self) -> &'static str {
        match self {
            CoreStatus::Starting => "Core starting",
            CoreStatus::Connected { .. } => "Core connected",
            CoreStatus::Restarting => "Core restarting",
            CoreStatus::Stopped => "Core stopped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreUpdate {
    Status(CoreStatus),
    Workspace(Vec<Project>),
    Toolchain(Toolchain),
    /// A `node`, `proc_list`, or `proc_view` message for the runtime panel, a `snapshot`,
    /// `diff`, or `ended` message for the diagrams, or a `build` or `reload` message.
    Runtime(ToShell),
}

/// The environment to start a language server in for one project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    pub project: PathBuf,
    pub env: BTreeMap<String, String>,
    pub otp_major: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct Backoff {
    /// One delay per restart. A death after the last one stops the core for good.
    pub delays: Vec<Duration>,
    /// A core connected this long has its restart count reset when it dies.
    pub stable_after: Duration,
    /// A core that has not said hello this long after its spawn counts as crashed.
    pub hello_timeout: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Backoff {
            delays: vec![
                Duration::from_millis(500),
                Duration::from_secs(2),
                Duration::from_secs(8),
            ],
            stable_after: Duration::from_secs(30),
            // The dev core runs `mix run`, which compiles first on a fresh checkout.
            hello_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CoreCommand {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub dir: PathBuf,
    pub env: Vec<(OsString, OsString)>,
}

impl CoreCommand {
    /// Runs the core from its Mix project. `-beamarium_core` is an inert emulator flag that
    /// makes the core's BEAM findable with `pgrep -f beamarium_core`.
    pub fn dev(dir: PathBuf) -> Self {
        CoreCommand {
            program: "elixir".into(),
            args: ["--erl", "-beamarium_core", "-S", "mix", "run", "--no-halt"]
                .map(OsString::from)
                .to_vec(),
            dir,
            env: vec![
                ("MIX_ENV".into(), "dev".into()),
                ("ERL_CRASH_DUMP_SECONDS".into(), "0".into()),
            ],
        }
    }
}

impl CoreCommand {
    /// Runs the core's release, which carries its own Erlang, so starting the core needs no
    /// Elixir or Erlang on the machine. Its scratch files go in `tmp`, outside the app.
    pub fn release(dir: PathBuf, tmp: PathBuf) -> Self {
        CoreCommand {
            program: dir.join("bin/beamarium_core").into_os_string(),
            args: vec!["start".into()],
            dir,
            env: vec![
                ("RELEASE_TMP".into(), tmp.into_os_string()),
                ("ERL_CRASH_DUMP_SECONDS".into(), "0".into()),
            ],
        }
    }
}

pub struct CoreClient {
    events: Sender<Event>,
    next_request: Arc<AtomicU64>,
    socket_dir: PathBuf,
    supervisor: Mutex<Option<JoinHandle<()>>>,
}

impl CoreClient {
    pub fn start(
        command: CoreCommand,
        root: PathBuf,
        backoff: Backoff,
        on_update: impl FnMut(CoreUpdate) + Send + 'static,
    ) -> io::Result<CoreClient> {
        remove_stale_dirs();
        let socket_dir = private_dir()?;
        let socket = socket_dir.join("core.sock");
        let listener = UnixListener::bind(&socket)?;
        let (events, rx) = mpsc::channel();
        let generation = Arc::new(AtomicU64::new(0));
        let next_request = Arc::new(AtomicU64::new(1));

        let accept_events = events.clone();
        let accept_generation = generation.clone();
        thread::spawn(move || accept(listener, accept_generation, accept_events));

        let supervisor = Supervisor {
            command,
            socket,
            socket_dir: socket_dir.clone(),
            root,
            events: events.clone(),
            machine: Machine::new(backoff, Instant::now()),
            generation,
            child: None,
            conn: None,
            next_request: next_request.clone(),
            on_update: Box::new(on_update),
        };
        let handle = thread::spawn(move || supervisor.run(rx));
        Ok(CoreClient {
            events,
            next_request,
            socket_dir,
            supervisor: Mutex::new(Some(handle)),
        })
    }

    pub fn socket_dir(&self) -> &Path {
        &self.socket_dir
    }

    pub fn restart(&self) {
        let _ = self.events.send(Event::Restart);
    }

    /// Asks the core for `project`'s toolchain. The answer arrives as `CoreUpdate::Toolchain`.
    /// A core that is not connected drops the request; the next `Workspace` update after it
    /// connects is the cue to ask again.
    pub fn toolchain_env(&self, project: PathBuf) {
        let _ = self.events.send(Event::ToolchainEnv { project });
    }

    /// Sends the request `make` builds around a fresh id, and returns that id. A core that is
    /// not connected drops it, and no reply comes.
    pub fn request(&self, make: impl FnOnce(u64) -> ToCore) -> u64 {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        let _ = self.events.send(Event::Send(make(id)));
        id
    }

    /// Sends a message that has no reply.
    pub fn send(&self, message: ToCore) {
        let _ = self.events.send(Event::Send(message));
    }

    /// Kills the core and removes the socket directory. Safe to call more than once.
    pub fn shutdown(&self) {
        let _ = self.events.send(Event::Shutdown);
        if let Some(handle) = self.supervisor.lock().unwrap().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CoreClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// A fresh directory only this user can enter. `create` refuses an existing path, so a stale
/// directory left by a killed shell with a recycled pid is skipped, never reused.
fn private_dir() -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("beamarium-{}-{n}", std::process::id()));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => return result.map(|()| dir),
        }
    }
}

/// Removes `beamarium-<pid>-<n>` directories that this user's killed shells left behind.
/// Directories of live pids and of other users stay.
fn remove_stale_dirs() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    // SAFETY: geteuid(2) has no preconditions.
    let uid = unsafe { libc::geteuid() };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|n| n.strip_prefix("beamarium-"))
            .and_then(|rest| rest.split_once('-'))
            .filter(|(_, n)| n.parse::<u64>().is_ok())
            .and_then(|(pid, _)| pid.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid > 0)
        else {
            continue;
        };
        let Ok(meta) = entry.path().symlink_metadata() else {
            continue;
        };
        // SAFETY: signal 0 only checks whether the pid exists.
        let dead = unsafe { libc::kill(pid, 0) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if meta.is_dir() && meta.uid() == uid && dead {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

enum Event {
    Exited {
        generation: u64,
    },
    /// `generation` is the child generation that was current when the connection arrived.
    Hello {
        generation: u64,
        conn: u64,
        os_pid: u32,
        stream: UnixStream,
    },
    Message {
        conn: u64,
        msg: ToShell,
    },
    Closed {
        conn: u64,
    },
    Restart,
    ToolchainEnv {
        project: PathBuf,
    },
    Send(ToCore),
    Shutdown,
}

fn accept(listener: UnixListener, generation: Arc<AtomicU64>, events: Sender<Event>) {
    for (conn, stream) in (1..).zip(listener.incoming()) {
        let Ok(stream) = stream else {
            // A persistent failure such as running out of file descriptors would otherwise spin.
            thread::sleep(Duration::from_millis(100));
            continue;
        };
        let generation = generation.load(Ordering::SeqCst);
        let events = events.clone();
        thread::spawn(move || read_conn(generation, conn, stream, events));
    }
}

fn read_conn(generation: u64, conn: u64, stream: UnixStream, events: Sender<Event>) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut hello = Some(stream);
    while let Ok(Some(frame)) = read_frame(&mut reader) {
        let msg = match decode::<ToShell>(&frame) {
            Ok(msg) => msg,
            Err(e) => {
                eprintln!("beamarium: bad frame from core: {e}");
                break;
            }
        };
        if msg == ToShell::Unknown {
            eprintln!("beamarium: skipped a message type this shell does not know");
            continue;
        }
        let event = match (msg, hello.take()) {
            (ToShell::Hello { os_pid }, Some(stream)) => Event::Hello {
                generation,
                conn,
                os_pid,
                stream,
            },
            (msg, None) => Event::Message { conn, msg },
            (msg, Some(_)) => {
                eprintln!("beamarium: core spoke before hello: {msg:?}");
                break;
            }
        };
        if events.send(event).is_err() {
            return;
        }
    }
    let _ = events.send(Event::Closed { conn });
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Starting { hello_by: Instant },
    Connected { os_pid: u32, since: Instant },
    Restarting { at: Instant },
    Stopped,
}

#[derive(Debug, Clone, Copy)]
enum Input {
    Hello { os_pid: u32 },
    Exited,
    RestartPressed,
    Elapsed,
}

/// What the supervisor must do to the core process after a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    None,
    Spawn,
    Kill,
}

struct Machine {
    phase: Phase,
    failures: usize,
    backoff: Backoff,
}

impl Machine {
    fn new(backoff: Backoff, now: Instant) -> Self {
        Machine {
            phase: Phase::Starting {
                hello_by: now + backoff.hello_timeout,
            },
            failures: 0,
            backoff,
        }
    }

    fn step(&mut self, input: Input, now: Instant) -> Effect {
        match (self.phase, input) {
            (Phase::Starting { .. }, Input::Hello { os_pid }) => {
                self.phase = Phase::Connected { os_pid, since: now };
                Effect::None
            }
            (Phase::Starting { .. } | Phase::Connected { .. }, Input::Exited) => {
                self.fail(now);
                Effect::None
            }
            (Phase::Starting { hello_by }, Input::Elapsed) if now >= hello_by => {
                self.fail(now);
                Effect::Kill
            }
            (Phase::Restarting { at }, Input::Elapsed) if now >= at => {
                self.start(now);
                Effect::Spawn
            }
            (Phase::Stopped, Input::RestartPressed) => {
                self.failures = 0;
                self.start(now);
                Effect::Spawn
            }
            _ => Effect::None,
        }
    }

    fn start(&mut self, now: Instant) {
        self.phase = Phase::Starting {
            hello_by: now + self.backoff.hello_timeout,
        };
    }

    fn fail(&mut self, now: Instant) {
        if let Phase::Connected { since, .. } = self.phase
            && now.duration_since(since) >= self.backoff.stable_after
        {
            self.failures = 0;
        }
        self.phase = match self.backoff.delays.get(self.failures) {
            Some(delay) => Phase::Restarting { at: now + *delay },
            None => Phase::Stopped,
        };
        self.failures += 1;
    }

    fn awaits_hello(&self) -> bool {
        matches!(self.phase, Phase::Starting { .. })
    }

    fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Starting { hello_by } => Some(hello_by),
            Phase::Restarting { at } => Some(at),
            _ => None,
        }
    }

    fn status(&self) -> CoreStatus {
        match self.phase {
            Phase::Starting { .. } if self.failures > 0 => CoreStatus::Restarting,
            Phase::Starting { .. } => CoreStatus::Starting,
            Phase::Connected { os_pid, .. } => CoreStatus::Connected { os_pid },
            Phase::Restarting { .. } => CoreStatus::Restarting,
            Phase::Stopped => CoreStatus::Stopped,
        }
    }
}

struct Supervisor {
    command: CoreCommand,
    socket: PathBuf,
    socket_dir: PathBuf,
    root: PathBuf,
    events: Sender<Event>,
    machine: Machine,
    /// Bumped on every spawn. The accept thread reads it to tag new connections.
    generation: Arc<AtomicU64>,
    /// The current core, unreaped until `kill` or its `Exited` event, so its pid is never reused.
    child: Option<Child>,
    conn: Option<(u64, UnixStream)>,
    /// Shared with `CoreClient::request`, so every request id is unique.
    next_request: Arc<AtomicU64>,
    on_update: Box<dyn FnMut(CoreUpdate) + Send>,
}

impl Supervisor {
    fn run(mut self, rx: Receiver<Event>) {
        (self.on_update)(CoreUpdate::Status(self.machine.status()));
        self.spawn();
        loop {
            let event = match self.machine.deadline() {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => Some(Event::Shutdown),
                },
                None => Some(rx.recv().unwrap_or(Event::Shutdown)),
            };
            let input = match event {
                None => Input::Elapsed,
                Some(Event::Shutdown) => break,
                Some(event) => match self.handle(event) {
                    Some(input) => input,
                    None => continue,
                },
            };
            let before = self.machine.status();
            match self.machine.step(input, Instant::now()) {
                Effect::None => {}
                Effect::Spawn => self.spawn(),
                Effect::Kill => self.kill(),
            }
            let after = self.machine.status();
            if after != before {
                (self.on_update)(CoreUpdate::Status(after));
            }
            if matches!(after, CoreStatus::Connected { .. })
                && !matches!(before, CoreStatus::Connected { .. })
            {
                self.open_workspace();
            }
        }
        self.kill();
        let _ = std::fs::remove_dir_all(&self.socket_dir);
    }

    /// Turns an event into a lifecycle input, or handles it here when it is not one.
    fn handle(&mut self, event: Event) -> Option<Input> {
        match event {
            Event::Hello {
                generation,
                conn,
                os_pid,
                stream,
            } if self.machine.awaits_hello() && generation == self.current_generation() => {
                self.conn = Some((conn, stream));
                Some(Input::Hello { os_pid })
            }
            Event::Hello { .. } => None,
            Event::Message {
                conn,
                msg: ToShell::Workspace { projects, .. },
            } if self.is_current(conn) => {
                (self.on_update)(CoreUpdate::Workspace(projects));
                None
            }
            Event::Message {
                conn,
                msg:
                    ToShell::Toolchain {
                        project,
                        env,
                        otp_major,
                        ..
                    },
            } if self.is_current(conn) => {
                (self.on_update)(CoreUpdate::Toolchain(Toolchain {
                    project,
                    env,
                    otp_major,
                }));
                None
            }
            Event::Message {
                conn,
                msg:
                    msg @ (ToShell::Node { .. }
                    | ToShell::ProcList { .. }
                    | ToShell::ProcView { .. }
                    | ToShell::ProcActed { .. }
                    | ToShell::Evaluated { .. }
                    | ToShell::Completed { .. }
                    | ToShell::Expanded { .. }
                    | ToShell::TestOutput { .. }
                    | ToShell::Tested { .. }
                    | ToShell::Traced { .. }
                    | ToShell::TraceEvents { .. }
                    | ToShell::Snapshot { .. }
                    | ToShell::Diff { .. }
                    | ToShell::Ended { .. }
                    | ToShell::Build { .. }
                    | ToShell::Reload { .. }),
            } if self.is_current(conn) => {
                (self.on_update)(CoreUpdate::Runtime(msg));
                None
            }
            Event::Message { .. } => None,
            Event::Closed { conn } if self.is_current(conn) => {
                self.kill();
                Some(Input::Exited)
            }
            Event::Closed { .. } => None,
            Event::Exited { generation } if generation == self.current_generation() => {
                if let Some(mut child) = self.child.take() {
                    let _ = child.wait();
                }
                self.conn = None;
                Some(Input::Exited)
            }
            Event::Exited { .. } => None,
            Event::Restart => Some(Input::RestartPressed),
            Event::ToolchainEnv { project } => {
                self.request(|id| ToCore::ToolchainEnv { id, project });
                None
            }
            Event::Send(request) => {
                self.send(request);
                None
            }
            Event::Shutdown => unreachable!("run handles shutdown"),
        }
    }

    fn current_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    fn is_current(&self, conn: u64) -> bool {
        self.conn.as_ref().is_some_and(|(c, _)| *c == conn)
    }

    fn spawn(&mut self) {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let events = self.events.clone();
        let spawned = Command::new(&self.command.program)
            .args(&self.command.args)
            .current_dir(&self.command.dir)
            .envs(self.command.env.iter().map(|(k, v)| (k, v)))
            .env("BEAMARIUM_SOCKET", &self.socket)
            .stdin(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => {
                let pid = child.id();
                self.child = Some(child);
                thread::spawn(move || {
                    wait_for_exit(pid);
                    let _ = events.send(Event::Exited { generation });
                });
            }
            Err(e) => {
                eprintln!("beamarium: cannot start core: {e}");
                let _ = events.send(Event::Exited { generation });
            }
        }
    }

    /// Kills and reaps the current core, if any, and drops its connection.
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.conn = None;
    }

    fn open_workspace(&mut self) {
        let root = self.root.clone();
        self.request(|id| ToCore::OpenWorkspace { id, root });
    }

    fn request(&mut self, make: impl FnOnce(u64) -> ToCore) {
        let id = self.next_request.fetch_add(1, Ordering::Relaxed);
        self.send(make(id));
    }

    fn send(&mut self, request: ToCore) {
        let Some((_, stream)) = self.conn.as_mut() else {
            return;
        };
        if let Err(e) = write_frame(stream, &request) {
            eprintln!("beamarium: cannot send {request:?}: {e}");
        }
    }
}

/// Blocks until the child exits without reaping it. Only `Supervisor` reaps, through `Child`,
/// so the pid stays reserved until the supervisor is done with it.
fn wait_for_exit(pid: u32) {
    // SAFETY: siginfo_t is plain data, valid when zeroed.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: `info` is a valid out-pointer. WNOWAIT leaves the child unreaped.
        let r = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        if r == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hello_from_an_earlier_generation_is_ignored() {
        let (events, _rx) = mpsc::channel();
        let mut supervisor = Supervisor {
            command: CoreCommand::dev(PathBuf::new()),
            socket: PathBuf::new(),
            socket_dir: PathBuf::new(),
            root: PathBuf::new(),
            events,
            machine: Machine::new(Backoff::default(), Instant::now()),
            generation: Arc::new(AtomicU64::new(2)),
            child: None,
            conn: None,
            next_request: Arc::new(AtomicU64::new(1)),
            on_update: Box::new(|_| {}),
        };
        let hello = |generation| Event::Hello {
            generation,
            conn: generation,
            os_pid: 7,
            stream: UnixStream::pair().unwrap().0,
        };

        assert!(supervisor.handle(hello(1)).is_none());
        assert!(!supervisor.is_current(1));
        assert!(matches!(
            supervisor.handle(hello(2)),
            Some(Input::Hello { os_pid: 7 })
        ));
        assert!(supervisor.is_current(2));
    }
}
