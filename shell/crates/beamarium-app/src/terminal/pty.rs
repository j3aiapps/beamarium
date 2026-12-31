//! The user's login shell on a pseudo-terminal, started in the project's folder with the
//! project's Erlang and Elixir.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use futures::SinkExt as _;
use futures::channel::mpsc::{Receiver, Sender, channel};
use futures::executor::block_on;

/// The tools a project's own versions matter for.
const TOOLS: [&str; 4] = ["erl", "elixir", "mix", "rebar3"];

/// Holds the paths of those tools until the shell has read the user's own files, which may
/// put another version first.
const TOOLS_VAR: &str = "BEAMARIUM_TOOLS";
const ZDOTDIR_VAR: &str = "BEAMARIUM_ZDOTDIR";

const FISH: &str = r#"for tool in (string split : -- $BEAMARIUM_TOOLS)
test (command -s (path basename $tool)) = $tool; or set -gx PATH (path dirname $tool) $PATH
end
set -e BEAMARIUM_TOOLS"#;

const BASH: &str = r#"if [ -n "$BEAMARIUM_TOOLS" ]; then while IFS= read -r t; do [ "$(command -v "${t##*/}")" = "$t" ] || PATH="${t%/*}:$PATH"; done <<< "${BEAMARIUM_TOOLS//:/$'\n'}"; unset t BEAMARIUM_TOOLS; export PATH; fi"#;

/// zsh has no option that runs a command after the user's files, so it starts with this
/// `.zshenv`, which hands over to theirs.
const ZSHENV: &str = r#"# Written by Beamarium for the shells in its Terminal panel.
if [[ -n "${BEAMARIUM_ZDOTDIR-}" ]]; then ZDOTDIR="$BEAMARIUM_ZDOTDIR"; else unset ZDOTDIR; fi
unset BEAMARIUM_ZDOTDIR
_beamarium_tools() {
  local tool
  for tool in "${(@s.:.)BEAMARIUM_TOOLS}"; do
    [[ "${commands[${tool:t}]-}" == "$tool" ]] || path=("${tool:h}" $path)
  done
  unset BEAMARIUM_TOOLS
  precmd_functions=(${precmd_functions:#_beamarium_tools})
  unfunction _beamarium_tools
}
typeset -ga precmd_functions
[[ -n "${BEAMARIUM_TOOLS-}" ]] && precmd_functions+=(_beamarium_tools)
[[ -f "${ZDOTDIR-$HOME}/.zshenv" ]] && source "${ZDOTDIR-$HOME}/.zshenv"
true
"#;

/// What to start: the shell, where, and the project's environment.
#[derive(Debug, Clone)]
pub struct Launch {
    pub shell: PathBuf,
    pub folder: PathBuf,
    pub env: BTreeMap<String, String>,
    /// Where the zsh start-up file is kept.
    pub files: PathBuf,
}

impl Launch {
    pub fn name(&self) -> String {
        self.shell
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    fn command(&self) -> Command {
        let name = self.name();
        let mut command = Command::new(&self.shell);
        // The dash is how a login shell is told that it is one.
        command
            .arg0(format!("-{name}"))
            .current_dir(&self.folder)
            .envs(&self.env)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("TERM_PROGRAM", "Beamarium")
            .env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        for left_over in ["TERM_SESSION_ID", "TERMINFO", "LINES", "COLUMNS", "SHLVL"] {
            command.env_remove(left_over);
        }
        // An app the Finder starts has no locale, and shells then take UTF-8 for bytes.
        if ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .all(|v| std::env::var_os(v).is_none())
        {
            let utf8 = if cfg!(target_os = "macos") {
                "UTF-8"
            } else {
                "C.UTF-8"
            };
            command.env("LC_CTYPE", utf8);
        }
        let tools = tools(self.env.get("PATH").map_or("", String::as_str));
        if tools.is_empty() {
            return command;
        }
        command.env(TOOLS_VAR, tools.join(":"));
        match name.as_str() {
            "fish" => {
                command.args(["--init-command", FISH]);
            }
            "bash" => {
                command.env("PROMPT_COMMAND", BASH);
            }
            "zsh" if self.write_zshenv().is_ok() => {
                if let Some(theirs) = std::env::var_os("ZDOTDIR") {
                    command.env(ZDOTDIR_VAR, theirs);
                }
                command.env("ZDOTDIR", &self.files);
            }
            _ => {
                command.env_remove(TOOLS_VAR);
            }
        }
        command
    }

    fn write_zshenv(&self) -> io::Result<()> {
        let file = self.files.join(".zshenv");
        if std::fs::read(&file).is_ok_and(|now| now == ZSHENV.as_bytes()) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.files)?;
        std::fs::write(file, ZSHENV)
    }
}

/// Where each of the project's tools is, by the project's `PATH`.
fn tools(path: &str) -> Vec<String> {
    TOOLS
        .iter()
        .filter_map(|tool| {
            std::env::split_paths(path)
                .map(|dir| dir.join(tool))
                .find(|file| file.is_file())
        })
        .filter_map(|file| file.into_os_string().into_string().ok())
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    /// A cell, in pixels.
    pub cell: (u16, u16),
}

impl Size {
    fn raw(self) -> libc::winsize {
        libc::winsize {
            ws_row: self.rows,
            ws_col: self.cols,
            ws_xpixel: self.cols.saturating_mul(self.cell.0),
            ws_ypixel: self.rows.saturating_mul(self.cell.1),
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Output(Vec<u8>),
    /// The shell ended, and whether it reported success.
    Ended(bool),
}

pub struct Pty {
    master: Arc<File>,
    pid: libc::pid_t,
    /// Cleared once the shell was waited for, when its number may be another process's.
    alive: Arc<AtomicBool>,
    input: mpsc::Sender<Vec<u8>>,
}

impl Pty {
    pub fn start(launch: &Launch, size: Size) -> io::Result<(Pty, Receiver<Event>)> {
        let (master, slave) = open(size)?;
        let mut command = launch.command();
        command
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave);
        // SAFETY: the calls are async-signal-safe, and the closure touches no memory of the
        // parent's.
        unsafe {
            command.pre_exec(|| {
                // A signal that the app was started to ignore, as nohup does, would not
                // reach the shell's commands either, and closing would leave them running.
                for signal in 1..libc::SIGUSR2 + 1 {
                    libc::signal(signal, libc::SIG_DFL);
                }
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        // It holds the parent's copies of the shell's end, which must close for a hang-up.
        drop(command);
        let pid = child.id() as libc::pid_t;
        let alive = Arc::new(AtomicBool::new(true));
        // A full channel holds the reader back, and so the program that prints.
        let (tx, events) = channel(4);
        let master = Arc::new(File::from(master));

        let (reader, output) = (master.clone(), tx.clone());
        thread::spawn(move || read(&reader, output));

        let (input, typed) = mpsc::channel::<Vec<u8>>();
        let writer = master.clone();
        thread::spawn(move || {
            for bytes in typed {
                if (&*writer).write_all(&bytes).is_err() {
                    break;
                }
            }
        });

        let still = alive.clone();
        let mut ended = tx;
        thread::spawn(move || {
            let status = child.wait();
            still.store(false, Ordering::SeqCst);
            // Its last output is still on the way through the reader.
            thread::sleep(Duration::from_millis(50));
            let _ = block_on(ended.send(Event::Ended(status.is_ok_and(|s| s.success()))));
        });
        let pty = Pty {
            master,
            pid,
            alive,
            input,
        };
        Ok((pty, events))
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.input.send(bytes);
        }
    }

    pub fn resize(&self, size: Size) {
        let raw = size.raw();
        // SAFETY: the descriptor is open and `raw` outlives the call.
        unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &raw) };
    }

    /// The command that runs in the foreground, or `None` while the shell waits for one.
    pub fn running(&self) -> Option<String> {
        if !self.alive.load(Ordering::SeqCst) {
            return None;
        }
        // SAFETY: the descriptor is open.
        let front = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        (front > 0 && front != self.pid)
            .then(|| process_name(front).unwrap_or_else(|| "A command".into()))
    }

    /// Hangs up, as closing a terminal's window does: on the shell and on what it runs.
    pub fn hang_up(&self) {
        if !self.alive.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: both are process groups of this terminal's session, which still has its
        // leader.
        unsafe {
            let front = libc::tcgetpgrp(self.master.as_raw_fd());
            if front > 0 && front != self.pid {
                libc::kill(-front, libc::SIGHUP);
            }
            libc::kill(-self.pid, libc::SIGHUP);
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.hang_up();
    }
}

fn read(master: &File, mut output: Sender<Event>) {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match (&*master).read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if block_on(output.send(Event::Output(buffer[..n].to_vec()))).is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// The app's end and the shell's end of a new pseudo-terminal.
fn open(size: Size) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut master, mut slave) = (-1, -1);
    let mut raw = size.raw();
    // SAFETY: the pointers are valid for the call or null where that is allowed, and the
    // descriptors it gives are owned by nothing else.
    unsafe {
        if libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut raw,
        ) < 0
        {
            return Err(io::Error::last_os_error());
        }
        let ends = (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave));
        // Another program the app starts must not hold the terminal open.
        for fd in [master, slave] {
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // Backspace then takes a whole character where the system edits the line.
        let mut modes: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(slave, &mut modes) == 0 {
            modes.c_iflag |= libc::IUTF8;
            libc::tcsetattr(slave, libc::TCSANOW, &modes);
        }
        Ok(ends)
    }
}

#[cfg(target_os = "macos")]
fn process_name(pid: libc::pid_t) -> Option<String> {
    let mut name = [0u8; 64];
    // SAFETY: the buffer is as long as the call is told.
    let n = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&name[..n as usize]).into_owned())
}

#[cfg(not(target_os = "macos"))]
fn process_name(pid: libc::pid_t) -> Option<String> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(name.trim_end().to_string())
}

/// The shell to start: the account's own, or `$SHELL`, or `/bin/sh`.
pub fn shell(login: Option<PathBuf>) -> PathBuf {
    login
        .filter(|shell| shell.is_file())
        .or_else(|| {
            std::env::var_os("SHELL")
                .map(OsString::into)
                .filter(|s: &PathBuf| s.is_file())
        })
        .unwrap_or_else(|| Path::new("/bin/sh").to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::super::engine::{Ask, Colors, Engine, Rgb};
    use super::*;
    use futures::StreamExt as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::Instant;

    const SIZE: Size = Size {
        cols: 80,
        rows: 24,
        cell: (8, 16),
    };

    fn launch(shell: &str, home: &Path, path: &str) -> Launch {
        Launch {
            shell: shell.into(),
            folder: home.to_path_buf(),
            env: BTreeMap::from([
                ("PATH".to_string(), path.to_string()),
                ("HOME".to_string(), home.display().to_string()),
            ]),
            files: home.join("files"),
        }
    }

    /// Everything printed until `done` says that is enough.
    fn read_until(pty: &Pty, events: &mut Receiver<Event>, done: impl Fn(&str) -> bool) -> String {
        // fish waits 10 s for a terminal that does not answer its questions.
        let colors = Colors {
            foreground: Rgb(0, 0, 0),
            background: Rgb(255, 255, 255),
            cursor: Rgb(0, 0, 0),
            named: [Rgb(0, 0, 0); 16],
        };
        let mut engine = Engine::new(SIZE, &colors).unwrap();
        let (tx, rx) = mpsc::channel();
        let started = Instant::now();
        let mut text = String::new();
        block_on(async {
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(20));
                let _ = tx.send(());
            });
            while !done(&text) {
                match events.next().await {
                    Some(Event::Output(bytes)) => {
                        for ask in engine.feed(&bytes) {
                            if let Ask::Reply(answer) = ask {
                                pty.write(answer);
                            }
                        }
                        text += &String::from_utf8_lossy(&bytes);
                    }
                    Some(Event::Ended(_)) | None => break,
                }
                assert!(
                    rx.try_recv().is_err() && started.elapsed().as_secs() < 20,
                    "{text}"
                );
            }
        });
        text
    }

    #[test]
    fn a_shell_runs_in_the_folder_and_says_when_a_command_runs() {
        // As when the app is started with nohup.
        // SAFETY: no handler is installed, and no test needs the default.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().canonicalize().unwrap();
        let (pty, mut events) =
            Pty::start(&launch("/bin/sh", &folder, "/usr/bin:/bin"), SIZE).unwrap();
        pty.write(b"stty size; pwd; echo do''ne\r".to_vec());
        let text = read_until(&pty, &mut events, |t| t.contains("done"));
        assert!(text.contains("24 80"), "{text}");
        assert!(text.contains(folder.to_str().unwrap()), "{text}");
        pty.write(b"echo go''ing; sleep 30\r".to_vec());
        read_until(&pty, &mut events, |t| t.contains("going"));
        let started = Instant::now();
        while pty.running().as_deref() != Some("sleep") {
            assert!(started.elapsed().as_secs() < 10, "{:?}", pty.running());
            thread::sleep(Duration::from_millis(10));
        }
        pty.hang_up();
        let ended = block_on(async {
            loop {
                match events.next().await {
                    Some(Event::Ended(_)) => break true,
                    Some(_) => {}
                    None => break false,
                }
            }
        });
        assert!(ended);
        assert_eq!(pty.running(), None);
    }

    #[test]
    fn the_projects_tools_win_over_what_the_users_files_put_first() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        for dir in ["project", "theirs"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
            for tool in ["erl", "elixir"] {
                let file = home.join(dir).join(tool);
                std::fs::write(&file, "#!/bin/sh\n").unwrap();
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let theirs = home.join("theirs");
        let posix = format!("export PATH=\"{}:$PATH\"\n", theirs.display());
        std::fs::write(home.join(".zshrc"), &posix).unwrap();
        std::fs::write(home.join(".bash_profile"), &posix).unwrap();
        let fish = home.join(".config/fish");
        std::fs::create_dir_all(&fish).unwrap();
        std::fs::write(
            fish.join("config.fish"),
            format!("set -gx PATH '{}' $PATH\n", theirs.display()),
        )
        .unwrap();
        let path = format!("{}:/usr/bin:/bin", home.join("project").display());
        let shells = [
            "/bin/bash",
            "/bin/zsh",
            "/opt/homebrew/bin/fish",
            "/usr/bin/fish",
        ];
        for shell in shells.into_iter().filter(|s| Path::new(s).is_file()) {
            let mut launch = launch(shell, &home, &path);
            launch.env.insert(
                "XDG_CONFIG_HOME".into(),
                home.join(".config").display().to_string(),
            );
            let (pty, mut events) = Pty::start(&launch, SIZE).unwrap();
            pty.write(b"command -v erl; command -v elixir; echo do''ne\r".to_vec());
            let text = read_until(&pty, &mut events, |t| t.contains("done"));
            for tool in ["erl", "elixir"] {
                let want = home.join("project").join(tool);
                assert!(text.contains(want.to_str().unwrap()), "{shell}: {text}");
            }
        }
    }
}
