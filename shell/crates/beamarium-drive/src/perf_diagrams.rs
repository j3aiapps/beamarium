//! The E6 perf probe, on a shell whose project node runs `fixtures/many_procs`.
//!
//! It reads three numbers. The time a capped tree refresh costs on the node, which the agent
//! measures and every snapshot and diff carries. The time from a 500-vertex tree's snapshot
//! to the end of the paint that drew it, layout included. And the frame time while that tree
//! pans for 5 s.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::perf_runtime::wait as wait_runtime;
use crate::{REPLY_TIMEOUT, request};

const REFRESH_BUDGET_MS: f64 = 3.0;
const FIRST_PAINT_BUDGET_MS: f64 = 50.0;
const PAN_P95_BUDGET_MS: f64 = 16.0;
const REFRESHES: usize = 20;
const OPENS: usize = 10;
const BIG_PAGE: u32 = 500;

fn diagrams(socket: &Path) -> Result<Value, String> {
    serde_json::from_str(&request(socket, "query diagrams", REPLY_TIMEOUT)?)
        .map_err(|e| e.to_string())
}

/// The shown tab, once `done` holds for it.
fn wait_tab(
    socket: &Path,
    timeout: Duration,
    what: &str,
    done: impl Fn(&Value) -> bool,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let state = diagrams(socket)?;
        let shown = state["tabs"]
            .as_array()
            .and_then(|tabs| tabs.iter().find(|t| t["shown"] == true).cloned());
        if let Some(tab) = shown
            && done(&tab)
        {
            return Ok(tab);
        }
        if Instant::now() > deadline {
            return Err(format!("no {what} within {timeout:?}; last: {state}"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn close_all(socket: &Path) -> Result<(), String> {
    let n = diagrams(socket)?["tabs"].as_array().map_or(0, Vec::len);
    for _ in 0..n {
        request(socket, "diagram close 0", REPLY_TIMEOUT)?;
    }
    Ok(())
}

pub fn main(socket: &Path) -> Result<(), String> {
    let ask = |line: &str| request(socket, line, REPLY_TIMEOUT);
    // Every number is measured before any miss fails the run.
    let mut misses = vec![];
    ask("activate")?;
    wait_runtime(socket, Duration::from_secs(120), "node up", |s| {
        s["state"]["state"] == "up"
    })?;
    close_all(socket)?;

    ask("diagram open tree")?;
    let tab = wait_tab(socket, Duration::from_secs(60), "refreshes", |t| {
        t["seq"].as_u64() >= Some(REFRESHES as u64 + 2)
    })?;
    let costs: Vec<f64> = tab["perf"]["costs_us"]
        .as_array()
        .ok_or("no costs")?
        .iter()
        .take(REFRESHES)
        .filter_map(Value::as_f64)
        .map(|us| us / 1000.)
        .collect();
    println!(
        "tree of {} vertices, refresh costs on the node (ms): {costs:.2?}",
        tab["vertices"]
    );
    let refresh = report(
        "capped tree refresh on the node",
        costs,
        REFRESH_BUDGET_MS,
        &mut misses,
    )?;

    let mut paints = vec![];
    let mut layouts = vec![];
    for run in 1..=OPENS {
        close_all(socket)?;
        ask(&format!("diagram open tree - {BIG_PAGE}"))?;
        let tab = wait_tab(socket, Duration::from_secs(30), "500-vertex paint", |t| {
            t["vertices"].as_u64() >= Some(500) && t["perf"]["first_paint_ms"].is_number()
        })?;
        let paint = tab["perf"]["first_paint_ms"].as_f64().unwrap_or_default();
        let layout = tab["perf"]["layout_ms"].as_f64().unwrap_or_default();
        println!(
            "open {run}: {} vertices, layout {layout:.2} ms, snapshot to painted {paint:.1} ms, {} cards drawn",
            tab["vertices"], tab["drawn_cards"]
        );
        paints.push(paint);
        layouts.push(layout);
    }
    report(
        "layout of 500 vertices",
        layouts,
        FIRST_PAINT_BUDGET_MS,
        &mut misses,
    )?;
    let paint = report(
        "layout and first paint of 500 vertices",
        paints,
        FIRST_PAINT_BUDGET_MS,
        &mut misses,
    )?;

    ask("diagram panbench 5")?;
    thread::sleep(Duration::from_millis(500));
    let tab = wait_tab(socket, Duration::from_secs(15), "pan bench end", |t| {
        t["bench"] == false
    })?;
    let cpu = &tab["perf"]["frame_cpu_ms"];
    let interval = &tab["perf"]["frame_interval_ms"];
    println!(
        "pan 5 s over {} vertices: {} frames, frame time p50 {} p95 {} max {} ms, frame interval p50 {} p95 {} ms",
        tab["vertices"],
        cpu["count"],
        cpu["p50"],
        cpu["p95"],
        cpu["max"],
        interval["p50"],
        interval["p95"]
    );
    let p95 = cpu["p95"]
        .as_f64()
        .ok_or("no pan frames were timed; is the window drawing?")?;
    if cpu["count"].as_u64() < Some(100) {
        return Err(format!("only {} pan frames were drawn", cpu["count"]));
    }
    close_all(socket)?;
    println!(
        "summary: refresh median {refresh:.2} ms (budget {REFRESH_BUDGET_MS}), first paint median {paint:.1} ms (budget {FIRST_PAINT_BUDGET_MS}), pan p95 {p95:.2} ms (budget {PAN_P95_BUDGET_MS})"
    );
    if p95 > PAN_P95_BUDGET_MS {
        misses.push(format!(
            "pan frame p95 {p95:.2} ms exceeds {PAN_P95_BUDGET_MS} ms"
        ));
    }
    if misses.is_empty() {
        Ok(())
    } else {
        Err(misses.join("; "))
    }
}

/// Prints the median and max, and notes a miss when the median is over budget.
fn report(
    what: &str,
    mut samples: Vec<f64>,
    budget: f64,
    misses: &mut Vec<String>,
) -> Result<f64, String> {
    if samples.is_empty() {
        return Err(format!("no samples of {what}"));
    }
    samples.sort_by(f64::total_cmp);
    let median = samples[samples.len() / 2];
    let max = samples.last().copied().unwrap_or_default();
    println!("{what}: median {median:.2} ms, max {max:.2} ms, budget {budget} ms");
    if median > budget {
        misses.push(format!("{what} median {median:.2} ms exceeds {budget} ms"));
    }
    Ok(median)
}
