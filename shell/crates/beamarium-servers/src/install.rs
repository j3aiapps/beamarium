//! Puts one verified version on disk. The caller holds the lock and records the result in
//! `state.json`; this module only touches directories.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read as _, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{self, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

use crate::github::{Asset, Packaging, checksum_for};
use crate::http::{Http, HttpError};
use crate::state::{ServerId, ServerState, Version};

const PARTIAL: &str = ".partial";
const VERSION_TIMEOUT: Duration = Duration::from_secs(120);

/// Where everything lives under `servers/`.
#[derive(Debug, Clone)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn server_dir(&self, id: ServerId) -> PathBuf {
        self.root.join(id.kind().key())
    }

    pub fn version_dir(&self, id: ServerId, version: &Version) -> PathBuf {
        self.server_dir(id).join(id.version_dir(version))
    }

    pub fn exe(&self, id: ServerId, version: &Version) -> PathBuf {
        self.version_dir(id, version).join(id.exe_name())
    }

    pub fn state_path(&self, id: ServerId) -> PathBuf {
        self.server_dir(id).join(id.state_file())
    }

    pub fn is_installed(&self, id: ServerId, version: &Version) -> bool {
        is_executable(&self.exe(id, version))
    }
}

pub fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// `servers/.lock`, held for the whole of an install or a state change so two Beamarium
/// processes serialize. The OS drops it when the holder dies. Threads of one process queue on
/// a mutex first, so a held file lock always means another process.
pub struct Lock {
    _file: File,
    _in_process: MutexGuard<'static, ()>,
}

static IN_PROCESS: Mutex<()> = Mutex::new(());

pub fn lock(root: &Path) -> io::Result<Lock> {
    lock_or_wait(root, &mut || {})
}

/// Takes the lock, calling `waiting` once if another window holds it, in this process or in
/// another one.
pub fn lock_or_wait(root: &Path, waiting: &mut dyn FnMut()) -> io::Result<Lock> {
    let in_process = match IN_PROCESS.try_lock() {
        Ok(guard) => guard,
        Err(sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(sync::TryLockError::WouldBlock) => {
            waiting();
            IN_PROCESS.lock().unwrap_or_else(PoisonError::into_inner)
        }
    };
    let mut waiting = Some(waiting);
    fs::create_dir_all(root)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".lock"))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            if let Some(waiting) = waiting.take() {
                waiting();
            }
            file.lock()?;
        }
        Err(TryLockError::Error(e)) => return Err(e),
    }
    Ok(Lock {
        _file: file,
        _in_process: in_process,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// Another Beamarium window holds `servers/.lock`: installing, or recording a failure.
    Waiting,
    Downloading {
        version: Version,
        fraction: f32,
    },
    Verifying {
        version: Version,
    },
}

#[derive(Debug)]
pub enum InstallError {
    Download(HttpError),
    /// The bytes are not the ones the release lists.
    Verification(String),
    /// The binary was verified but does not run.
    Broken(String),
    Io(io::Error),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Download(e) => write!(f, "download failed: {e}"),
            InstallError::Verification(e) => write!(f, "failed verification: {e}"),
            InstallError::Broken(e) => write!(f, "does not run: {e}"),
            InstallError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for InstallError {
    fn from(e: io::Error) -> Self {
        InstallError::Io(e)
    }
}

pub struct Download<'a> {
    pub id: ServerId,
    pub version: &'a Version,
    pub asset: &'a Asset,
    pub packaging: Packaging,
    pub checksums: Option<&'a Asset>,
    /// The binary's `--version` output names `version`, so a mismatch fails verification.
    pub prints_version: bool,
}

/// Downloads into `<version>.partial/`, verifies, extracts, runs `--version`, and renames the
/// directory into place. Returns the installed executable.
pub fn install(
    layout: &Layout,
    d: &Download<'_>,
    http: &dyn Http,
    progress: &mut dyn FnMut(Stage),
) -> Result<PathBuf, InstallError> {
    let server_dir = layout.server_dir(d.id);
    remove_partials(&server_dir)?;
    let partial = server_dir.join(format!("{}{PARTIAL}", d.id.version_dir(d.version)));
    fs::create_dir_all(&partial)?;

    let expected = d.asset.sha256.ok_or_else(|| {
        InstallError::Verification(format!("the release lists no digest for {}", d.asset.name))
    })?;
    let download = partial.join("download");
    let actual = {
        let mut out = HashingWriter::new(File::create(&download)?);
        let size = d.asset.size.max(1) as f32;
        http.download(&d.asset.url, &mut out, &mut |bytes| {
            progress(Stage::Downloading {
                version: d.version.clone(),
                fraction: (bytes as f32 / size).min(1.0),
            })
        })
        .map_err(InstallError::Download)?;
        out.finish()?
    };
    progress(Stage::Verifying {
        version: d.version.clone(),
    });
    if actual != expected {
        return Err(InstallError::Verification(format!(
            "{} has sha256 {}, the release lists {}",
            d.asset.name,
            hex(&actual),
            hex(&expected)
        )));
    }
    if let Some(checksums) = d.checksums {
        verify_checksums_file(checksums, &d.asset.name, &expected, http)?;
    }

    let exe = partial.join(d.id.exe_name());
    match d.packaging {
        Packaging::Raw => fs::rename(&download, &exe)?,
        Packaging::TarGz => {
            extract_one(&download, d.id.exe_name(), &exe)?;
            fs::remove_file(&download)?;
        }
    }
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755))?;
    let printed = run_version(&exe).map_err(InstallError::Broken)?;
    if d.prints_version && !names_version(&printed, d.version) {
        return Err(InstallError::Verification(format!(
            "{} --version printed {:?}, not {}",
            d.asset.name,
            printed.trim(),
            d.version
        )));
    }

    let target = layout.version_dir(d.id, d.version);
    if target.exists() {
        fs::remove_dir_all(&target)?;
    }
    fs::rename(&partial, &target)?;
    Ok(layout.exe(d.id, d.version))
}

fn verify_checksums_file(
    checksums: &Asset,
    asset_name: &str,
    expected: &[u8; 32],
    http: &dyn Http,
) -> Result<(), InstallError> {
    let mut out = HashingWriter::new(Vec::new());
    http.download(&checksums.url, &mut out, &mut |_| {})
        .map_err(InstallError::Download)?;
    let (digest, text) = (out.hasher.finalize_reset(), out.inner);
    if Some(<[u8; 32]>::from(digest)) != checksums.sha256 {
        return Err(InstallError::Verification(format!(
            "{} does not match its digest",
            checksums.name
        )));
    }
    let listed = checksum_for(&String::from_utf8_lossy(&text), asset_name);
    if listed.as_ref() != Some(expected) {
        return Err(InstallError::Verification(format!(
            "{} does not list {asset_name} with the release digest",
            checksums.name
        )));
    }
    Ok(())
}

/// Copies the one regular file named `name` out of a tarball. Nothing else is written, so
/// no entry can land outside the install directory.
fn extract_one(tarball: &Path, name: &str, out: &Path) -> Result<(), InstallError> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(File::open(tarball)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let matches = path.strip_prefix("./").unwrap_or(&path) == Path::new(name);
        if matches && entry.header().entry_type().is_file() {
            io::copy(&mut entry, &mut File::create(out)?)?;
            return Ok(());
        }
    }
    Err(InstallError::Verification(format!(
        "the tarball holds no {name}"
    )))
}

/// Whether `output` names `version` as a whole word: `elp 1.1.0+build-2026-11-30` names
/// `2026-11-30`, and `0.2.45` does not name `0.2.4`.
fn names_version(output: &str, version: &Version) -> bool {
    let v = version.as_str();
    let joins = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '.');
    output.match_indices(v).any(|(at, _)| {
        !joins(output[..at].chars().next_back()) && !joins(output[at + v.len()..].chars().next())
    })
}

/// Runs `<exe> --version` and returns its output.
fn run_version(exe: &Path) -> Result<String, String> {
    let mut child = Command::new(exe)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = stdout.read_to_string(&mut out);
        out
    });
    let deadline = Instant::now() + VERSION_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("--version took over {VERSION_TIMEOUT:?}"));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let out = reader.join().unwrap_or_default();
    let last = out
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("")
        .to_string();
    if status.success() {
        Ok(out)
    } else {
        Err(format!("--version exited with {status}: {last}"))
    }
}

/// Deletes every `.partial` directory a crashed install left. Only called under the lock.
pub fn remove_partials(server_dir: &Path) -> io::Result<()> {
    let Ok(entries) = fs::read_dir(server_dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().ends_with(PARTIAL) {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// Every version directory of `id` on disk, installed or not.
pub fn versions(layout: &Layout, id: ServerId) -> Vec<Version> {
    let Ok(entries) = fs::read_dir(layout.server_dir(id)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let version = match id {
                ServerId::Expert => name.as_str(),
                ServerId::Elp { otp_major } => name.strip_suffix(&format!("-otp{otp_major}"))?,
            };
            let version = Version::parse(version).ok()?;
            (!name.ends_with(PARTIAL) && id.version_dir(&version) == name).then_some(version)
        })
        .collect()
}

/// Deletes every version directory of `id` that `state` does not keep.
pub fn prune(layout: &Layout, id: ServerId, state: &ServerState) -> io::Result<()> {
    for version in versions(layout, id) {
        if !state.keeps(&version) {
            fs::remove_dir_all(layout.version_dir(id, &version))?;
        }
    }
    Ok(())
}

struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
}

impl<W: Write> HashingWriter<W> {
    fn new(inner: W) -> Self {
        HashingWriter {
            inner,
            hasher: Sha256::new(),
        }
    }

    fn finish(mut self) -> io::Result<[u8; 32]> {
        self.inner.flush()?;
        Ok(self.hasher.finalize().into())
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}
