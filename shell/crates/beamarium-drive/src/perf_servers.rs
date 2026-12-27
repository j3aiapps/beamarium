//! `beamarium-drive run perf-servers`: first paint while an update check waits on a slow
//! release server, and the longest main-thread stall while a 43 MB install downloads,
//! verifies, and runs. The stall comes from a main-thread timer, which runs whether or not
//! the window draws; frame counts are printed beside it to show whether it drew. Needs a
//! debug shell, since release builds ignore `BEAMARIUM_RELEASES_URL`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use beamarium_servers::http::Ureq;
use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{
    Channel, Platform, Releases, ServerId, ServerKind, Settings, Source, Store,
};

use crate::fake_releases::{EXPERT_SIZE, FakeReleases, Mode};
use crate::shell_process::ShellProcess;
use crate::{REPLY_TIMEOUT, request};

const FIRST_PAINT_SLACK_MS: u64 = 20;
const STALL_BUDGET_MS: f64 = 32.0;

pub const USAGE: &str = "usage: beamarium-drive run perf-servers [--bin <debug beamarium>]
           [--baseline-bin <trunk beamarium>] [--runs <n>] [--installs <n>] [<folder>]";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bm-perf-servers-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

struct Shell {
    process: ShellProcess,
}

impl Shell {
    fn launch(
        bin: &Path,
        folder: &Path,
        data: &Path,
        releases: &str,
        socket: Option<&Path>,
    ) -> Result<Shell, String> {
        let mut cmd = Command::new(bin);
        cmd.arg("--core-dev").arg(repo().join("core"));
        if let Some(socket) = socket {
            cmd.arg("--automation").arg(socket);
        }
        cmd.arg(folder)
            .env("BEAMARIUM_DATA_DIR", data)
            .env("BEAMARIUM_RELEASES_URL", releases);
        Ok(Shell {
            process: ShellProcess::spawn(&mut cmd)?,
        })
    }

    /// Milliseconds from `launched` to the shell's `first_frame` milestone.
    fn first_frame(&mut self, launched: u64) -> Result<u64, String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        while let Some(line) = self.process.next_line(deadline)? {
            if line.starts_with("beamarium: first_frame ") {
                let ms = line
                    .rsplit_once("unix_ms=")
                    .and_then(|(_, ms)| ms.parse::<u64>().ok())
                    .ok_or("first_frame without a stamp")?;
                return Ok(ms.saturating_sub(launched));
            }
        }
        Err("no first_frame within 60 s".into())
    }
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

fn first_paints(
    bin: &Path,
    folder: &Path,
    data: &Path,
    releases: &str,
    runs: usize,
) -> Result<Vec<u64>, String> {
    let mut paints = Vec::new();
    for run in 1..=runs {
        let launched = now_ms();
        let mut shell = Shell::launch(bin, folder, data, releases, None)?;
        let ms = shell.first_frame(launched)?;
        println!("  run {run:2}  first_paint {ms:4} ms");
        paints.push(ms);
        drop(shell);
        thread::sleep(Duration::from_millis(500));
    }
    Ok(paints)
}

fn wait_for(
    shell: &mut Shell,
    socket: &Path,
    query: &str,
    what: &str,
    done: impl Fn(&str) -> bool,
) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = String::new();
    while Instant::now() < deadline {
        shell.process.alive()?;
        if let Ok(reply) = request(socket, &format!("query {query}"), REPLY_TIMEOUT) {
            if done(&reply) {
                return Ok(reply);
            }
            last = reply;
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(format!("no {what} within 120 s; last {query}: {last}"))
}

struct Install {
    stall_ms: f64,
    frame_ms: f64,
}

fn install_once(bin: &Path, folder: &Path, releases: &str, run: usize) -> Result<Install, String> {
    let data = scratch(&format!("install-{run}"));
    let socket = data.join("drive.sock");
    let mut shell = Shell::launch(bin, folder, &data, releases, Some(&socket))?;
    wait_for(&mut shell, &socket, "prompt", "download prompt", |p| {
        p.starts_with("Download Expert")
    })?;
    request(&socket, "frames start", REPLY_TIMEOUT)?;
    thread::sleep(Duration::from_millis(300));
    request(&socket, "press expert download", REPLY_TIMEOUT)?;
    // Once installed, the item shows the started server's status, which can replace
    // `installed` before a poll sees it. The fake binary exits, so it ends at `stopped`.
    wait_for(&mut shell, &socket, "servers", "install", |s| {
        [
            "Expert 0.2.4 installed",
            "Expert starting",
            "Expert ready",
            "Expert restarting",
            "Expert stopped",
        ]
        .iter()
        .any(|text| s.contains(text))
    })?;
    let frames = request(&socket, "query frames", REPLY_TIMEOUT)?;
    drop(shell);
    let _ = std::fs::remove_dir_all(&data);
    let frames: serde_json::Value = serde_json::from_str(&frames).map_err(|e| e.to_string())?;
    let number = |key: &str| {
        frames[key]
            .as_f64()
            .ok_or_else(|| format!("frames without {key}"))
    };
    let install = Install {
        stall_ms: number("stall_max_ms")?,
        frame_ms: number("max_ms")?,
    };
    println!(
        "  install {run}  stall {:.1} ms over {} ticks  frames {} at {:.0} fps  longest frame {:.1} ms",
        install.stall_ms,
        frames["stall_ticks"],
        frames["count"],
        number("fps")?,
        install.frame_ms,
    );
    Ok(install)
}

pub fn main(words: &[&str]) -> Result<(), String> {
    let mut bin = repo().join("shell/target/debug/beamarium");
    let mut baseline = None;
    let mut runs = 10;
    let mut installs = 5;
    let mut folder = repo().join("fixtures/toy_mix");
    let mut it = words.iter();
    while let Some(word) = it.next() {
        let mut value = || it.next().copied().ok_or_else(|| USAGE.to_string());
        match *word {
            "--bin" => bin = value()?.into(),
            "--baseline-bin" => baseline = Some(PathBuf::from(value()?)),
            "--runs" => runs = value()?.parse().map_err(|_| USAGE)?,
            "--installs" => installs = value()?.parse().map_err(|_| USAGE)?,
            path if !path.starts_with("--") => folder = path.into(),
            _ => return Err(USAGE.into()),
        }
    }
    let folder = folder.canonicalize().map_err(|e| e.to_string())?;

    // A data dir with Expert installed, so every launch starts an update check that the
    // release server answers only after 2 s.
    let slow = FakeReleases::start(0, Mode::default(), 0).map_err(|e| e.to_string())?;
    let data = scratch("first-paint");
    let store = Store::new(
        data.join("servers"),
        Releases::new(&slow.url),
        Platform::current().ok_or("unsupported platform")?,
        Box::new(Ureq::default()),
    );
    let managed = Source::Managed {
        channel: Channel::Stable,
    };
    store
        .check_updates(ServerId::Expert, &managed, &mut |_| {})
        .map_err(|e| e.to_string())?;
    let mut settings = Settings::load(data.join("settings.json"));
    settings.set_source(ServerKind::Expert, SourceSetting::Managed);
    settings.save().map_err(|e| e.to_string())?;
    slow.publish("expert", "0.2.5", false);
    slow.set_mode(Mode {
        delay_ms: 2000,
        ..Mode::default()
    });

    println!("first paint, release server delayed 2 s: {}", bin.display());
    let head = first_paints(&bin, &folder, &data, &slow.url, runs)?;
    let head_median = median(head.clone());
    println!(
        "head      median {head_median} ms  max {} ms",
        head.iter().max().unwrap()
    );
    let mut pass = true;
    if let Some(baseline) = &baseline {
        println!("first paint, baseline: {}", baseline.display());
        let base = first_paints(baseline, &folder, &data, &slow.url, runs)?;
        let base_median = median(base.clone());
        println!(
            "baseline  median {base_median} ms  max {} ms",
            base.iter().max().unwrap()
        );
        let over = head_median.saturating_sub(base_median);
        println!("head - baseline {over} ms  budget {FIRST_PAINT_SLACK_MS} ms");
        pass &= over <= FIRST_PAINT_SLACK_MS;
    }
    drop(slow);
    let _ = std::fs::remove_dir_all(&data);

    let fast = FakeReleases::start(0, Mode::default(), EXPERT_SIZE).map_err(|e| e.to_string())?;
    println!("install a {EXPERT_SIZE}-byte Expert with the stall and frame timers running");
    let (mut stall, mut frame): (f64, f64) = (0.0, 0.0);
    for run in 1..=installs {
        let install = install_once(&bin, &folder, &fast.url, run)?;
        stall = stall.max(install.stall_ms);
        frame = frame.max(install.frame_ms);
    }
    let downloads = fast.asset_log().len();
    println!("asset requests {downloads} for {installs} installs");
    pass &= downloads == installs;
    println!("longest frame {frame:.1} ms (shown, not judged: a covered window does not draw)");
    println!("longest main-thread stall {stall:.1} ms  budget {STALL_BUDGET_MS} ms");
    pass &= stall <= STALL_BUDGET_MS;
    println!("{}", if pass { "PASS" } else { "FAIL" });
    if pass {
        Ok(())
    } else {
        Err("perf-servers failed its budget".into())
    }
}
