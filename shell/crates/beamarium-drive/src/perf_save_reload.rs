//! The E7 perf probe, on a shell whose project node is up or can be started.
//!
//! Opens `path`, then 20 times, at least 1.2 s apart, swaps `a` for `b` (or back) and presses
//! Cmd-S, and reads the shell's time from the Save action to the painted reload toast. It also
//! reads the compile subprocess's time and the node's load time that the core reported for
//! each save, so the report says how much of the total the compile took.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::perf_runtime::wait;
use crate::{REPLY_TIMEOUT, request};

const CYCLES: usize = 20;
/// The least time between two saves, about as long as a person takes to edit between them.
const SAVE_GAP: Duration = Duration::from_millis(1_200);

pub fn main(socket: &Path, path: &str, a: &str, b: &str, budget: &str) -> Result<(), String> {
    let budget: f64 = budget
        .parse()
        .map_err(|_| format!("bad budget {budget:?}, want milliseconds"))?;
    let ask = |line: &str| request(socket, line, REPLY_TIMEOUT);
    ask("activate")?;

    let state = wait(socket, Duration::from_secs(60), "node state", |s| {
        s["state"]["state"].is_string()
    })?;
    if state["buttons"]
        .as_array()
        .is_some_and(|b| b.contains(&"start".into()))
    {
        ask("runtime press start")?;
    }
    wait(socket, Duration::from_secs(300), "node up", |s| {
        s["state"]["state"] == "up"
    })?;

    ask(&format!("open {path}"))?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let open = |editor: Value| {
        editor["tabs"].as_array().is_some_and(|tabs| {
            tabs.iter().any(|t| {
                t["active"] == true && t["path"].as_str().is_some_and(|p| p.ends_with(path))
            })
        })
    };
    while !open(editor(socket)?) {
        if Instant::now() > deadline {
            return Err(format!("{path} did not open"));
        }
        thread::sleep(Duration::from_millis(20));
    }

    let (mut totals, mut compiles, mut loads) = (vec![], vec![], vec![]);
    let mut last_save: Option<Instant> = None;
    let mut flipped = false;
    for cycle in 1..=CYCLES {
        if let Some(gap) = last_save.and_then(|at| SAVE_GAP.checked_sub(at.elapsed())) {
            thread::sleep(gap);
        }
        // A run that stopped halfway leaves `b` in the file, so the next one starts from it.
        let (a, b) = if flipped { (b, a) } else { (a, b) };
        let (from, to) = if cycle % 2 == 1 { (a, b) } else { (b, a) };
        let before = hotload(socket)?["last_saved_version"].as_u64();
        if let Err(e) = ask(&format!("replace {}", json!({"old": from, "new": to}))) {
            if cycle > 1 || flipped {
                return Err(e);
            }
            flipped = true;
            ask(&format!("replace {}", json!({"old": to, "new": from})))?;
        }
        ask("key cmd-s")?;
        last_save = Some(Instant::now());
        // The sample is the one for the version this save wrote, so a toast for an earlier
        // save is never charged to this one.
        let deadline = Instant::now() + Duration::from_secs(60);
        let (after, total) = loop {
            let state = hotload(socket)?;
            let saved = state["last_saved_version"]
                .as_u64()
                .filter(|v| Some(*v) != before);
            let sample = saved.and_then(|v| {
                let versions = state["save_to_toast_versions"].as_array()?;
                let at = versions.iter().rposition(|s| s.as_u64() == Some(v))?;
                state["save_to_toast_ms"][at].as_f64()
            });
            if let Some(total) = sample {
                break (state, total);
            }
            if Instant::now() > deadline {
                return Err(format!("no reload toast for save {cycle}; last: {state}"));
            }
            thread::sleep(Duration::from_millis(5));
        };
        let toast = after["last_toast"].as_str().unwrap_or_default();
        if !toast.starts_with("Reloaded") {
            return Err(format!("save {cycle} showed {toast:?}, not a reload"));
        }
        let last = |key: &str| after[key].as_array().and_then(|v| v.last()?.as_f64());
        let compile = last("compile_ms").unwrap_or_default();
        let load = last("load_ms").unwrap_or_default();
        println!(
            "save {cycle}: Cmd-S to toast {total:.1} ms, compile {compile:.0} ms, load {load:.0} ms, {toast:?}"
        );
        totals.push(total);
        compiles.push(compile);
        loads.push(load);
    }

    let (total, compile, load) = (median(totals), median(compiles), median(loads));
    println!(
        "Cmd-S to reload toast: median {total:.1} ms, budget {budget:.0} ms; compile subprocess \
         median {compile:.0} ms ({:.0}% of the total); load median {load:.0} ms",
        compile / total * 100.0
    );
    if total > budget {
        return Err(format!("median {total:.1} ms exceeds {budget:.0} ms"));
    }
    Ok(())
}

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn hotload(socket: &Path) -> Result<Value, String> {
    serde_json::from_str(&request(socket, "query hotload", REPLY_TIMEOUT)?)
        .map_err(|e| e.to_string())
}

fn editor(socket: &Path) -> Result<Value, String> {
    serde_json::from_str(&request(socket, "query editor", REPLY_TIMEOUT)?)
        .map_err(|e| e.to_string())
}
