//! A shell the perf probes launch, read line by line from its stderr. A shell that exits
//! before the probe sees what it waits for is an error that carries the shell's last lines,
//! so a launch failure reads as its real cause, not as a timeout. Dropping it kills the shell
//! and removes the sockets the shell named, which a killed shell cannot remove itself.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

const TAIL: usize = 20;
const LEFT_BEHIND: [&str; 2] = ["beamarium: socket_dir ", "beamarium: window_socket "];

pub struct ShellProcess {
    pub child: Child,
    lines: mpsc::Receiver<String>,
    tail: VecDeque<String>,
    left_behind: Vec<PathBuf>,
}

impl ShellProcess {
    pub fn spawn(cmd: &mut Command) -> Result<ShellProcess, String> {
        let mut child = cmd
            .stderr(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|e| format!("{}: {e}", cmd.get_program().display()))?;
        let stderr = child.stderr.take().expect("stderr is piped");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        Ok(ShellProcess {
            child,
            lines,
            tail: VecDeque::new(),
            left_behind: Vec::new(),
        })
    }

    /// The next stderr line, or `None` once `deadline` passes.
    pub fn next_line(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self
                .lines
                .recv_timeout(left.min(Duration::from_millis(200)))
            {
                Ok(line) => return Ok(Some(self.keep(line))),
                Err(RecvTimeoutError::Disconnected) => return Err(self.exited()),
                Err(RecvTimeoutError::Timeout) => {
                    // The core inherits stderr, so the pipe can outlive the shell.
                    if matches!(self.child.try_wait(), Ok(Some(_))) {
                        return Err(self.exited());
                    }
                    if left.is_zero() {
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// An error if the shell has exited.
    pub fn alive(&mut self) -> Result<(), String> {
        while let Ok(line) = self.lines.try_recv() {
            self.keep(line);
        }
        match self.child.try_wait() {
            Ok(Some(_)) => Err(self.exited()),
            _ => Ok(()),
        }
    }

    fn keep(&mut self, line: String) -> String {
        if let Some(path) = LEFT_BEHIND.iter().find_map(|p| line.strip_prefix(p)) {
            self.left_behind.push(path.into());
        }
        if self.tail.len() == TAIL {
            self.tail.pop_front();
        }
        self.tail.push_back(line.clone());
        line
    }

    fn exited(&mut self) -> String {
        let status = self.child.wait().map(|s| s.to_string()).unwrap_or_default();
        while let Ok(line) = self.lines.recv_timeout(Duration::from_millis(100)) {
            self.keep(line);
        }
        let tail: Vec<_> = self.tail.iter().map(String::as_str).collect();
        format!(
            "the shell exited early ({status}); its last stderr lines:\n  {}",
            tail.join("\n  ")
        )
    }
}

impl Drop for ShellProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        while let Ok(line) = self.lines.try_recv() {
            self.keep(line);
        }
        for path in &self.left_behind {
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shell_that_exits_early_names_its_stderr() {
        let mut shell = ShellProcess::spawn(
            Command::new("sh")
                .arg("-c")
                .arg("echo 'beamarium: cannot take the lock: too long' >&2; exit 1"),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            shell.next_line(deadline).unwrap().as_deref(),
            Some("beamarium: cannot take the lock: too long")
        );
        let err = shell.next_line(deadline).unwrap_err();
        assert!(err.contains("exited early"), "{err}");
        assert!(err.contains("cannot take the lock: too long"), "{err}");
    }

    #[test]
    fn a_shell_whose_stderr_outlives_it_still_counts_as_exited() {
        let mut shell = ShellProcess::spawn(
            Command::new("sh")
                .arg("-c")
                .arg("echo gone >&2; sleep 3 & exit 1"),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        shell.next_line(deadline).unwrap();
        let err = shell.next_line(deadline).unwrap_err();
        assert!(err.contains("gone"), "{err}");
        assert!(Instant::now() < deadline);
    }

    #[test]
    fn dropping_a_shell_removes_the_socket_it_named() {
        let socket = std::env::temp_dir().join(format!("bm-sp-{}.sock", std::process::id()));
        std::fs::write(&socket, "").unwrap();
        let mut shell = ShellProcess::spawn(Command::new("sh").arg("-c").arg(format!(
            "echo 'beamarium: window_socket {}' >&2; exec sleep 5",
            socket.display()
        )))
        .unwrap();
        shell
            .next_line(Instant::now() + Duration::from_secs(10))
            .unwrap();
        drop(shell);
        assert!(!socket.exists());
    }
}
