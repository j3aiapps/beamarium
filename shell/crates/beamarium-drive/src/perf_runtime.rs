//! The E5 perf probe, on a shell that shows one project's runtime panel.
//!
//! `start` presses Start ten times and reads the shell's time from the press to the first
//! painted process list, minus the project's own boot, which the core measures from the
//! node's spawn to its ready file. `refresh` presses Refresh twenty times and reads the time
//! from each list request to its painted reply.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{REPLY_TIMEOUT, request};

const START_BUDGET_MS: f64 = 300.0;
const REFRESH_BUDGET_MS: f64 = 100.0;
const STARTS: usize = 10;
const REFRESHES: usize = 20;

pub fn main(socket: &Path, what: &str) -> Result<(), String> {
    match what {
        "start" => starts(socket),
        "refresh" => refreshes(socket),
        _ => Err(format!("perf-runtime takes start or refresh, not {what:?}")),
    }
}

pub fn runtime(socket: &Path) -> Result<Value, String> {
    serde_json::from_str(&request(socket, "query runtime", REPLY_TIMEOUT)?)
        .map_err(|e| e.to_string())
}

/// Polls the panel until `done` holds, or fails after `timeout` with the last state.
pub fn wait(
    socket: &Path,
    timeout: Duration,
    what: &str,
    done: impl Fn(&Value) -> bool,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let state = runtime(socket)?;
        if done(&state) {
            return Ok(state);
        }
        if Instant::now() > deadline {
            return Err(format!("no {what} within {timeout:?}; last: {state}"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn starts(socket: &Path) -> Result<(), String> {
    let ask = |line: &str| request(socket, line, REPLY_TIMEOUT);
    ask("activate")?;
    let mut parts = vec![];
    for run in 1..=STARTS {
        wait(socket, Duration::from_secs(30), "Start button", |s| {
            s["buttons"]
                .as_array()
                .is_some_and(|b| b.contains(&"start".into()))
        })?;
        ask("runtime start")?;
        let shown = wait(socket, Duration::from_secs(120), "painted list", |s| {
            s["start_to_list_ms"].is_number() && s["list"]["count"].as_u64() > Some(0)
        })?;
        let total = shown["start_to_list_ms"].as_f64().unwrap_or_default();
        let boot = shown["state"]["boot_ms"]
            .as_f64()
            .ok_or("the node did not report its boot time")?;
        let part = total - boot;
        println!(
            "start {run}: press to list {total:.1} ms, project boot {boot:.0} ms, Beamarium {part:.1} ms"
        );
        parts.push(part);
        ask("runtime stop")?;
        wait(socket, Duration::from_secs(30), "stopped node", |s| {
            s["state"]["state"] == "stopped"
        })?;
    }
    report("Beamarium's part of start to list", parts, START_BUDGET_MS)
}

fn refreshes(socket: &Path) -> Result<(), String> {
    let ask = |line: &str| request(socket, line, REPLY_TIMEOUT);
    ask("activate")?;
    let first = wait(socket, Duration::from_secs(120), "process list", |s| {
        s["list"]["count"].as_u64() > Some(0)
    })?;
    println!(
        "{} processes on {}",
        first["list"]["total"], first["list"]["node"]
    );
    let mut times = vec![];
    for run in 1..=REFRESHES {
        let before = runtime(socket)?["refreshes"].as_u64().unwrap_or(0);
        ask("runtime refresh")?;
        let after = wait(socket, Duration::from_secs(10), "refreshed list", |s| {
            s["refreshes"].as_u64() > Some(before)
        })?;
        let ms = after["last_refresh_ms"].as_f64().unwrap_or_default();
        println!("refresh {run}: {ms:.1} ms, {} rows", after["list"]["count"]);
        times.push(ms);
        // The panel's own two-second refresh must not land inside the next sample.
        thread::sleep(Duration::from_millis(100));
    }
    report("10,000-process refresh", times, REFRESH_BUDGET_MS)
}

fn report(what: &str, mut samples: Vec<f64>, budget: f64) -> Result<(), String> {
    samples.sort_by(f64::total_cmp);
    let median = samples[samples.len() / 2];
    let max = samples.last().copied().unwrap_or_default();
    println!("{what}: median {median:.1} ms, max {max:.1} ms, budget {budget:.0} ms");
    if median > budget {
        return Err(format!(
            "{what} median {median:.1} ms exceeds {budget:.0} ms"
        ));
    }
    Ok(())
}
