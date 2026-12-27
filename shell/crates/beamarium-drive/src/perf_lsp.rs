//! `beamarium-drive run perf-lsp-ready`: time from opening a workspace to the language
//! server's `Ready`, and from killing the server to `Ready` again, read from the `lsp`
//! lines the shell's clients log. Each fixture is copied to a scratch folder and opened once
//! before the timed runs, so Expert's `.expert/` and engine caches are warm and the repo
//! stays clean. Both servers run from `path:` sources, so nothing downloads.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{Resolved, ServerKind, Settings, Source};

use crate::fake_releases::{FakeReleases, Mode};
use crate::shell_process::ShellProcess;

pub const USAGE: &str = "usage: beamarium-drive run perf-lsp-ready [--bin <debug beamarium>]
           [--runs <n>] [--expert <file>] [--elp <file>]
  --expert and --elp default to the managed installs in the data dir";

const EXPERT_BUDGET_MS: u64 = 5000;
const ELP_BUDGET_MS: u64 = 3000;
const CRASH_BUDGET_MS: u64 = 4000;
const WAIT: Duration = Duration::from_secs(180);

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn median(mut v: Vec<u64>) -> u64 {
    v.sort_unstable();
    let mid = v.len() / 2;
    if v.len().is_multiple_of(2) {
        (v[mid - 1] + v[mid]) / 2
    } else {
        v[mid]
    }
}

/// `Ready` from one `beamarium: lsp <server> ready pid=<pid> unix_ms=<ms>` line.
fn ready(line: &str, server: &str) -> Option<(u32, u64)> {
    let rest = line.strip_prefix(&format!("beamarium: lsp {server} ready "))?;
    let mut pid = None;
    let mut ms = None;
    for field in rest.split_whitespace() {
        match field.split_once('=') {
            Some(("pid", v)) => pid = v.parse().ok(),
            Some(("unix_ms", v)) => ms = v.parse().ok(),
            _ => {}
        }
    }
    Some((pid?, ms?))
}

struct Shell {
    process: ShellProcess,
    pids: Vec<u32>,
}

impl Shell {
    fn launch(bin: &Path, folder: &Path, data: &Path, releases: &str) -> Result<Shell, String> {
        let process = ShellProcess::spawn(
            Command::new(bin)
                .arg("--core-dev")
                .arg(repo().join("core"))
                .arg(folder)
                .env("BEAMARIUM_DATA_DIR", data)
                .env("BEAMARIUM_RELEASES_URL", releases),
        )?;
        Ok(Shell {
            process,
            pids: Vec::new(),
        })
    }

    fn next_ready(&mut self, server: &str) -> Result<(u32, u64), String> {
        let deadline = Instant::now() + WAIT;
        while let Some(line) = self.process.next_line(deadline)? {
            if let Some((pid, ms)) = ready(&line, server) {
                self.pids.push(pid);
                return Ok((pid, ms));
            }
            if line.contains(&format!("beamarium: {server} stopped")) {
                return Err(line);
            }
        }
        Err(format!("no {server} ready within {} s", WAIT.as_secs()))
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.process.child.kill();
        let _ = self.process.child.wait();
        // A killed shell cannot stop its servers; each runs in its own process group.
        for pid in &self.pids {
            // SAFETY: kill(2) on a process group this probe's shell started.
            unsafe { libc::kill(-(*pid as i32), libc::SIGKILL) };
        }
    }
}

struct Fixture {
    kind: ServerKind,
    name: &'static str,
    exe: PathBuf,
    budget: u64,
}

fn managed(kind: ServerKind) -> Option<PathBuf> {
    let store = beamarium_servers::default_store()?;
    store.installed(kind).into_iter().find_map(|id| {
        match store.resolve(
            id,
            &Source::Managed {
                channel: Default::default(),
            },
        ) {
            Resolved::Ready { exe, .. } => Some(exe),
            _ => None,
        }
    })
}

fn measure(
    bin: &Path,
    fixture: &Fixture,
    scratch: &Path,
    releases: &str,
    runs: usize,
) -> Result<(u64, u64), String> {
    let server = fixture.kind.key();
    let folder = scratch.join(fixture.name);
    let status = Command::new("cp")
        .arg("-R")
        .arg(repo().join("fixtures").join(fixture.name))
        .arg(&folder)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("cannot copy {}", fixture.name));
    }
    let data = scratch.join(format!("data-{server}"));
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    let mut settings = Settings::load(data.join("settings.json"));
    settings.set_source(fixture.kind, SourceSetting::Path(Some(fixture.exe.clone())));
    settings.save().map_err(|e| e.to_string())?;

    println!("{server} on {}: {}", fixture.name, fixture.exe.display());
    let mut warm = Shell::launch(bin, &folder, &data, releases)?;
    warm.next_ready(server)?;
    // Expert builds `.expert/` after `Ready`; give the warm-up run time to finish it.
    thread::sleep(Duration::from_secs(if server == "expert" { 15 } else { 3 }));
    drop(warm);

    let (mut opens, mut crashes) = (Vec::new(), Vec::new());
    for run in 1..=runs {
        thread::sleep(Duration::from_millis(500));
        let launched = now_ms();
        let mut shell = Shell::launch(bin, &folder, &data, releases)?;
        let (pid, ms) = shell.next_ready(server)?;
        let open = ms.saturating_sub(launched);
        // SAFETY: kill(2) on the server this run's shell started.
        unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        let killed = now_ms();
        let (_, again) = shell.next_ready(server)?;
        let crash = again.saturating_sub(killed);
        println!("  run {run:2}  open to ready {open:5} ms  crash to ready {crash:5} ms");
        opens.push(open);
        crashes.push(crash);
    }
    let (open, crash) = (median(opens), median(crashes));
    println!(
        "{server} median open to ready {open} ms (budget {} ms), crash to ready {crash} ms (budget {CRASH_BUDGET_MS} ms)",
        fixture.budget
    );
    Ok((open, crash))
}

pub fn main(words: &[&str]) -> Result<(), String> {
    let mut bin = repo().join("shell/target/debug/beamarium");
    let mut runs = 10;
    let mut expert = None;
    let mut elp = None;
    let mut it = words.iter();
    while let Some(word) = it.next() {
        let mut value = || it.next().copied().ok_or_else(|| USAGE.to_string());
        match *word {
            "--bin" => bin = value()?.into(),
            "--runs" => runs = value()?.parse().map_err(|_| USAGE)?,
            "--expert" => expert = Some(PathBuf::from(value()?)),
            "--elp" => elp = Some(PathBuf::from(value()?)),
            _ => return Err(USAGE.into()),
        }
    }
    let exe = |given: Option<PathBuf>, kind: ServerKind| {
        given
            .or_else(|| managed(kind))
            .ok_or_else(|| format!("no {} install; pass --{}", kind.name(), kind.key()))
    };
    let fixtures = [
        Fixture {
            kind: ServerKind::Expert,
            name: "toy_mix",
            exe: exe(expert, ServerKind::Expert)?,
            budget: EXPERT_BUDGET_MS,
        },
        Fixture {
            kind: ServerKind::Elp,
            name: "toy_rebar3",
            exe: exe(elp, ServerKind::Elp)?,
            budget: ELP_BUDGET_MS,
        },
    ];

    // Answers any release check locally, so no launch reaches GitHub.
    let releases = FakeReleases::start(0, Mode::default(), 0).map_err(|e| e.to_string())?;
    let scratch = std::env::temp_dir().join(format!("bm-perf-lsp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    println!("trunk has no language server clients; these are absolute budgets");
    let mut pass = true;
    for fixture in &fixtures {
        let result = measure(&bin, fixture, &scratch, &releases.url, runs);
        let (open, crash) = result.inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&scratch);
        })?;
        pass &= open <= fixture.budget && crash <= CRASH_BUDGET_MS;
    }
    let _ = std::fs::remove_dir_all(&scratch);
    println!("{}", if pass { "PASS" } else { "FAIL" });
    if pass {
        Ok(())
    } else {
        Err("perf-lsp-ready failed its budget".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_lines_give_pid_and_time() {
        let line = "beamarium: lsp expert ready pid=42 unix_ms=1796360857139";
        assert_eq!(ready(line, "expert"), Some((42, 1796360857139)));
        assert_eq!(ready(line, "elp"), None);
        assert_eq!(
            ready("beamarium: lsp expert starting pid=0 unix_ms=1", "expert"),
            None
        );
    }
}
