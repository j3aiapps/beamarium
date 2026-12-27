//! The store's vocabulary and the per-server `state.json`.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A server as the user configures it. Settings are per kind, installs are per `ServerId`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerKind {
    Expert,
    Elp,
}

impl ServerKind {
    pub const ALL: [ServerKind; 2] = [ServerKind::Expert, ServerKind::Elp];

    pub fn name(self) -> &'static str {
        match self {
            ServerKind::Expert => "Expert",
            ServerKind::Elp => "ELP",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ServerKind::Expert => "expert",
            ServerKind::Elp => "elp",
        }
    }

    pub fn parse(key: &str) -> Option<ServerKind> {
        ServerKind::ALL.into_iter().find(|k| k.key() == key)
    }

    pub fn repo(self) -> &'static str {
        match self {
            ServerKind::Expert => "expert-lsp/expert",
            ServerKind::Elp => "WhatsApp/erlang-language-platform",
        }
    }

    pub fn has_nightly(self) -> bool {
        self == ServerKind::Expert
    }
}

/// One installable build. ELP ships one build per OTP major.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ServerId {
    Expert,
    Elp { otp_major: u8 },
}

impl ServerId {
    pub fn kind(self) -> ServerKind {
        match self {
            ServerId::Expert => ServerKind::Expert,
            ServerId::Elp { .. } => ServerKind::Elp,
        }
    }

    /// `expert` or `elp:29`, the form `beamarium-drive servers` takes.
    pub fn parse(spec: &str) -> Option<ServerId> {
        match spec.split_once(':') {
            None if spec == "expert" => Some(ServerId::Expert),
            Some(("elp", otp)) => otp
                .parse()
                .ok()
                .map(|otp_major| ServerId::Elp { otp_major }),
            _ => None,
        }
    }

    pub(crate) fn version_dir(self, version: &Version) -> String {
        match self {
            ServerId::Expert => version.to_string(),
            ServerId::Elp { otp_major } => format!("{version}-otp{otp_major}"),
        }
    }

    pub(crate) fn state_file(self) -> String {
        match self {
            ServerId::Expert => "state.json".into(),
            ServerId::Elp { otp_major } => format!("state-otp{otp_major}.json"),
        }
    }

    pub(crate) fn exe_name(self) -> &'static str {
        self.kind().key()
    }
}

impl fmt::Display for ServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServerId::Expert => f.write_str("expert"),
            ServerId::Elp { otp_major } => write!(f, "elp:{otp_major}"),
        }
    }
}

/// A release version as the store names its directories: `0.2.4`, `2026-11-30`. It is safe
/// to use as one path component.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version(String);

impl Version {
    pub fn parse(text: &str) -> Result<Version, String> {
        let ok = !text.is_empty()
            && text.len() <= 64
            && !text.starts_with('.')
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b));
        if ok {
            Ok(Version(text.to_string()))
        } else {
            Err(format!("not a version: {text:?}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Version {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        Version::parse(&text)
    }
}

impl From<Version> for String {
    fn from(v: Version) -> String {
        v.0
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[default]
    Stable,
    Nightly,
}

/// Where a server's binary comes from. Only `Managed` ever updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Managed { channel: Channel },
    Pinned(Version),
    Path(PathBuf),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Managed { .. } => f.write_str("managed"),
            Source::Pinned(v) => write!(f, "pinned:{v}"),
            Source::Path(p) => write!(f, "path:{}", p.display()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    Ready {
        version: Version,
        exe: PathBuf,
    },
    /// The user's own binary from a `path:` source. The store never runs or versions it.
    Own {
        exe: PathBuf,
    },
    Installing {
        version: Version,
        progress: f32,
    },
    Unavailable {
        reason: Unavailable,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// Nothing installed yet. A check installs it.
    NotInstalled,
    /// The release server could not be reached and nothing is installed.
    Offline,
    /// The release has no ELP build for this OTP major. `oldest` is the oldest OTP it builds
    /// for.
    NoBuild { otp_major: u8, oldest: Option<u8> },
    /// The release has no build for this OS and architecture.
    UnsupportedPlatform,
    /// A `path:` source names a file that is missing or not executable.
    NotFound(PathBuf),
    /// A `pinned:` source names a version the release server does not have.
    NoSuchVersion(Version),
}

/// What one server's `state.json` records. `current` and `previous` are the managed versions
/// kept on disk, and they always differ. `pinned` is a version a `pinned:` source installed,
/// kept beside them so returning to managed needs no download.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerState {
    pub current: Option<Version>,
    pub previous: Option<Version>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<Version>,
    #[serde(default)]
    pub bad: Vec<Version>,
    /// The last release whose download failed verification or did not run, so automatic
    /// checks skip it until the release changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected: Option<Rejected>,
    pub etag: Option<Etag>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejected {
    pub version: Version,
    /// The digest the release listed, `none` when it listed none.
    pub sha256: String,
    pub reason: RejectReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    Verification,
    Broken,
}

/// The ETag of the last release answer the store fully acted on, and the URL it came from,
/// so a changed channel never reuses another endpoint's tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Etag {
    pub url: String,
    pub value: String,
}

impl ServerState {
    /// A missing file is empty state. One that does not parse is `InvalidData`.
    pub fn read(path: &Path) -> io::Result<ServerState> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ServerState::default()),
            Err(e) => Err(e),
        }
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self).expect("state serializes");
        bytes.push(b'\n');
        write_atomically(path, &bytes)
    }

    pub fn is_bad(&self, version: &Version) -> bool {
        self.bad.contains(version)
    }

    pub(crate) fn promote(&mut self, version: Version) {
        if self.current.as_ref() != Some(&version) {
            self.previous = self.current.replace(version);
        }
        if self.previous == self.current {
            self.previous = None;
        }
    }

    /// Marks `version` bad and falls back to `previous` if it was current. Forgets the ETag so
    /// the next check looks at the release again.
    pub(crate) fn mark_bad(&mut self, version: &Version) {
        if !self.is_bad(version) {
            self.bad.push(version.clone());
        }
        if self.current.as_ref() == Some(version) {
            self.current = self.previous.take();
        }
        if self.previous.as_ref() == Some(version) {
            self.previous = None;
        }
        self.etag = None;
    }

    pub(crate) fn keeps(&self, version: &Version) -> bool {
        [&self.current, &self.previous, &self.pinned]
            .into_iter()
            .any(|v| v.as_ref() == Some(version))
    }
}

const TMP: &str = ".tmp-";

/// Writes through a temp file in the same directory and a rename, so readers see the old
/// bytes or the new ones, never a mix.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}{TMP}{}", std::process::id()));
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// Deletes the temp files `write_atomically` left in `dir` when its process died before the
/// rename. A temp file of a live process may be mid-write, so it stays.
pub(crate) fn remove_stale_temps(dir: &Path) -> io::Result<()> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(pid) = name
            .split_once(TMP)
            .filter(|(head, _)| head.starts_with('.'))
            .and_then(|(_, pid)| pid.parse::<libc::pid_t>().ok())
        else {
            continue;
        };
        if !is_alive(pid) && entry.path().is_file() {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn is_alive(pid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only asks whether `pid` exists; nothing is sent.
    let answer = unsafe { libc::kill(pid, 0) };
    answer == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn versions_are_single_safe_path_components() {
        for good in ["0.2.4", "2026-11-30", "nightly-2026-12-01", "1.0.0+build"] {
            assert!(Version::parse(good).is_ok(), "{good}");
        }
        for bad in ["", "..", "../x", "a/b", ".hidden", "a b"] {
            assert!(Version::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn promote_keeps_current_and_previous_distinct() {
        let mut s = ServerState::default();
        s.promote(v("0.2.4"));
        s.promote(v("0.2.4"));
        assert_eq!(
            (s.current.clone(), s.previous.clone()),
            (Some(v("0.2.4")), None)
        );
        s.promote(v("0.2.5"));
        assert_eq!(
            (s.current.clone(), s.previous.clone()),
            (Some(v("0.2.5")), Some(v("0.2.4")))
        );
        s.promote(v("0.2.4"));
        assert_eq!(
            (s.current, s.previous),
            (Some(v("0.2.4")), Some(v("0.2.5")))
        );
    }

    #[test]
    fn server_specs_parse() {
        assert_eq!(ServerId::parse("expert"), Some(ServerId::Expert));
        assert_eq!(
            ServerId::parse("elp:29"),
            Some(ServerId::Elp { otp_major: 29 })
        );
        assert_eq!(ServerId::parse("elp"), None);
        assert_eq!(ServerId::parse("elp:x"), None);
    }
}
