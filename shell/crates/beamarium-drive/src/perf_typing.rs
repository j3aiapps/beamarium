//! The E3 perf probe. Opens a file from the tree, then types 1,000 characters at 20 per
//! second and reads each keystroke's latency to the next painted frame from the shell.
//!
//! Keys go through `-[NSApplication sendEvent:]` and gpui's `keyDown:` handler, as typing
//! does, so the frame is drawn right after the key rather than at the display's next
//! refresh. The probe also prints the main thread's own work per keystroke: dispatching it,
//! then rendering and painting the frame that shows it.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::{REPLY_TIMEOUT, request};

/// Keystroke to painted frame, p95.
const KEY_BUDGET_MS: f64 = 16.0;
/// File click to the first frame that shows it.
const OPEN_BUDGET_MS: f64 = 100.0;
const KEYS: usize = 1000;
const INTERVAL: Duration = Duration::from_millis(50);

pub fn main(socket: &Path, file: &str) -> Result<(), String> {
    let ask = |line: &str| request(socket, line, REPLY_TIMEOUT);
    let editor = || -> Result<serde_json::Value, String> {
        serde_json::from_str(&ask("query editor")?).map_err(|e| e.to_string())
    };
    ask("activate")?;
    // The tree shows the file once the walk and the core's project list are in.
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(e) = ask(&format!("click-tree {file}")) {
        if Instant::now() > deadline {
            return Err(e);
        }
        thread::sleep(Duration::from_millis(50));
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let open_ms = loop {
        if let Some(ms) = editor()?["open_ms"].as_f64() {
            break ms;
        }
        if Instant::now() > deadline {
            return Err(format!("{file} did not paint within 5 s of the click"));
        }
        thread::sleep(Duration::from_millis(20));
    };
    ask("goto 2500 0")?;
    thread::sleep(Duration::from_millis(300));
    ask("keylat reset")?;
    let started = Instant::now();
    let mut next = started;
    for i in 0..KEYS {
        ask(if i % 50 == 49 {
            "post-key enter"
        } else {
            "post-key a"
        })?;
        // 50 ms is exactly three 60 Hz refreshes, so a fixed interval would hit the same
        // point of the refresh cycle every time. Jitter of up to one refresh spreads them.
        let jitter = Duration::from_micros((i as u64 * 7919) % 16_667);
        next += INTERVAL - Duration::from_micros(8_333) + jitter;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    thread::sleep(Duration::from_millis(500));
    let report = editor()?;
    let keys = report["keys"].clone();
    let cpu = report["key_cpu"].clone();
    let wait = report["key_wait"].clone();
    let p95 = keys["p95"].as_f64().ok_or("no keystroke was timed")?;
    let count = keys["count"].as_u64().unwrap_or(0);
    let ms = |v: &serde_json::Value, k: &str| v[k].as_f64().unwrap_or(f64::NAN);
    println!(
        "perf-typing open_ms={open_ms:.1} keys={count} p50_ms={:.2} p95_ms={p95:.2} max_ms={:.2} \
         main_thread_p50_ms={:.2} main_thread_p95_ms={:.2} main_thread_max_ms={:.2} \
         queue_wait_max_ms={:.2} typed_in_s={:.1}",
        ms(&keys, "p50"),
        ms(&keys, "max"),
        ms(&cpu, "p50"),
        ms(&cpu, "p95"),
        ms(&cpu, "max"),
        ms(&wait, "max"),
        started.elapsed().as_secs_f64(),
    );
    let mut failures = Vec::new();
    if (count as usize) < KEYS * 95 / 100 {
        failures.push(format!(
            "only {count} of {KEYS} keystrokes reached a painted frame"
        ));
    }
    if p95 > KEY_BUDGET_MS {
        failures.push(format!(
            "keystroke to frame p95 {p95:.2} ms is over {KEY_BUDGET_MS} ms"
        ));
    }
    if open_ms > OPEN_BUDGET_MS {
        failures.push(format!(
            "click to first paint {open_ms:.1} ms is over {OPEN_BUDGET_MS} ms"
        ));
    }
    if failures.is_empty() {
        println!("perf-typing PASS");
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}
