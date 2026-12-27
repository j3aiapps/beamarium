//! The E4 perf probe. In an open Elixir file it breaks and fixes one line 20 times, then asks
//! for completions after `Enum.` 20 times. The shell's part of each diagnostic is the
//! keystroke to the server getting that text, plus the server's message arriving to the
//! frame that shows it. Its part of each completion is the editor's request to the frame that
//! shows the menu, less the server's time for that same request.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::{REPLY_TIMEOUT, request};

/// Beamarium's median time on top of the server's.
const DIAGNOSTICS_BUDGET_MS: f64 = 20.0;
const COMPLETION_BUDGET_MS: f64 = 16.0;
const CYCLES: usize = 20;
/// How long a server may take to publish or answer before the probe gives up.
const WAIT: Duration = Duration::from_secs(20);

pub fn main(socket: &Path, file: &str) -> Result<(), String> {
    let ask = |line: &str| request(socket, line, REPLY_TIMEOUT);
    let editor = || -> Result<serde_json::Value, String> {
        serde_json::from_str(&ask("query editor")?).map_err(|e| e.to_string())
    };
    let active =
        |key: &str| -> Result<serde_json::Value, String> { Ok(editor()?["active"][key].clone()) };
    let wait = |what: &str, done: &dyn Fn() -> Result<bool, String>| -> Result<(), String> {
        let deadline = Instant::now() + WAIT;
        while !done()? {
            if Instant::now() > deadline {
                return Err(format!("no {what} within {} s", WAIT.as_secs()));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    };
    ask("activate")?;
    ask(&format!("open {file}"))?;
    wait("open file", &|| Ok(!active("len")?.is_null()))?;
    let diagnostics =
        || -> Result<usize, String> { Ok(active("diagnostics")?.as_array().map_or(0, Vec::len)) };
    // A file the server has checked shows its diagnostics; the probe needs a clean start.
    thread::sleep(Duration::from_secs(1));
    if diagnostics()? != 0 {
        return Err(format!("{file} has diagnostics before the probe breaks it"));
    }
    ask("lang reset")?;
    for _ in 0..CYCLES {
        ask("goto 0 0")?;
        ask("type x(")?;
        wait("diagnostic after the break", &|| Ok(diagnostics()? > 0))?;
        ask("key backspace")?;
        ask("key backspace")?;
        wait("cleared diagnostic after the fix", &|| {
            Ok(diagnostics()? == 0)
        })?;
    }
    for _ in 0..CYCLES {
        ask("goto 1 0")?;
        ask("type Enum.")?;
        wait("completion menu", &|| {
            let menu = active("completion")?;
            Ok(menu["open"] == true
                && menu["labels"].as_array().is_some_and(|l| {
                    l.iter()
                        .any(|l| l.as_str().is_some_and(|l| l.starts_with("map")))
                }))
        })?;
        ask("key escape")?;
        for _ in 0.."Enum.".len() {
            ask("key backspace")?;
        }
        thread::sleep(Duration::from_millis(200));
    }
    thread::sleep(Duration::from_millis(300));
    let report = editor()?;
    let ms = |key: &str, stat: &str| report[key][stat].as_f64().unwrap_or(f64::NAN);
    let count = |key: &str| report[key]["count"].as_u64().unwrap_or(0);
    let diagnostics_added = ms("diagnostics_ms", "p50");
    let completion_added = ms("completion_added_ms", "p50");
    println!(
        "perf-diagnostics diagnostics={} added_p50_ms={diagnostics_added:.2} added_max_ms={:.2} \
         server_p50_ms={:.1} completions={} added_p50_ms={completion_added:.2} \
         added_max_ms={:.2} total_p50_ms={:.1} server_p50_ms={:.1}",
        count("diagnostics_ms"),
        ms("diagnostics_ms", "max"),
        ms("diagnostics_server_ms", "p50"),
        count("completion_added_ms"),
        ms("completion_added_ms", "max"),
        ms("completion_ms", "p50"),
        ms("completion_server_ms", "p50"),
    );
    let mut failures = Vec::new();
    if count("diagnostics_ms") < CYCLES as u64 {
        failures.push("fewer diagnostics were painted than cycles ran".to_string());
    }
    if count("completion_added_ms") < CYCLES as u64 {
        failures.push("fewer completion menus were painted than requests ran".to_string());
    }
    if diagnostics_added.is_nan() || diagnostics_added > DIAGNOSTICS_BUDGET_MS {
        failures.push(format!(
            "diagnostics added {diagnostics_added:.2} ms median, over {DIAGNOSTICS_BUDGET_MS} ms"
        ));
    }
    if completion_added.is_nan() || completion_added > COMPLETION_BUDGET_MS {
        failures.push(format!(
            "completion added {completion_added:.2} ms median, over {COMPLETION_BUDGET_MS} ms"
        ));
    }
    if failures.is_empty() {
        println!("perf-diagnostics PASS");
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}
