//! Keeps one status item per language server the workspace needs. Each server kind has a
//! worker thread that runs the store's blocking calls in order; the UI only reads snapshots.
//!
//! Automatic checks ask GitHub at most once per server per launch and every 24 hours after;
//! Check now, Retry, Download, and a changed source always ask.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use beamarium_lsp::{Binary, Host, Status as LspStatus};
use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{
    Channel, CheckError, Checked, Choice, Reported, Resolved, ServerId, ServerKind, Settings,
    Source, Stage, Store, Trigger, Unavailable, Version,
};

pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// What a status item shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Checking,
    /// Another Beamarium process holds the install lock.
    Waiting,
    /// GitHub's rate limit answered; the worker asks again after `until`.
    RateLimited {
        until: SystemTime,
    },
    /// The first-download prompt is up.
    Prompt {
        version: Version,
        size: u64,
    },
    Downloading {
        version: Version,
        percent: u8,
    },
    Verifying {
        version: Version,
    },
    /// The download started and then stopped sending bytes.
    Stalled {
        version: Version,
    },
    Installed {
        version: Version,
    },
    /// A newer version is installed and is used the next time the server starts.
    UpdateReady {
        version: Version,
    },
    FailedVerification {
        version: Version,
    },
    DoesNotRun {
        version: Version,
    },
    RolledBack {
        bad: Version,
        current: Version,
    },
    /// The latest release is marked bad and nothing older is installed.
    Bad {
        version: Version,
    },
    Offline,
    NoOtp,
    Unavailable(Unavailable),
    Own {
        exe: PathBuf,
    },
    NeedsBinary,
    Failed,
}

/// A button on a status item or the prompt. The automation socket presses them by `key`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Download,
    UseMyOwn,
    Retry,
    RestartToUpdate,
    ChooseBinary,
    CheckNow,
    /// Shows the stopped server's log.
    ViewLog,
    /// Starts a stopped server again.
    Restart,
}

impl Button {
    pub const ALL: [Button; 8] = [
        Button::Download,
        Button::UseMyOwn,
        Button::Retry,
        Button::RestartToUpdate,
        Button::ChooseBinary,
        Button::CheckNow,
        Button::ViewLog,
        Button::Restart,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Button::Download => "download",
            Button::UseMyOwn => "use-my-own",
            Button::Retry => "retry",
            Button::RestartToUpdate => "restart-to-update",
            Button::ChooseBinary => "choose-binary",
            Button::CheckNow => "check-now",
            Button::ViewLog => "view-log",
            Button::Restart => "restart",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Button::Download => "Download",
            Button::UseMyOwn => "Use my own",
            Button::Retry => "Retry",
            Button::RestartToUpdate => "Restart to update",
            Button::ChooseBinary => "Choose binary",
            Button::CheckNow => "Check now",
            Button::ViewLog => "View log",
            Button::Restart => "Restart",
        }
    }

    pub fn parse(key: &str) -> Option<Button> {
        Button::ALL.into_iter().find(|b| b.key() == key)
    }
}

/// One status item: the server, and its OTP major once the core reported it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: ServerKind,
    pub id: Option<ServerId>,
    pub status: Status,
}

fn mb(bytes: u64) -> u64 {
    (bytes + 500_000) / 1_000_000
}

/// `14:05`, local time.
pub fn clock(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as libc::time_t;
    // SAFETY: an all-zero `tm` is a valid value for localtime_r to overwrite.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return "a later time".into();
    }
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

impl Item {
    /// `Expert 0.2.4` or `ELP 2026-11-30 (OTP 29)`.
    fn named(&self, version: &Version) -> String {
        match self.id {
            Some(ServerId::Elp { otp_major }) => format!("ELP {version} (OTP {otp_major})"),
            _ => format!("{} {version}", self.kind.name()),
        }
    }

    pub fn text(&self) -> String {
        let name = self.kind.name();
        match &self.status {
            Status::Checking => format!("{name} checking"),
            Status::Waiting => format!("{name} waiting for another Beamarium window"),
            Status::RateLimited { until } => {
                format!(
                    "{name} check limited by GitHub, retrying at {}",
                    clock(*until)
                )
            }
            Status::Prompt { .. } => format!("{name} not installed"),
            Status::Downloading { version, percent } => {
                format!("Downloading {} ({percent}%)", self.named(version))
            }
            Status::Verifying { version } => format!("Verifying {}", self.named(version)),
            Status::Stalled { version } => format!("{} download stalled", self.named(version)),
            Status::Installed { version } => format!("{} installed", self.named(version)),
            Status::UpdateReady { version } => format!("{} ready", self.named(version)),
            Status::FailedVerification { version } => {
                format!("{} failed verification", self.named(version))
            }
            Status::DoesNotRun { version } => format!("{} does not run", self.named(version)),
            Status::RolledBack { bad, current } => {
                format!("{name} {bad} failed, back on {current}")
            }
            Status::Bad { version } => format!("{name} {version} failed"),
            Status::Offline => format!("{name} unavailable, offline"),
            Status::NoOtp => format!("{name} needs an Erlang/OTP install"),
            Status::Unavailable(reason) => match reason {
                Unavailable::NoBuild {
                    otp_major,
                    oldest: Some(oldest),
                } if otp_major < oldest => format!("{name} needs OTP {oldest} or newer"),
                Unavailable::NoBuild { otp_major, .. } => {
                    format!("{name} has no build for OTP {otp_major}")
                }
                Unavailable::UnsupportedPlatform => format!("{name} has no build for this machine"),
                Unavailable::NotFound(path) => format!("{name} not found at {}", path.display()),
                Unavailable::NoSuchVersion(v) => format!("{name} {v} not found on GitHub"),
                Unavailable::Offline => format!("{name} unavailable, offline"),
                Unavailable::NotInstalled => format!("{name} not installed"),
            },
            Status::Own { exe } => format!("{name} from {}", exe.display()),
            Status::NeedsBinary => format!("{name} binary not chosen"),
            Status::Failed => format!("{name} install failed"),
        }
    }

    pub fn buttons(&self) -> &'static [Button] {
        match &self.status {
            Status::UpdateReady { .. } => &[Button::RestartToUpdate],
            Status::Offline | Status::Stalled { .. } | Status::Failed => &[Button::Retry],
            // A "Use my own" answer, or a chosen binary that is gone, can still be undone
            // here, so turning down the first download is never final.
            Status::NeedsBinary | Status::Unavailable(Unavailable::NotFound(_)) => {
                &[Button::Download, Button::ChooseBinary]
            }
            Status::NoOtp | Status::Bad { .. } | Status::Unavailable(_) => &[Button::ChooseBinary],
            _ => &[],
        }
    }

    /// Whether a binary is in place to run.
    pub fn usable(&self) -> bool {
        matches!(
            self.status,
            Status::Installed { .. }
                | Status::UpdateReady { .. }
                | Status::RolledBack { .. }
                | Status::Own { .. }
        )
    }

    /// Whether the item names a binary other than `binary`, such as after a rollback or a
    /// newly chosen path, so a stopped server should start again. Reads no files.
    pub fn replaces(&self, binary: &Binary) -> bool {
        match &self.status {
            Status::Installed { version }
            | Status::UpdateReady { version }
            | Status::RolledBack {
                current: version, ..
            } => binary.version.as_ref() != Some(version),
            Status::Own { exe } => binary.version.is_some() || binary.exe != *exe,
            _ => false,
        }
    }

    /// The text and buttons with the running server's status folded in. An install's news,
    /// an update ready or a rollback, stays until the server stops.
    pub fn shown(&self, lsp: Option<&LspStatus>) -> (String, &'static [Button]) {
        let plain = matches!(self.status, Status::Installed { .. } | Status::Own { .. });
        match lsp {
            Some(status @ LspStatus::Failed { .. }) if self.usable() => (
                status.text(self.kind.name()),
                &[Button::ViewLog, Button::Restart],
            ),
            Some(status @ LspStatus::Restarting(_)) if self.usable() => {
                (status.text(self.kind.name()), &[])
            }
            Some(status) if plain => (status.text(self.kind.name()), &[]),
            _ => (self.text(), self.buttons()),
        }
    }

    /// The first-download prompt, while it is up.
    pub fn prompt(&self) -> Option<String> {
        let Status::Prompt { version, size } = &self.status else {
            return None;
        };
        let what = match self.id {
            Some(ServerId::Elp { otp_major }) => format!("ELP {version} for OTP {otp_major}"),
            _ => format!("{} {version}", self.kind.name()),
        };
        Some(format!(
            "Download {what} ({} MB) from github.com/{}? Beamarium keeps it updated.",
            mb(*size),
            self.kind.repo()
        ))
    }
}

/// Connects one `LspClient` to the server store and the UI.
pub struct ServerHost {
    pub kind: ServerKind,
    pub servers: Arc<Servers>,
    /// Wakes the UI after the client's status changes.
    pub changed: Box<dyn Fn() + Send>,
}

impl Host for ServerHost {
    fn binary(&self) -> Result<Binary, String> {
        let resolved = self
            .servers
            .resolve(self.kind)
            .ok_or_else(|| format!("no {} binary chosen", self.kind.name()))?;
        Binary::from_resolved(resolved)
    }

    fn status(&self, _: &LspStatus) {
        (self.changed)();
    }

    /// The user's own binary has nothing to roll back to; the item shows the stopped server.
    fn report_failed(&self, binary: &Binary) {
        if let Some(version) = &binary.version {
            self.servers.report_failed(self.kind, version.clone());
        }
    }
}

/// One row of the Servers section in Settings.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsRow {
    pub kind: ServerKind,
    pub source: Option<SourceSetting>,
    pub channel: Channel,
    pub in_use: Option<InUse>,
}

/// What a Settings row's server runs.
#[derive(Debug, Clone, PartialEq)]
pub enum InUse {
    /// An installed version, from a managed or pinned source.
    Version(Version),
    /// The user's own binary, from a `path:` source.
    Path(PathBuf),
}

impl SettingsRow {
    pub fn version(&self) -> Option<&Version> {
        match &self.in_use {
            Some(InUse::Version(v)) => Some(v),
            _ => None,
        }
    }

    /// The row's heading beside the server's name. The path itself shows in the path row.
    pub fn in_use_text(&self) -> String {
        match (&self.in_use, &self.source) {
            (Some(InUse::Version(v)), _) => v.to_string(),
            (Some(InUse::Path(_)), _) => "path in use".into(),
            (None, Some(SourceSetting::Path(_))) => "path not usable".into(),
            (None, _) => "not installed".into(),
        }
    }
}

enum Cmd {
    /// Show what is on disk, then check unless this launch already did.
    Open,
    /// Check now, Retry, Download, or a changed source: always asks.
    Check,
    /// The rate limit lifted: ask again.
    Recheck,
    /// The running server would restart here; for now the item just picks up `current`.
    Restart,
    ReportFailed(Version),
}

type MakeStore = Box<dyn FnOnce() -> Option<Store> + Send>;
type Outcome = Result<Checked, CheckError>;

enum Claim {
    Mine,
    Running,
    Done(Outcome),
}

struct Shared {
    /// Built on first use, off the UI thread: the HTTP client loads TLS roots.
    store: OnceLock<Option<Store>>,
    make_store: Mutex<Option<MakeStore>>,
    settings: Mutex<Settings>,
    shown: Mutex<BTreeMap<ServerKind, Item>>,
    /// This launch's automatic check per server: `None` while it runs, then its outcome.
    checks: Mutex<HashMap<ServerId, Option<Outcome>>>,
    checked: Condvar,
    notify: Box<dyn Fn() + Send + Sync>,
}

fn stage_status(stage: Stage) -> Status {
    match stage {
        Stage::Waiting => Status::Waiting,
        Stage::Downloading { version, fraction } => Status::Downloading {
            version,
            percent: (fraction * 100.0) as u8,
        },
        Stage::Verifying { version } => Status::Verifying { version },
    }
}

impl Shared {
    fn store(&self) -> Option<&Store> {
        self.store
            .get_or_init(|| {
                let make = self.make_store.lock().unwrap().take();
                make.and_then(|make| make())
            })
            .as_ref()
    }

    fn claim(&self, id: ServerId) -> Claim {
        let mut checks = self.checks.lock().unwrap();
        match checks.get(&id) {
            None => {
                checks.insert(id, None);
                Claim::Mine
            }
            Some(None) => Claim::Running,
            Some(Some(outcome)) => Claim::Done(outcome.clone()),
        }
    }

    fn finish(&self, id: ServerId, outcome: &Outcome) {
        self.checks
            .lock()
            .unwrap()
            .insert(id, Some(outcome.clone()));
        self.checked.notify_all();
    }

    /// The outcome of the check another thread runs for `id`, or `None` if it was forgotten.
    fn wait(&self, id: ServerId) -> Option<Outcome> {
        let mut checks = self.checks.lock().unwrap();
        loop {
            match checks.get(&id) {
                Some(Some(outcome)) => return Some(outcome.clone()),
                Some(None) => checks = self.checked.wait(checks).unwrap(),
                None => return None,
            }
        }
    }

    /// Checks every managed server that has an install, whether or not this workspace needs
    /// it, so updates download in the background at start. A server whose check already ran
    /// or runs is skipped.
    fn check_installed(&self) {
        let Some(store) = self.store() else { return };
        for kind in ServerKind::ALL {
            let Choice::Use(source @ Source::Managed { .. }) =
                self.settings.lock().unwrap().choice(kind)
            else {
                continue;
            };
            for id in store.installed(kind) {
                if !matches!(self.claim(id), Claim::Mine) {
                    continue;
                }
                let outcome = store.check_updates(id, &source, &mut |stage| {
                    if self.item(kind).and_then(|item| item.id) == Some(id) {
                        self.set(kind, stage_status(stage));
                    }
                });
                if let Err(e) = &outcome {
                    eprintln!("beamarium: {id} update check failed: {e}");
                }
                self.finish(id, &outcome);
            }
        }
    }

    fn save(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.settings.lock().unwrap();
        change(&mut settings);
        if let Err(e) = settings.save() {
            eprintln!("beamarium: cannot save {}: {e}", settings.path().display());
        }
        drop(settings);
        (self.notify)();
    }

    fn set(&self, kind: ServerKind, status: Status) {
        if let Some(item) = self.shown.lock().unwrap().get_mut(&kind) {
            if item.status == status {
                return;
            }
            item.status = status;
        }
        (self.notify)();
    }

    fn item(&self, kind: ServerKind) -> Option<Item> {
        self.shown.lock().unwrap().get(&kind).cloned()
    }
}

pub struct Servers {
    shared: Arc<Shared>,
    workers: Mutex<BTreeMap<ServerKind, Sender<Cmd>>>,
}

impl Servers {
    /// `make_store` gives `None` on a platform neither server builds for. `notify` runs on
    /// worker threads after any item changes.
    pub fn new(
        make_store: impl FnOnce() -> Option<Store> + Send + 'static,
        settings: Settings,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Servers> {
        let servers = Arc::new(Servers {
            shared: Arc::new(Shared {
                store: OnceLock::new(),
                make_store: Mutex::new(Some(Box::new(make_store))),
                settings: Mutex::new(settings),
                shown: Mutex::default(),
                checks: Mutex::default(),
                checked: Condvar::new(),
                notify: Box::new(notify),
            }),
            workers: Mutex::default(),
        });
        let weak = Arc::downgrade(&servers);
        thread::spawn(move || {
            if let Some(servers) = weak.upgrade() {
                servers.shared.check_installed();
            }
            loop {
                thread::sleep(CHECK_EVERY);
                let Some(servers) = weak.upgrade() else {
                    return;
                };
                servers.shared.checks.lock().unwrap().clear();
                for kind in ServerKind::ALL {
                    servers.send(kind, Cmd::Open);
                }
                servers.shared.check_installed();
            }
        });
        servers
    }

    /// Starts the item for a server the workspace needs. ELP passes the project's OTP major,
    /// `None` when the core found no `erl`. Asking again for the same server does nothing.
    pub fn need(&self, kind: ServerKind, otp_major: Option<u8>) {
        let id = match kind {
            ServerKind::Expert => Some(ServerId::Expert),
            ServerKind::Elp => otp_major.map(|otp_major| ServerId::Elp { otp_major }),
        };
        {
            let mut items = self.shared.shown.lock().unwrap();
            if items.get(&kind).is_some_and(|item| item.id == id) {
                return;
            }
            items.insert(
                kind,
                Item {
                    kind,
                    id,
                    status: Status::Checking,
                },
            );
        }
        (self.shared.notify)();
        let mut workers = self.workers.lock().unwrap();
        let worker = workers.entry(kind).or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let shared = self.shared.clone();
            thread::spawn(move || Worker::new(kind, shared).run(rx));
            tx
        });
        let _ = worker.send(Cmd::Open);
    }

    pub fn items(&self) -> Vec<Item> {
        self.shared
            .shown
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    pub fn press(&self, kind: ServerKind, button: Button) {
        match button {
            Button::Download => self.set_source(kind, SourceSetting::Managed),
            Button::UseMyOwn => self.set_source(kind, SourceSetting::Path(None)),
            Button::Retry | Button::CheckNow => self.send(kind, Cmd::Check),
            Button::RestartToUpdate => self.send(kind, Cmd::Restart),
            // The view opens a file picker and calls `set_source` with the answer; the
            // workspace owns the running servers.
            Button::ChooseBinary | Button::ViewLog | Button::Restart => {}
        }
    }

    pub fn set_source(&self, kind: ServerKind, source: SourceSetting) {
        self.shared.save(|s| s.set_source(kind, source));
        self.send(kind, Cmd::Check);
    }

    pub fn set_channel(&self, kind: ServerKind, channel: Channel) {
        self.shared.save(|s| s.set_channel(kind, channel));
        self.send(kind, Cmd::Check);
    }

    /// Reports that the server failed running `version`. Returns at once: the store call
    /// waits on the install lock, so it runs on the server's worker thread, never on the
    /// caller's. The item shows the rollback; a pinned version stays, and the item shows the
    /// stopped server.
    pub fn report_failed(&self, kind: ServerKind, version: Version) {
        self.send(kind, Cmd::ReportFailed(version));
    }

    /// The binary the item's server runs under the saved source, or `None` before the
    /// workspace needs it or a source is chosen. The first call builds the store, so call it
    /// off the UI thread or once the item is usable.
    pub fn resolve(&self, kind: ServerKind) -> Option<Resolved> {
        let id = self.shared.item(kind)?.id?;
        let Choice::Use(source) = self.shared.settings.lock().unwrap().choice(kind) else {
            return None;
        };
        Some(self.shared.store()?.resolve(id, &source))
    }

    pub fn settings_rows(&self) -> Vec<SettingsRow> {
        let settings = self.shared.settings.lock().unwrap();
        ServerKind::ALL
            .into_iter()
            .map(|kind| {
                let id = self.shared.item(kind).and_then(|item| item.id);
                // A path needs no store or project, so it shows even where nothing runs it.
                let in_use = match (
                    self.shared.store.get().and_then(Option::as_ref),
                    id,
                    settings.choice(kind),
                ) {
                    (_, _, Choice::Use(Source::Path(exe))) => {
                        beamarium_servers::install::is_executable(&exe).then_some(InUse::Path(exe))
                    }
                    (Some(store), Some(id), Choice::Use(source)) => {
                        match store.resolve(id, &source) {
                            Resolved::Ready { version, .. } => Some(InUse::Version(version)),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                SettingsRow {
                    kind,
                    source: settings.source(kind).cloned(),
                    channel: settings.channel(kind),
                    in_use,
                }
            })
            .collect()
    }

    fn send(&self, kind: ServerKind, cmd: Cmd) {
        if let Some(tx) = self.workers.lock().unwrap().get(&kind) {
            let _ = tx.send(cmd);
        }
    }
}

struct Worker {
    kind: ServerKind,
    shared: Arc<Shared>,
    /// The version the running server uses. A newer `current` shows as ready to restart.
    in_use: Option<Version>,
    /// When to ask again after GitHub's rate limit.
    retry_at: Option<SystemTime>,
}

impl Worker {
    fn new(kind: ServerKind, shared: Arc<Shared>) -> Worker {
        Worker {
            kind,
            shared,
            in_use: None,
            retry_at: None,
        }
    }

    fn next(&mut self, rx: &Receiver<Cmd>) -> Option<Cmd> {
        let Some(at) = self.retry_at else {
            return rx.recv().ok();
        };
        // A second past the reset, so the store's own gate has lifted too.
        let wait = at
            .duration_since(SystemTime::now())
            .unwrap_or_default()
            .saturating_add(Duration::from_secs(1));
        match rx.recv_timeout(wait) {
            Ok(cmd) => Some(cmd),
            Err(RecvTimeoutError::Timeout) => Some(Cmd::Recheck),
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        while let Some(cmd) = self.next(&rx) {
            self.retry_at = None;
            let Some(item) = self.shared.item(self.kind) else {
                continue;
            };
            let shared = self.shared.clone();
            let (Some(store), Some(id)) = (shared.store(), item.id) else {
                self.set(match shared.store() {
                    None => Status::Unavailable(Unavailable::UnsupportedPlatform),
                    Some(_) => Status::NoOtp,
                });
                continue;
            };
            match cmd {
                Cmd::Open => self.open(store, id),
                Cmd::Check => self.check(store, id, Trigger::Explicit),
                Cmd::Recheck => self.check(store, id, Trigger::Automatic),
                Cmd::Restart => {
                    self.in_use = None;
                    self.open(store, id);
                }
                Cmd::ReportFailed(version) => self.report_failed(store, id, version),
            }
        }
    }

    fn set(&mut self, status: Status) {
        if let Status::RateLimited { until } = &status {
            self.retry_at = Some(*until);
        }
        self.shared.set(self.kind, status);
    }

    fn choice(&self) -> Choice {
        self.shared.settings.lock().unwrap().choice(self.kind)
    }

    /// Whether a managed install of this kind is on disk, for any OTP major. It was a
    /// Download answer, so the prompt does not ask again.
    fn installed_managed(&self, store: &Store) -> bool {
        let channel = self.shared.settings.lock().unwrap().channel(self.kind);
        store.installed(self.kind).into_iter().any(|id| {
            matches!(
                store.resolve(id, &Source::Managed { channel }),
                Resolved::Ready { .. }
            )
        })
    }

    fn open(&mut self, store: &Store, id: ServerId) {
        match self.choice() {
            Choice::Ask if self.installed_managed(store) => {
                self.shared
                    .save(|s| s.set_source(self.kind, SourceSetting::Managed));
                self.open(store, id);
            }
            Choice::Ask => {
                self.set(Status::Checking);
                let channel = self.shared.settings.lock().unwrap().channel(self.kind);
                let status = match store.offer(id, channel) {
                    Ok(Ok(offer)) => Status::Prompt {
                        version: offer.version,
                        size: offer.size,
                    },
                    Ok(Err(reason)) => Status::Unavailable(reason),
                    Err(CheckError::RateLimited { until }) => Status::RateLimited { until },
                    Err(e) => {
                        eprintln!("beamarium: {id} release check failed: {e}");
                        Status::Offline
                    }
                };
                self.set(status);
            }
            Choice::NeedsBinary => self.set(Status::NeedsBinary),
            Choice::Use(source) => {
                let status = self.resolved(store, id, &source);
                self.set(status.unwrap_or(Status::Checking));
                if matches!(source, Source::Path(_)) {
                    return;
                }
                let outcome = match self.shared.claim(id) {
                    Claim::Mine => return self.check(store, id, Trigger::Automatic),
                    Claim::Running => match self.shared.wait(id) {
                        Some(outcome) => outcome,
                        None => return self.check(store, id, Trigger::Automatic),
                    },
                    Claim::Done(outcome) => outcome,
                };
                self.show(store, id, &source, Trigger::Automatic, outcome);
            }
        }
    }

    /// The item for what is on disk, or `None` when nothing is installed yet.
    fn resolved(&mut self, store: &Store, id: ServerId, source: &Source) -> Option<Status> {
        match store.resolve(id, source) {
            Resolved::Ready { version, .. } => {
                self.in_use.get_or_insert(version.clone());
                Some(self.current_status(version))
            }
            Resolved::Own { exe } => Some(Status::Own { exe }),
            Resolved::Unavailable {
                reason: reason @ Unavailable::NotFound(_),
            } => Some(Status::Unavailable(reason)),
            Resolved::Unavailable { .. } | Resolved::Installing { .. } => None,
        }
    }

    fn current_status(&self, current: Version) -> Status {
        match &self.in_use {
            Some(in_use) if *in_use != current => Status::UpdateReady { version: current },
            _ => Status::Installed { version: current },
        }
    }

    /// Runs the store's check and records it as this launch's check of `id`.
    fn check(&mut self, store: &Store, id: ServerId, trigger: Trigger) {
        let Choice::Use(source) = self.choice() else {
            return self.open(store, id);
        };
        let mut shown = None;
        let outcome = store.check(id, &source, trigger, &mut |stage| {
            let status = stage_status(stage);
            if shown.as_ref() != Some(&status) {
                shown = Some(status.clone());
                self.shared.set(self.kind, status);
            }
        });
        if !matches!(source, Source::Path(_)) {
            self.shared.finish(id, &outcome);
        }
        self.show(store, id, &source, trigger, outcome);
    }

    /// Only news changes the item: a new version, a rollback, or a failed install. A failed
    /// automatic check is logged and shown only when nothing is installed.
    fn show(
        &mut self,
        store: &Store,
        id: ServerId,
        source: &Source,
        trigger: Trigger,
        outcome: Outcome,
    ) {
        let status = match outcome {
            Ok(Checked::UpToDate { current }) => self.current_status(current),
            Ok(Checked::Installed { version, .. }) => {
                self.in_use.get_or_insert(version.clone());
                self.current_status(version)
            }
            Ok(Checked::LatestIsBad { latest, current }) => match current {
                Some(current) => Status::RolledBack {
                    bad: latest,
                    current,
                },
                None => Status::Bad { version: latest },
            },
            Ok(Checked::Fixed) => match self.resolved(store, id, source) {
                Some(status) => status,
                None => return,
            },
            Ok(Checked::Unavailable(reason)) => Status::Unavailable(reason),
            Err(CheckError::Offline(e)) => {
                eprintln!("beamarium: {id} update check failed: {e}");
                self.resolved(store, id, source).unwrap_or(Status::Offline)
            }
            Err(CheckError::Stalled { version, reason }) => {
                eprintln!("beamarium: {id} {version} download stalled: {reason}");
                match (trigger, self.resolved(store, id, source)) {
                    (Trigger::Automatic, Some(status)) => status,
                    _ => Status::Stalled { version },
                }
            }
            Err(CheckError::RateLimited { until }) => {
                eprintln!("beamarium: {id} update check rate limited by GitHub");
                match (trigger, self.resolved(store, id, source)) {
                    (Trigger::Automatic, Some(status)) => status,
                    _ => Status::RateLimited { until },
                }
            }
            Err(CheckError::Verification { version, reason }) => {
                eprintln!("beamarium: {id} {version} failed verification: {reason}");
                Status::FailedVerification { version }
            }
            Err(CheckError::Broken { version, reason }) => {
                eprintln!("beamarium: {id} {version} does not run: {reason}");
                Status::DoesNotRun { version }
            }
            Err(CheckError::Local(e)) => {
                eprintln!("beamarium: {id} install failed: {e}");
                Status::Failed
            }
        };
        self.set(status);
    }

    fn report_failed(&mut self, store: &Store, id: ServerId, version: Version) {
        let Choice::Use(source) = self.choice() else {
            return;
        };
        let status = match store.report_failed(id, &source, &version) {
            Ok(Reported::RolledBack {
                current: Some(current),
            }) => {
                self.in_use = Some(current.clone());
                Status::RolledBack {
                    bad: version,
                    current,
                }
            }
            Ok(Reported::RolledBack { current: None }) => Status::Bad { version },
            Ok(Reported::Kept) => return,
            Err(e) => {
                eprintln!("beamarium: cannot record that {id} {version} failed: {e}");
                Status::Failed
            }
        };
        self.set(status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    fn item(id: ServerId, status: Status) -> Item {
        Item {
            kind: id.kind(),
            id: Some(id),
            status,
        }
    }

    #[test]
    fn item_texts_match_the_design() {
        let elp = ServerId::Elp { otp_major: 29 };
        let cases = [
            (
                item(
                    ServerId::Expert,
                    Status::Installed {
                        version: v("0.2.4"),
                    },
                ),
                "Expert 0.2.4 installed",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::UpdateReady {
                        version: v("0.2.5"),
                    },
                ),
                "Expert 0.2.5 ready",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::FailedVerification {
                        version: v("0.2.6"),
                    },
                ),
                "Expert 0.2.6 failed verification",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::RolledBack {
                        bad: v("0.2.5"),
                        current: v("0.2.4"),
                    },
                ),
                "Expert 0.2.5 failed, back on 0.2.4",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::Stalled {
                        version: v("0.2.4"),
                    },
                ),
                "Expert 0.2.4 download stalled",
            ),
            (
                item(ServerId::Expert, Status::Offline),
                "Expert unavailable, offline",
            ),
            (
                item(
                    elp,
                    Status::Installed {
                        version: v("2026-11-30"),
                    },
                ),
                "ELP 2026-11-30 (OTP 29) installed",
            ),
            (
                item(
                    ServerId::Elp { otp_major: 26 },
                    Status::Unavailable(Unavailable::NoBuild {
                        otp_major: 26,
                        oldest: Some(27),
                    }),
                ),
                "ELP needs OTP 27 or newer",
            ),
            (
                item(
                    ServerId::Expert,
                    Status::Unavailable(Unavailable::NotFound("/nonexistent/expert".into())),
                ),
                "Expert not found at /nonexistent/expert",
            ),
        ];
        for (item, text) in cases {
            assert_eq!(item.text(), text);
        }
    }

    #[test]
    fn waiting_and_rate_limit_items_say_what_is_happening() {
        assert_eq!(
            item(ServerId::Expert, Status::Waiting).text(),
            "Expert waiting for another Beamarium window"
        );
        let until = SystemTime::now() + Duration::from_secs(600);
        let text = item(ServerId::Expert, Status::RateLimited { until }).text();
        assert_eq!(
            text,
            format!(
                "Expert check limited by GitHub, retrying at {}",
                clock(until)
            )
        );
        let hhmm = clock(until);
        assert!(
            hhmm.len() == 5 && hhmm.as_bytes()[2] == b':',
            "{hhmm} is a clock time"
        );
    }

    #[test]
    fn the_clock_shows_the_minute() {
        let minute = UNIX_EPOCH + Duration::from_secs(1_800_000_000 / 60 * 60);
        assert_eq!(clock(minute), clock(minute + Duration::from_secs(59)));
        assert_ne!(clock(minute), clock(minute - Duration::from_secs(1)));
    }

    #[test]
    fn the_elp_prompt_names_the_otp_build() {
        let prompt = item(
            ServerId::Elp { otp_major: 29 },
            Status::Prompt {
                version: v("2026-11-30"),
                size: 18_000_000,
            },
        )
        .prompt();
        assert_eq!(
            prompt.as_deref(),
            Some(
                "Download ELP 2026-11-30 for OTP 29 (18 MB) from \
                 github.com/WhatsApp/erlang-language-platform? Beamarium keeps it updated."
            )
        );
    }

    #[test]
    fn buttons_follow_the_status() {
        let buttons = |status| item(ServerId::Expert, status).buttons();
        assert_eq!(
            buttons(Status::UpdateReady {
                version: v("0.2.5")
            }),
            [Button::RestartToUpdate]
        );
        assert_eq!(buttons(Status::Offline), [Button::Retry]);
        assert_eq!(
            buttons(Status::Stalled {
                version: v("0.2.4")
            }),
            [Button::Retry]
        );
        assert_eq!(
            buttons(Status::Unavailable(Unavailable::NoBuild {
                otp_major: 26,
                oldest: Some(27)
            })),
            [Button::ChooseBinary]
        );
        assert!(
            buttons(Status::Installed {
                version: v("0.2.4")
            })
            .is_empty()
        );
        // Turning down the first download leaves a way back to it.
        assert_eq!(
            buttons(Status::NeedsBinary),
            [Button::Download, Button::ChooseBinary]
        );
        assert_eq!(
            buttons(Status::Unavailable(Unavailable::NotFound(
                "/gone/elp".into()
            ))),
            [Button::Download, Button::ChooseBinary]
        );
    }

    #[test]
    fn the_running_server_shows_through_a_plain_install() {
        let installed = item(
            ServerId::Expert,
            Status::Installed {
                version: v("0.2.4"),
            },
        );
        let failed = LspStatus::Failed {
            reason: "exited 6 times in 180 s".into(),
            log_tail: vec![],
        };
        let cases: [(&Item, Option<&LspStatus>, &str, &[Button]); 6] = [
            (
                &installed,
                Some(&LspStatus::Starting),
                "Expert starting",
                &[],
            ),
            (&installed, Some(&LspStatus::Ready), "Expert ready", &[]),
            (
                &installed,
                Some(&LspStatus::Restarting(1)),
                "Expert restarting (1)",
                &[],
            ),
            (
                &installed,
                Some(&failed),
                "Expert stopped",
                &[Button::ViewLog, Button::Restart],
            ),
            (&installed, None, "Expert 0.2.4 installed", &[]),
            (
                &item(
                    ServerId::Expert,
                    Status::UpdateReady {
                        version: v("0.2.5"),
                    },
                ),
                Some(&LspStatus::Ready),
                "Expert 0.2.5 ready",
                &[Button::RestartToUpdate],
            ),
        ];
        for (item, lsp, text, buttons) in cases {
            assert_eq!(item.shown(lsp), (text.to_string(), buttons), "{lsp:?}");
        }
    }

    #[test]
    fn a_stopped_server_offers_restart_for_every_runnable_source() {
        let failed = LspStatus::Failed {
            reason: "exited 6 times in 180 s".into(),
            log_tail: vec![],
        };
        let own = item(
            ServerId::Expert,
            Status::Own {
                exe: "/opt/expert".into(),
            },
        );
        let rolled_back = item(
            ServerId::Expert,
            Status::RolledBack {
                bad: v("0.2.5"),
                current: v("0.2.4"),
            },
        );
        for item in [&own, &rolled_back] {
            assert_eq!(
                item.shown(Some(&failed)),
                (
                    "Expert stopped".to_string(),
                    &[Button::ViewLog, Button::Restart][..]
                ),
                "{item:?}"
            );
        }
        assert_eq!(
            own.shown(Some(&LspStatus::Ready)),
            ("Expert ready".to_string(), &[][..])
        );
        assert_eq!(
            rolled_back.shown(Some(&LspStatus::Ready)).0,
            "Expert 0.2.5 failed, back on 0.2.4",
            "the rollback's news stays while the older version runs"
        );
    }

    #[test]
    fn a_rollback_or_a_new_path_replaces_the_stopped_binary() {
        let managed = |version: &str| Binary {
            exe: format!("/servers/expert/{version}/expert").into(),
            version: Some(v(version)),
        };
        let own = |exe: &str| Binary {
            exe: exe.into(),
            version: None,
        };
        let rolled_back = item(
            ServerId::Expert,
            Status::RolledBack {
                bad: v("0.2.5"),
                current: v("0.2.4"),
            },
        );
        assert!(rolled_back.replaces(&managed("0.2.5")));
        assert!(!rolled_back.replaces(&managed("0.2.4")));
        let path = item(
            ServerId::Expert,
            Status::Own {
                exe: "/opt/expert".into(),
            },
        );
        assert!(!path.replaces(&own("/opt/expert")));
        assert!(path.replaces(&own("/opt/other")));
        assert!(path.replaces(&managed("0.2.4")));
        let bad = item(
            ServerId::Expert,
            Status::Bad {
                version: v("0.2.4"),
            },
        );
        assert!(!bad.replaces(&managed("0.2.4")), "nothing else to run");
    }

    #[test]
    fn the_prompt_names_version_size_and_repo() {
        let prompt = item(
            ServerId::Expert,
            Status::Prompt {
                version: v("0.2.4"),
                size: 42_744_472,
            },
        )
        .prompt();
        assert_eq!(
            prompt.as_deref(),
            Some(
                "Download Expert 0.2.4 (43 MB) from github.com/expert-lsp/expert? \
                 Beamarium keeps it updated."
            )
        );
    }
}
