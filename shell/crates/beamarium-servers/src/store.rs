//! `resolve`, `check_updates`, and `report_failed`: the store's whole public behavior.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::github::{Pick, Platform, Release, Releases, parse_release};
use crate::http::{Fetched, Http, HttpError};
use crate::install::{self, Download, InstallError, Layout, Stage};
use crate::state::{
    self, Channel, Etag, RejectReason, Rejected, Resolved, ServerId, ServerKind, ServerState,
    Source, Unavailable, Version, write_atomically,
};

/// Where the store remembers GitHub's rate limit, so no process asks again before it lifts.
const RATE_LIMIT_FILE: &str = "rate-limit.json";

pub struct Store {
    layout: Layout,
    releases: Releases,
    platform: Platform,
    http: Box<dyn Http>,
    /// Installs running in this process, for `resolve`.
    installing: Mutex<HashMap<ServerId, (Version, f32)>>,
    /// Serializes this process's writes of the rate-limit file.
    rate_limit: Mutex<()>,
}

#[derive(Serialize, Deserialize)]
struct RateLimit {
    until_unix_ms: u64,
}

/// Why a check runs. Only an explicit one retries a release that failed before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// At start, every 24 hours, or when a workspace needs the server.
    Automatic,
    /// The user pressed Check now, Retry, or Download.
    Explicit,
}

/// What `report_failed` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reported {
    /// The version is marked bad and deleted, and `current` is what runs now.
    RolledBack { current: Option<Version> },
    /// A pinned or path source, or a managed version with nothing to roll back to: nothing
    /// is marked bad, deleted, or downloaded again.
    Kept,
}

/// What a check did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// A 304, or the latest release is already current.
    UpToDate {
        current: Version,
    },
    /// A new version is current. `previous` is the one it replaced.
    Installed {
        version: Version,
        previous: Option<Version>,
    },
    /// The latest release is marked bad, so nothing was downloaded.
    LatestIsBad {
        latest: Version,
        current: Option<Version>,
    },
    /// A pinned version already installed, or a path source. Nothing was fetched.
    Fixed,
    Unavailable(Unavailable),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    /// The release server or the download did not answer. Logged, never shown, unless
    /// nothing is installed.
    Offline(String),
    /// The download started and then stopped sending bytes.
    Stalled {
        version: Version,
        reason: String,
    },
    /// GitHub's rate limit. Nothing is asked again before `until`.
    RateLimited {
        until: SystemTime,
    },
    Verification {
        version: Version,
        reason: String,
    },
    Broken {
        version: Version,
        reason: String,
    },
    Local(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CheckError::Offline(e) => write!(f, "offline: {e}"),
            CheckError::Stalled { version, reason } => {
                write!(f, "{version} download stalled: {reason}")
            }
            CheckError::RateLimited { until } => {
                write!(f, "{}", HttpError::RateLimited { until: *until })
            }
            CheckError::Verification { version, reason } => {
                write!(f, "{version} failed verification: {reason}")
            }
            CheckError::Broken { version, reason } => write!(f, "{version} does not run: {reason}"),
            CheckError::Local(e) => write!(f, "{e}"),
        }
    }
}

fn local(e: io::Error) -> CheckError {
    CheckError::Local(e.to_string())
}

/// The latest release's version and download size, for the first-download prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: Version,
    pub size: u64,
}

impl Store {
    pub fn new(
        servers_dir: PathBuf,
        releases: Releases,
        platform: Platform,
        http: Box<dyn Http>,
    ) -> Store {
        Store {
            layout: Layout { root: servers_dir },
            releases,
            platform,
            http,
            installing: Mutex::default(),
            rate_limit: Mutex::default(),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Every build of `kind` with a `state.json`: Expert, or ELP per OTP major.
    pub fn installed(&self, kind: ServerKind) -> Vec<ServerId> {
        let dir = self.layout.root.join(kind.key());
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut ids: Vec<ServerId> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                match kind {
                    ServerKind::Expert => (name == "state.json").then_some(ServerId::Expert),
                    ServerKind::Elp => {
                        let otp = name.strip_prefix("state-otp")?.strip_suffix(".json")?;
                        Some(ServerId::Elp {
                            otp_major: otp.parse().ok()?,
                        })
                    }
                }
            })
            .collect();
        ids.sort();
        ids
    }

    /// The state of `id`. A `state.json` that does not parse is rebuilt from the version
    /// directories on disk, newest first, so no valid install is lost; the next write under
    /// the lock repairs the file.
    pub fn state(&self, id: ServerId) -> io::Result<ServerState> {
        let path = self.layout.state_path(id);
        match ServerState::read(&path) {
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                eprintln!("beamarium: rebuilding {} from disk: {e}", path.display());
                Ok(self.state_from_disk(id))
            }
            read => read,
        }
    }

    fn state_from_disk(&self, id: ServerId) -> ServerState {
        let mut installed: Vec<(SystemTime, Version)> = install::versions(&self.layout, id)
            .into_iter()
            .filter(|v| self.layout.is_installed(id, v))
            .map(|v| {
                let modified = std::fs::metadata(self.layout.version_dir(id, &v))
                    .and_then(|m| m.modified())
                    .unwrap_or(UNIX_EPOCH);
                (modified, v)
            })
            .collect();
        installed.sort_by(|a, b| b.cmp(a));
        let mut newest = installed.into_iter().map(|(_, v)| v);
        ServerState {
            current: newest.next(),
            previous: newest.next(),
            ..ServerState::default()
        }
    }

    /// What to run for `id` right now, from disk alone. Never touches the network.
    pub fn resolve(&self, id: ServerId, source: &Source) -> Resolved {
        let ready = |version: &Version| {
            self.layout
                .is_installed(id, version)
                .then(|| Resolved::Ready {
                    version: version.clone(),
                    exe: self.layout.exe(id, version),
                })
        };
        let installing = || {
            let installing = self.installing.lock().unwrap();
            installing
                .get(&id)
                .map(|(version, progress)| Resolved::Installing {
                    version: version.clone(),
                    progress: *progress,
                })
        };
        let not_installed = Resolved::Unavailable {
            reason: Unavailable::NotInstalled,
        };
        match source {
            Source::Path(exe) if install::is_executable(exe) => Resolved::Own { exe: exe.clone() },
            Source::Path(exe) => Resolved::Unavailable {
                reason: Unavailable::NotFound(exe.clone()),
            },
            Source::Pinned(version) => ready(version).or_else(installing).unwrap_or(not_installed),
            Source::Managed { .. } => {
                let state = self.state(id).unwrap_or_default();
                let installed = [state.current, state.previous];
                installed
                    .iter()
                    .flatten()
                    .find_map(ready)
                    .or_else(installing)
                    .unwrap_or(not_installed)
            }
        }
    }

    /// Fetches the latest release without installing it.
    pub fn offer(
        &self,
        id: ServerId,
        channel: Channel,
    ) -> Result<Result<Offer, Unavailable>, CheckError> {
        let url = self.releases.latest_url(id.kind(), channel);
        let release = self.release(id, self.api_get(&url, None))?;
        Ok(match release.pick(id, self.platform) {
            Pick::Build { asset, .. } => Ok(Offer {
                version: release.version.clone(),
                size: asset.size,
            }),
            Pick::NoBuild { oldest } => Err(self.no_build(id, oldest)),
        })
    }

    /// Brings a managed server up to the latest release, or installs a pinned version that is
    /// missing. Skips a release that failed verification or did not run before. Blocks on the
    /// network and on the install lock; never call it on the UI thread.
    pub fn check_updates(
        &self,
        id: ServerId,
        source: &Source,
        progress: &mut dyn FnMut(Stage),
    ) -> Result<Checked, CheckError> {
        self.check(id, source, Trigger::Automatic, progress)
    }

    /// `check_updates` for Check now, Retry, and Download: it tries a release that failed
    /// before once more.
    pub fn check_now(
        &self,
        id: ServerId,
        source: &Source,
        progress: &mut dyn FnMut(Stage),
    ) -> Result<Checked, CheckError> {
        self.check(id, source, Trigger::Explicit, progress)
    }

    pub fn check(
        &self,
        id: ServerId,
        source: &Source,
        trigger: Trigger,
        progress: &mut dyn FnMut(Stage),
    ) -> Result<Checked, CheckError> {
        match source {
            Source::Path(_) => Ok(Checked::Fixed),
            Source::Pinned(version) if self.layout.is_installed(id, version) => {
                self.set_pin(id, Some(version)).map_err(local)?;
                Ok(Checked::Fixed)
            }
            Source::Pinned(version) => {
                let url = self.releases.tag_url(id.kind(), version);
                match self.api_get(&url, None) {
                    Err(HttpError::Status(404)) => Ok(Checked::Unavailable(
                        Unavailable::NoSuchVersion(version.clone()),
                    )),
                    answer => {
                        let release = self.release(id, answer)?;
                        self.apply(id, &release, None, true, trigger, progress)
                    }
                }
            }
            Source::Managed { channel } => {
                let url = self.releases.latest_url(id.kind(), *channel);
                let mut state = self.state(id).map_err(local)?;
                if state.pinned.is_some() {
                    state = self.set_pin(id, None).map_err(local)?;
                }
                let current = state
                    .current
                    .clone()
                    .filter(|v| self.layout.is_installed(id, v));
                let etag = state
                    .etag
                    .filter(|e| e.url == url && current.is_some())
                    .map(|e| e.value);
                match (self.api_get(&url, etag.as_deref()), current) {
                    (Ok(Fetched::NotModified), Some(current)) => Ok(Checked::UpToDate { current }),
                    (answer, _) => {
                        let etag = match &answer {
                            Ok(Fetched::Ok { etag, .. }) => etag.clone(),
                            _ => None,
                        };
                        let release = self.release(id, answer)?;
                        let etag = etag.map(|value| Etag { url, value });
                        self.apply(id, &release, etag, false, trigger, progress)
                    }
                }
            }
        }
    }

    /// Reports that `version` reached `Failed` for a server run from `source`. A managed version
    /// is marked bad, rolled back to the previous one, and deleted. With no previous version
    /// there is nothing to roll back to, so the only install stays and is not marked bad. A
    /// pinned or path source is the user's choice, so its files stay and nothing downloads
    /// again.
    ///
    /// Blocks on `servers/.lock`, which another Beamarium process may hold for a whole install.
    /// Never call it on the UI thread: the app calls `Servers::report_failed`, which runs it on
    /// that server's worker thread.
    pub fn report_failed(
        &self,
        id: ServerId,
        source: &Source,
        version: &Version,
    ) -> io::Result<Reported> {
        if !matches!(source, Source::Managed { .. }) {
            return Ok(Reported::Kept);
        }
        let _lock = install::lock(&self.layout.root)?;
        self.remove_stale_temps(id)?;
        let mut state = self.state(id)?;
        if state.current.as_ref() == Some(version) && state.previous.is_none() {
            return Ok(Reported::Kept);
        }
        state.mark_bad(version);
        state.write(&self.layout.state_path(id))?;
        install::prune(&self.layout, id, &state)?;
        Ok(Reported::RolledBack {
            current: state.current,
        })
    }

    /// When GitHub's rate limit lifts, if a request hit it and it has not lifted yet.
    pub fn rate_limited_until(&self) -> Option<SystemTime> {
        let bytes = std::fs::read(self.layout.root.join(RATE_LIMIT_FILE)).ok()?;
        let limit: RateLimit = serde_json::from_slice(&bytes).ok()?;
        let until = UNIX_EPOCH + Duration::from_millis(limit.until_unix_ms);
        (until > SystemTime::now()).then_some(until)
    }

    /// A release API request, unless GitHub's rate limit has not lifted yet.
    fn api_get(&self, url: &str, if_none_match: Option<&str>) -> Result<Fetched, HttpError> {
        if let Some(until) = self.rate_limited_until() {
            return Err(HttpError::RateLimited { until });
        }
        let answer = self.http.get(url, if_none_match);
        if let Err(HttpError::RateLimited { until }) = &answer {
            let until_unix_ms = until
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let bytes = serde_json::to_vec(&RateLimit { until_unix_ms }).expect("serializes");
            let _guard = self.rate_limit.lock().unwrap();
            if let Err(e) = write_atomically(&self.layout.root.join(RATE_LIMIT_FILE), &bytes) {
                eprintln!("beamarium: cannot record the rate limit: {e}");
            }
        }
        answer
    }

    /// Records `pin` as the pinned version, `None` once the source is managed again, and
    /// deletes the version an earlier pin kept.
    fn set_pin(&self, id: ServerId, pin: Option<&Version>) -> io::Result<ServerState> {
        let _lock = install::lock(&self.layout.root)?;
        let mut state = self.state(id)?;
        if state.pinned.as_ref() != pin {
            state.pinned = pin.cloned();
            state.write(&self.layout.state_path(id))?;
            install::prune(&self.layout, id, &state)?;
        }
        Ok(state)
    }

    /// Only called under the lock.
    fn remove_stale_temps(&self, id: ServerId) -> io::Result<()> {
        state::remove_stale_temps(&self.layout.root)?;
        state::remove_stale_temps(&self.layout.server_dir(id))
    }

    fn release(
        &self,
        id: ServerId,
        answer: Result<Fetched, HttpError>,
    ) -> Result<Release, CheckError> {
        match answer {
            Ok(Fetched::Ok { body, .. }) => {
                parse_release(id.kind(), &body).map_err(CheckError::Offline)
            }
            Ok(Fetched::NotModified) => {
                Err(CheckError::Offline("304 without a current version".into()))
            }
            Err(HttpError::RateLimited { until }) => Err(CheckError::RateLimited { until }),
            Err(e) => Err(CheckError::Offline(e.to_string())),
        }
    }

    fn no_build(&self, id: ServerId, oldest: Option<u8>) -> Unavailable {
        match id {
            ServerId::Expert => Unavailable::UnsupportedPlatform,
            ServerId::Elp { otp_major } => Unavailable::NoBuild { otp_major, oldest },
        }
    }

    fn apply(
        &self,
        id: ServerId,
        release: &Release,
        etag: Option<Etag>,
        pinned: bool,
        trigger: Trigger,
        progress: &mut dyn FnMut(Stage),
    ) -> Result<Checked, CheckError> {
        let (asset, packaging, checksums) = match release.pick(id, self.platform) {
            Pick::Build {
                asset,
                packaging,
                checksums,
            } => (asset, packaging, checksums),
            Pick::NoBuild { oldest } => return Ok(Checked::Unavailable(self.no_build(id, oldest))),
        };
        let version = &release.version;
        let digest = asset
            .sha256
            .map(|d| install::hex(&d))
            .unwrap_or_else(|| "none".into());
        let _lock = install::lock_or_wait(&self.layout.root, &mut || progress(Stage::Waiting))
            .map_err(local)?;
        self.remove_stale_temps(id).map_err(local)?;
        let state_path = self.layout.state_path(id);
        let mut state = self.state(id).map_err(local)?;
        let installed = |v: &Option<Version>| {
            v.as_ref() == Some(version) && self.layout.is_installed(id, version)
        };

        if !pinned && state.is_bad(version) {
            state.etag = etag;
            state.write(&state_path).map_err(local)?;
            return Ok(Checked::LatestIsBad {
                latest: version.clone(),
                current: state.current,
            });
        }
        if !pinned && installed(&state.current) {
            state.etag = etag.or(state.etag);
            state.write(&state_path).map_err(local)?;
            return Ok(Checked::UpToDate {
                current: version.clone(),
            });
        }
        if let Some(rejected) = &state.rejected
            && trigger == Trigger::Automatic
            && rejected.version == *version
            && rejected.sha256 == digest
        {
            let reason = "failed before; skipped until the release changes".to_string();
            return Err(match rejected.reason {
                RejectReason::Verification => CheckError::Verification {
                    version: version.clone(),
                    reason,
                },
                RejectReason::Broken => CheckError::Broken {
                    version: version.clone(),
                    reason,
                },
            });
        }
        if !self.layout.is_installed(id, version) {
            self.installing
                .lock()
                .unwrap()
                .insert(id, (version.clone(), 0.0));
            let result = install::install(
                &self.layout,
                &Download {
                    id,
                    version,
                    asset,
                    packaging,
                    checksums,
                    prints_version: release.prints_version,
                },
                self.http.as_ref(),
                &mut |stage| {
                    if let Stage::Downloading { fraction, .. } = &stage
                        && let Some(entry) = self.installing.lock().unwrap().get_mut(&id)
                    {
                        entry.1 = *fraction;
                    }
                    progress(stage)
                },
            );
            self.installing.lock().unwrap().remove(&id);
            if let Err(e) = result {
                let _ = install::remove_partials(&self.layout.server_dir(id));
                let reject = |reason| {
                    let mut state = state.clone();
                    state.rejected = Some(Rejected {
                        version: version.clone(),
                        sha256: digest.clone(),
                        reason,
                    });
                    if let Err(e) = state.write(&state_path) {
                        eprintln!("beamarium: cannot record the failed {id} {version}: {e}");
                    }
                };
                return Err(match e {
                    InstallError::Download(HttpError::Stalled(reason)) => CheckError::Stalled {
                        version: version.clone(),
                        reason,
                    },
                    InstallError::Download(e) => CheckError::Offline(e.to_string()),
                    InstallError::Verification(reason) => {
                        reject(RejectReason::Verification);
                        CheckError::Verification {
                            version: version.clone(),
                            reason,
                        }
                    }
                    InstallError::Broken(reason) => {
                        reject(RejectReason::Broken);
                        CheckError::Broken {
                            version: version.clone(),
                            reason,
                        }
                    }
                    InstallError::Io(e) => local(e),
                });
            }
        }
        if state
            .rejected
            .as_ref()
            .is_some_and(|r| r.version == *version)
        {
            state.rejected = None;
        }
        if pinned {
            state.pinned = Some(version.clone());
            state.write(&state_path).map_err(local)?;
            install::prune(&self.layout, id, &state).map_err(local)?;
            return Ok(Checked::Installed {
                version: version.clone(),
                previous: None,
            });
        }
        let previous = state.current.clone();
        state.promote(version.clone());
        state.pinned = None;
        state.etag = etag;
        state.write(&state_path).map_err(local)?;
        install::prune(&self.layout, id, &state).map_err(local)?;
        Ok(Checked::Installed {
            version: version.clone(),
            previous,
        })
    }
}
