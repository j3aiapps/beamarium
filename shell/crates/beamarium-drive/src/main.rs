//! Drives a dev build of the shell through its `--automation` socket, and the server store
//! and a fake release server for live checks.

mod fake_releases;
mod perf_diagnostics;
mod perf_diagrams;
mod perf_lsp;
mod perf_runtime;
mod perf_save_reload;
mod perf_servers;
mod perf_typing;
mod servers;
mod shell_process;

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: beamarium-drive <command> --socket <path>

commands:
  wait-ready [--timeout <secs>]   wait for `Core connected`, then print `ready core=up`
  dispatch <action>               e.g. beamarium::RestartCore, beamarium::Quit
  key <keystroke>                 e.g. cmd-q
  post-key <key>                  send a key without modifiers through AppKit's sendEvent:,
                                  as typing does, so the frame draws right after it
  click <x> <y> [cmd|shift|alt|ctrl ...]
  right-click <x> <y>
                                  window coordinates, as `query regions` reports them
  move <x> <y> [cmd|shift|alt|ctrl ...]
                                  move the pointer there, as for a hover
  point <line> <column>           window coordinates of a character in the active editor,
                                  both 0-based, the column in characters
  lang reset                      forget the diagnostic and completion timings
  click-tree <path>               click the tree row of a path relative to the folder
  open <path>                     open a file as a tree click would, without the mouse
  type <text>                     type each character, emoji and CJK included
  goto <line> <column>            move the active editor's caret, both 0-based
  keylat reset                    forget the keystroke latencies `query editor` reports
  resize <width> <height>
  query <what>                    status, title, notice, regions, projects, core_pid,
                                  socket_dir, actions, servers, lsp, prompt, settings,
                                  frames, paints, editor, problems, tree, runtime,
                                  diagrams, or state
  press <server> <button>         server expert or elp; button download, use-my-own,
                                  check-now, retry, restart-to-update, choose-binary,
                                  view-log, restart
  set-source <server> <source>    managed, pinned:<version>, path:<file>, or path:
  set-channel <server> <channel>  stable or nightly
  frames start|stop               time every frame and main-thread stalls; read with
                                  `query frames`
  mark-paint                      ask for a frame; prints the paint count it will reach
  state                           same as `query state`
  window-id                       the CGWindowID for screencapture -l
  minimize | activate             minimize the window, or bring it back to the front
  shot <out.png>                  wait for a frame painted after the latest change, then
                                  capture the window; fails if the window is not drawing
  sleep <ms>
  run <scenario>                  run a file of these commands, one per line, # for comments
  run perf-servers [...]          the E2a perf probe; needs no --socket
  run perf-lsp-ready [...]        the E2 perf probe; needs no --socket
  run perf-typing <path>          the E3 perf probe: open <path> from the tree, type 1,000
                                  characters at 20 per second, check the frame budgets
  run perf-diagnostics <path>     the E4 perf probe: in an Elixir file, 20 break and fix
                                  cycles and 20 completions, checked against Expert's time
  run perf-runtime start|refresh  the E5 perf probe: 10 Starts of the open project, or 20
                                  refreshes of its process list, checked against budgets
  run perf-diagrams               the E6 perf probe, on a shell showing fixtures/many_procs:
                                  20 tree refreshes, 10 opens of a 500-vertex tree, and a
                                  5 s pan, checked against budgets
  run perf-save-reload <path> <a> <b> <budget-ms>
                                  the E7 perf probe: open <path>, then 20 times swap <a> and
                                  <b>, press Cmd-S, and time it to the painted reload toast
  replace {\"old\":\"<a>\",\"new\":\"<b>\"}
                                  replace the first match in the active file, as if typed
  pref <section.key> <json>       change a preference as Settings does, e.g.
                                  pref editor.font_size 15, pref theme.dark \"Nord\"
  hotload kill|keep               answer the prompt about processes on old code
  wait-hotload <what> [secs]      wait until `toast=<prefix>` (a toast shown after the wait
                                  starts), `prompt`, `build=<prefix>`, or `toasts>=N`
  diagram open cluster|tree [<app>|- [page size]]|neighborhood <name|pid>
                                  open a diagram tab, or show the open one of that kind
  diagram show editor|<index>     show the editor or a diagram tab; also close <index>
  diagram toggle-dir              flip the shown tree between left to right and top down
  diagram click <id|label|pid>    click a painted card of the shown diagram
  diagram center <id|label|pid>   window coordinates of a painted card's center
  diagram panbench <secs>         pan the shown diagram in a circle, timing each frame
  nudge main|docs <dx> <dy>       move the main or the docs window by an offset, as a drag
                                  would; y grows upward
  wheel <x> <y> <dy>              a scroll wheel event at window coordinates
  drag <x0> <y0> <x1> <y1>        press, move with the button held, and release
  wait-diagram <what> [secs]      wait until the shown diagram has `vertices>=N`,
                                  `seq>=N`, `flash`, or `card=<label>`
  runtime <button>                press start, attach, stop, detach, connect, or refresh
  runtime sort <key>              sort the process list by memory, mailbox, or reductions
  runtime select <name|pid>       click a process row
  runtime press <button>          run a button's handler without a click, for a window that
                                  does not draw; also runtime pick <name|pid>, connect-now,
                                  refresh-now, and act kill|gc|suspend|resume|restart on
                                  the process shown
  trace view list|sequence        show the traced calls as a list or a sequence diagram
  runtime fill <name> <cookie>    fill in the open attach form
  wait-runtime <what> [secs]      wait until the panel shows `up`, `stopped`, `exited`,
                                  `lost`, `refused`, `booting`, `list`, or `detail`

without --socket:
  servers <install|check|report-failed|state> ...
  fake-releases <serve|publish|mode|log> ...";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let socketless = match words.as_slice() {
        ["servers", rest @ ..] => Some(servers::main(rest)),
        ["fake-releases", rest @ ..] => Some(fake_releases::main(rest)),
        ["run", "perf-servers", rest @ ..] => Some(perf_servers::main(rest)),
        ["run", "perf-lsp-ready", rest @ ..] => Some(perf_lsp::main(rest)),
        _ => None,
    };
    if let Some(result) = socketless {
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("beamarium-drive: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let socket = match args.iter().position(|a| a == "--socket") {
        Some(i) if i + 1 < args.len() => PathBuf::from(args.drain(i..i + 2).nth(1).unwrap()),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&socket, &words) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("beamarium-drive: {e}");
            ExitCode::FAILURE
        }
    }
}

/// How long a one-shot command waits for the shell's reply.
pub(crate) const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

fn run(socket: &Path, words: &[&str]) -> Result<(), String> {
    match words {
        ["wait-ready"] => wait_ready(socket, Duration::from_secs(60)),
        ["wait-ready", "--timeout", secs] => {
            let secs = secs.parse().map_err(|_| format!("bad timeout {secs:?}"))?;
            wait_ready(socket, Duration::from_secs(secs))
        }
        ["state"] => print(request(socket, "query state", REPLY_TIMEOUT)?),
        ["shot", out] => {
            await_paint(socket, PAINT_TIMEOUT)?;
            let id = request(socket, "window-id", REPLY_TIMEOUT)?;
            let status = Command::new("screencapture")
                .args(["-x", "-o", "-l", &id, out])
                .status()
                .map_err(|e| format!("screencapture: {e}"))?;
            if !status.success() {
                return Err(format!("screencapture exited with {status}"));
            }
            print(format!("shot window {id} -> {out}"))
        }
        ["sleep", ms] => {
            let ms = ms.parse().map_err(|_| format!("bad sleep {ms:?}"))?;
            thread::sleep(Duration::from_millis(ms));
            Ok(())
        }
        ["run", "perf-typing", file] => perf_typing::main(socket, file),
        ["run", "perf-diagnostics", file] => perf_diagnostics::main(socket, file),
        ["run", "perf-runtime", what] => perf_runtime::main(socket, what),
        ["run", "perf-diagrams"] => perf_diagrams::main(socket),
        ["run", "perf-save-reload", path, a, b, budget] => {
            perf_save_reload::main(socket, path, a, b, budget)
        }
        ["wait-hotload", what] => wait_hotload(socket, what, Duration::from_secs(120)),
        ["wait-hotload", what, secs] => {
            let secs = secs.parse().map_err(|_| format!("bad timeout {secs:?}"))?;
            wait_hotload(socket, what, Duration::from_secs(secs))
        }
        ["wait-diagram", what] => wait_diagram(socket, what, Duration::from_secs(60)),
        ["wait-diagram", what, secs] => {
            let secs = secs.parse().map_err(|_| format!("bad timeout {secs:?}"))?;
            wait_diagram(socket, what, Duration::from_secs(secs))
        }
        ["wait-runtime", what] => wait_runtime(socket, what, Duration::from_secs(120)),
        ["wait-runtime", what, secs] => {
            let secs = secs.parse().map_err(|_| format!("bad timeout {secs:?}"))?;
            wait_runtime(socket, what, Duration::from_secs(secs))
        }
        ["run", scenario] => {
            let text = std::fs::read_to_string(scenario).map_err(|e| format!("{scenario}: {e}"))?;
            for line in text.lines().map(str::trim) {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                println!("> {line}");
                let words: Vec<&str> = line.split_whitespace().collect();
                run(socket, &words)?;
            }
            Ok(())
        }
        [
            "dispatch" | "key" | "post-key" | "click" | "right-click" | "resize" | "query"
            | "window-id" | "press" | "set-source" | "set-channel" | "frames" | "mark-paint"
            | "minimize" | "activate" | "click-tree" | "open" | "type" | "goto" | "keylat" | "move"
            | "point" | "lang" | "runtime" | "diagram" | "wheel" | "drag" | "replace" | "hotload"
            | "nudge" | "pref" | "go" | "recent" | "location" | "trace" | "assistant",
            ..,
        ] => print(request(socket, &words.join(" "), REPLY_TIMEOUT)?),
        _ => Err(USAGE.into()),
    }
}

/// How long `shot` waits for a painted frame.
const PAINT_TIMEOUT: Duration = Duration::from_secs(1);

/// Asks the shell for a frame and waits until one is painted, so a capture shows the latest
/// state. A covered macOS window stops drawing; capturing it would save a stale image.
fn await_paint(socket: &Path, timeout: Duration) -> Result<(), String> {
    let number = |reply: String| {
        reply
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("not a paint count: {reply:?}"))
    };
    let target = number(request(socket, "mark-paint", REPLY_TIMEOUT)?)?;
    let deadline = Instant::now() + timeout;
    loop {
        if number(request(socket, "query paints", REPLY_TIMEOUT)?)? >= target {
            // One more frame interval for the compositor to show what was painted.
            thread::sleep(Duration::from_millis(20));
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "window is not drawing; it is probably covered (no frame painted within \
                 {timeout:?}), so no shot was saved"
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_runtime(socket: &Path, what: &str, timeout: Duration) -> Result<(), String> {
    let state = perf_runtime::wait(socket, timeout, what, |s| match what {
        "list" => s["list"]["count"].as_u64() > Some(0),
        "detail" => s["detail"]["info"].is_object() || s["detail"]["error"].is_string(),
        state => s["state"]["state"] == state,
    })?;
    print(format!("runtime {what}: {}", state["status"]))
}

fn wait_hotload(socket: &Path, what: &str, timeout: Duration) -> Result<(), String> {
    let query = || -> Result<serde_json::Value, String> {
        serde_json::from_str(&request(socket, "query hotload", REPLY_TIMEOUT)?)
            .map_err(|e| e.to_string())
    };
    let starts = |key: &'static str, prefix: &str| {
        let prefix = prefix.to_string();
        Box::new(move |s: &serde_json::Value| {
            s[key].as_str().is_some_and(|t| t.starts_with(&prefix))
        }) as Box<dyn Fn(&serde_json::Value) -> bool>
    };
    let done = match what.split_once('=') {
        Some(("toast", prefix)) => {
            // Only a toast shown after the wait starts, not the one still showing.
            let before = query()?["toasts"].as_u64().unwrap_or(0);
            let text = starts("last_toast", prefix);
            Box::new(move |s: &serde_json::Value| s["toasts"].as_u64() > Some(before) && text(s))
        }
        Some(("build", prefix)) => starts("build", prefix),
        _ if what == "prompt" => Box::new(|s: &serde_json::Value| s["prompt"].is_object()),
        _ => match what.split_once(">=") {
            Some(("toasts", n)) => {
                let n: u64 = n.parse().map_err(|_| format!("bad count {n:?}"))?;
                Box::new(move |s: &serde_json::Value| s["toasts"].as_u64() >= Some(n))
            }
            _ => return Err(format!("wait-hotload cannot wait for {what:?}")),
        },
    };
    let deadline = Instant::now() + timeout;
    loop {
        let state = query()?;
        if done(&state) {
            return print(format!("hotload {what}: {state}"));
        }
        if Instant::now() > deadline {
            return Err(format!("no {what} within {timeout:?}; last: {state}"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// A test on the shown diagram tab.
type TabTest = Box<dyn Fn(&serde_json::Value) -> bool>;

fn wait_diagram(socket: &Path, what: &str, timeout: Duration) -> Result<(), String> {
    let at_least = |key: &'static str, rest: &str| -> Result<TabTest, String> {
        let n: u64 = rest.parse().map_err(|_| format!("bad count {rest:?}"))?;
        Ok(Box::new(move |t| t[key].as_u64() >= Some(n)))
    };
    let done: TabTest = match what.split_once(">=") {
        Some(("vertices", n)) => at_least("vertices", n)?,
        Some(("seq", n)) => at_least("seq", n)?,
        _ if what == "flash" => {
            Box::new(|t| t["flashing"].as_array().is_some_and(|f| !f.is_empty()))
        }
        _ => match what.strip_prefix("card=") {
            Some(label) => {
                let label = label.to_string();
                Box::new(move |t| {
                    t["cards"]
                        .as_array()
                        .is_some_and(|c| c.iter().any(|c| c["label"] == label.as_str()))
                })
            }
            None => return Err(format!("wait-diagram cannot wait for {what:?}")),
        },
    };
    let deadline = Instant::now() + timeout;
    loop {
        let state: serde_json::Value =
            serde_json::from_str(&request(socket, "query diagrams", REPLY_TIMEOUT)?)
                .map_err(|e| e.to_string())?;
        let tab = state["tabs"]
            .as_array()
            .and_then(|tabs| tabs.iter().find(|t| t["shown"] == true));
        if let Some(tab) = tab
            && done(tab)
        {
            return print(format!(
                "diagram {what}: {} vertices, seq {}",
                tab["vertices"], tab["seq"]
            ));
        }
        if Instant::now() > deadline {
            return Err(format!("no {what} within {timeout:?}"));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn print(line: String) -> Result<(), String> {
    println!("{line}");
    Ok(())
}

/// Sends one command line and returns the shell's reply. A shell that quits on the command
/// closes the socket instead of replying, which counts as `ok`. No reply within `timeout` is an
/// error.
pub(crate) fn request(socket: &Path, line: &str, timeout: Duration) -> Result<String, String> {
    let mut stream =
        UnixStream::connect(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    stream
        .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{line}").map_err(|e| e.to_string())?;
    let mut reply = String::new();
    let read = BufReader::new(stream)
        .read_line(&mut reply)
        .map_err(|e| e.to_string())?;
    match reply.trim_end_matches('\n') {
        _ if read == 0 => Ok("ok (shell closed the socket)".into()),
        r if r.starts_with("error ") => Err(r.to_string()),
        r => Ok(r.to_string()),
    }
}

fn wait_ready(socket: &Path, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut last = String::from("no reply");
    while Instant::now() < deadline {
        match request(
            socket,
            "query status",
            deadline.saturating_duration_since(Instant::now()),
        ) {
            Ok(status) if status == "Core connected" => return print("ready core=up".into()),
            Ok(status) => last = status,
            Err(e) => last = e,
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(format!("not ready after {timeout:?}: {last}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shot_refuses_a_window_that_does_not_draw() {
        let socket =
            std::env::temp_dir().join(format!("bm-drive-shot-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut writer = stream.try_clone().unwrap();
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    let reply = match line.as_str() {
                        "mark-paint" => "5",
                        "query paints" => "4",
                        _ => "error unexpected",
                    };
                    writeln!(writer, "{reply}").unwrap();
                }
            }
        });
        let out = std::env::temp_dir().join(format!("bm-drive-shot-{}.png", std::process::id()));
        let started = Instant::now();
        let result = run(&socket, &["shot", out.to_str().unwrap()]);
        let _ = std::fs::remove_file(&socket);
        let err = result.unwrap_err();
        assert!(err.contains("window is not drawing"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(!out.exists(), "no stale image saved");
    }

    #[test]
    fn request_gives_up_on_a_shell_that_never_replies() {
        let socket = std::env::temp_dir().join(format!("bm-drive-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let started = Instant::now();
        let result = request(&socket, "query status", Duration::from_millis(200));
        drop(listener);
        let _ = std::fs::remove_file(&socket);
        assert!(result.is_err(), "got {result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
