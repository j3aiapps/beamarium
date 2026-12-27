//! Launches a release shell repeatedly and reports launch-to-first-frame and
//! launch-to-`Core connected` from the milestones the shell logs on stderr.

use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FIRST_FRAME_BUDGET_MS: u64 = 400;
const CONNECTED_BUDGET_MS: u64 = 1500;

const USAGE: &str = "usage: perf_boot [--runs <n>] [--bin <beamarium>] [<folder>]";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

struct Boot {
    launched: u64,
    first_frame: u64,
    connected: u64,
}

fn boot(bin: &Path, folder: &Path) -> Result<Boot, String> {
    let launched = now_ms();
    let mut child = Command::new(bin)
        .arg("--core-dev")
        .arg(repo().join("core"))
        .arg(folder)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", bin.display()))?;
    let result = read_milestones(&mut child, launched);
    let _ = child.kill();
    let _ = child.wait();
    let (boot, socket_dir) = result?;
    // A killed shell cannot remove its socket directory, so the probe does.
    let _ = std::fs::remove_dir_all(socket_dir);
    Ok(boot)
}

fn read_milestones(child: &mut Child, launched: u64) -> Result<(Boot, PathBuf), String> {
    let stderr = child.stderr.take().expect("stderr is piped");
    let (mut launched_ms, mut first_frame, mut connected, mut socket_dir) =
        (None, None, None, None);
    for line in BufReader::new(stderr).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let stamp = || {
            line.rsplit_once("unix_ms=")
                .and_then(|(_, ms)| ms.parse::<u64>().ok())
                .map(|ms| ms.saturating_sub(launched))
        };
        if let Some(dir) = line.strip_prefix("beamarium: socket_dir ") {
            socket_dir = Some(PathBuf::from(dir));
        } else if line.starts_with("beamarium: launched ") {
            launched_ms = stamp();
        } else if line.starts_with("beamarium: first_frame ") {
            first_frame = stamp();
        } else if line.starts_with("beamarium: core_connected ") {
            connected = stamp();
        }
        if let (Some(launched), Some(first_frame), Some(connected), Some(dir)) =
            (launched_ms, first_frame, connected, &socket_dir)
        {
            let boot = Boot {
                launched,
                first_frame,
                connected,
            };
            return Ok((boot, dir.clone()));
        }
    }
    Err("the shell exited before logging first_frame and core_connected".into())
}

fn median_max(mut v: Vec<u64>) -> (u64, u64) {
    v.sort_unstable();
    let mid = v.len() / 2;
    let median = if v.len().is_multiple_of(2) {
        (v[mid - 1] + v[mid]) / 2
    } else {
        v[mid]
    };
    (median, v[v.len() - 1])
}

fn main() -> ExitCode {
    let mut runs = 10;
    let mut bin = repo().join("shell/target/release/beamarium");
    let mut folder = repo().join("fixtures/toy_mix");
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--runs", Some(n)) if n.parse::<usize>().is_ok_and(|n| n > 0) => {
                runs = n.parse().unwrap()
            }
            ("--bin", Some(path)) => bin = path.into(),
            (path, None) if !path.starts_with("--") => folder = path.into(),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    let mut boots = Vec::new();
    for run in 1..=runs {
        match boot(&bin, &folder) {
            Ok(b) => {
                println!(
                    "run {run:2}  main {:4} ms  first_frame {:4} ms  core_connected {:5} ms",
                    b.launched, b.first_frame, b.connected
                );
                boots.push(b);
            }
            Err(e) => {
                eprintln!("run {run}: {e}");
                return ExitCode::FAILURE;
            }
        }
        thread::sleep(Duration::from_millis(500));
    }

    let (main_median, main_max) = median_max(boots.iter().map(|b| b.launched).collect());
    let (ff_median, ff_max) = median_max(boots.iter().map(|b| b.first_frame).collect());
    let (cc_median, cc_max) = median_max(boots.iter().map(|b| b.connected).collect());
    println!("main            median {main_median} ms  max {main_max} ms");
    println!(
        "first_frame     median {ff_median} ms  max {ff_max} ms  budget {FIRST_FRAME_BUDGET_MS} ms"
    );
    println!(
        "core_connected  median {cc_median} ms  max {cc_max} ms  budget {CONNECTED_BUDGET_MS} ms"
    );
    if ff_median > FIRST_FRAME_BUDGET_MS || cc_median > CONNECTED_BUDGET_MS {
        println!("FAIL");
        return ExitCode::FAILURE;
    }
    println!("PASS");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::median_max;

    #[test]
    fn median_averages_the_middle_pair_of_an_even_count() {
        assert_eq!(median_max(vec![40, 10, 30, 20]), (25, 40));
        assert_eq!(median_max(vec![30, 10, 20]), (20, 30));
    }
}
