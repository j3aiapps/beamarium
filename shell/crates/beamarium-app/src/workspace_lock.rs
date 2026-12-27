//! One window per workspace. The first launch on a folder holds a lock and listens on a
//! socket; a later launch on the same folder asks that process to bring its window forward
//! and exits, so the folder's language servers run once.
//!
//! The lock is `flock(2)` on a file in the data dir, which the kernel releases when its holder
//! dies, so a killed shell never leaves the folder locked. The socket lives in the user's
//! temp dir, keyed by the data dir and the folder, because a socket path must fit in 104 bytes
//! and a data dir can be deeper than that. The temp dir comes from the system, not `TMPDIR`,
//! so launches from shells with different environments find the same socket. A stale socket
//! file is replaced by the next holder.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// How long a later launch keeps asking. It covers the holder binding its socket just after it
/// takes the lock, and a holder that releases the folder while it quits.
const ANSWER_WAIT: Duration = Duration::from_secs(5);
/// How long the holder waits for a launch to send its line.
const READ_WAIT: Duration = Duration::from_secs(1);
/// How long the holder waits for its window to come forward before it gives no answer.
const SHOW_WAIT: Duration = Duration::from_secs(2);

pub enum Claim {
    /// This process holds the folder. Call `Holder::serve` to answer later launches, and drop
    /// the holder as soon as the process starts to quit.
    Holder(Holder),
    /// Another process holds the folder and brought its window forward.
    Forwarded,
}

/// One later launch, waiting for the window to come forward. Dropping it unanswered tells
/// that launch the window did not come forward.
pub struct Activation(mpsc::SyncSender<()>);

impl Activation {
    pub fn shown(self) {
        let _ = self.0.send(());
    }
}

/// Drop releases the folder: it stops answering, removes the socket, then unlocks.
pub struct Holder {
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    listener: Option<UnixListener>,
    _lock: File,
}

impl Holder {
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Calls `activate` for each later launch on the folder. The launch hears `ok` once the
    /// activation is `shown`, and nothing if it is dropped or not shown within `SHOW_WAIT`.
    pub fn serve(&mut self, activate: impl Fn(Activation) + Send + Sync + 'static) {
        let Some(listener) = self.listener.take() else {
            return;
        };
        let stop = self.stop.clone();
        let activate = Arc::new(activate);
        thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let stop = stop.clone();
                let activate = activate.clone();
                thread::spawn(move || answer(&stream, &stop, &*activate));
            }
        });
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if self.listener.is_none() {
            // Wakes the accept loop so it sees `stop` and closes the listener.
            let _ = UnixStream::connect(&self.socket);
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn answer(stream: &UnixStream, stop: &AtomicBool, activate: &dyn Fn(Activation)) {
    if stream.set_read_timeout(Some(READ_WAIT)).is_err() {
        return;
    }
    let mut line = String::new();
    if BufReader::new(stream).read_line(&mut line).is_err() || line.trim() != "activate" {
        return;
    }
    let (shown, wait) = mpsc::sync_channel(1);
    activate(Activation(shown));
    if wait.recv_timeout(SHOW_WAIT).is_ok() && !stop.load(Ordering::SeqCst) {
        let _ = (&*stream).write_all(b"ok\n");
    }
}

/// Where the holder of `folder` under `dir` listens.
pub fn socket_path(dir: &Path, folder: &Path) -> PathBuf {
    user_temp_dir().join(format!("beamarium-w-{}.sock", key(dir, folder)))
}

/// The per-user temp dir every process of this user agrees on, whatever its `TMPDIR`.
#[cfg(target_os = "macos")]
fn user_temp_dir() -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    let mut buf = [0u8; libc::PATH_MAX as usize];
    // SAFETY: confstr(3) writes at most `buf.len()` bytes, NUL included, into `buf`.
    let len = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if len == 0 || len > buf.len() {
        return PathBuf::from("/tmp");
    }
    PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len - 1]))
}

#[cfg(not(target_os = "macos"))]
fn user_temp_dir() -> PathBuf {
    PathBuf::from("/tmp")
}

/// Takes `folder` for this process, or asks the process that holds it to bring its window
/// forward. `dir` keeps one lock per folder.
pub fn claim(dir: &Path, folder: &Path) -> io::Result<Claim> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(at(dir))?;
    let lock_path = dir.join(format!("{}.lock", key(dir, folder)));
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(at(&lock_path))?;
    let socket = socket_path(dir, folder);
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        // SAFETY: flock(2) on a descriptor this function owns.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            let _ = std::fs::remove_file(&socket);
            let listener = UnixListener::bind(&socket).map_err(at(&socket))?;
            return Ok(Claim::Holder(Holder {
                socket,
                stop: Arc::default(),
                listener: Some(listener),
                _lock: lock,
            }));
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EWOULDBLOCK) {
            return Err(at(&lock_path)(err));
        }
        match ask(&socket) {
            Ok(()) => return Ok(Claim::Forwarded),
            Err(e) if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "another process holds the lock {} but does not answer on {}: {e}",
                        lock_path.display(),
                        socket.display()
                    ),
                ));
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn ask(socket: &Path) -> io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(SHOW_WAIT + READ_WAIT))?;
    stream.write_all(b"activate\n")?;
    let mut answer = String::new();
    BufReader::new(&stream).read_line(&mut answer)?;
    match answer.trim() {
        "ok" => Ok(()),
        "" => Err(io::Error::other("the window did not come forward")),
        other => Err(io::Error::other(format!("answered {other:?}"))),
    }
}

/// Names `path` in `e`, so a launch that fails says which file it could not use.
fn at(path: &Path) -> impl Fn(io::Error) -> io::Error + '_ {
    move |e| io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// FNV-1a of the data dir and the folder, stable across builds, so any two shells agree.
fn key(dir: &Path, folder: &Path) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let bytes = dir.as_os_str().as_encoded_bytes().iter().chain(&[0]);
    for byte in bytes.chain(folder.as_os_str().as_encoded_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
