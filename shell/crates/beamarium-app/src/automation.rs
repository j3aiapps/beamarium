//! Dev-only control socket for `beamarium-drive`. One request line in, one reply line out.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, PermissionsExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

use beamarium_app::core_client::CoreStatus;
use beamarium_app::servers::Button;
use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{Channel, ServerKind};
use futures::StreamExt as _;
use futures::channel::mpsc::UnboundedSender;
use gpui::{
    AnyWindowHandle, App, Entity, Focusable as _, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, Window,
    point, px, size,
};
use gpui_component::input::RopeExt as _;
use serde_json::json;

use crate::Workspace;
use crate::runtime::PanelButton;
use crate::runtime::diagram_tabs::PAGE_SIZE;
use beamarium_protocol::ProcAction;

type Request = (String, mpsc::Sender<String>);

pub fn serve(
    path: PathBuf,
    window: AnyWindowHandle,
    workspace: Entity<Workspace>,
    cx: &mut App,
) -> io::Result<()> {
    let (listener, bound) = bind(&path)?;
    cx.on_app_quit(move |_| {
        remove_if_bound(&path, bound);
        async {}
    })
    .detach();
    // A posted key's sample starts when gpui starts handling it, so a frame drawn while the
    // key waits for the main thread cannot close it. The paint that shows the key closes it.
    cx.intercept_keystrokes({
        let workspace = workspace.clone();
        move |_, _, cx| {
            let editor = workspace.read(cx).editor.clone();
            editor.update(cx, |pane, _| {
                if let Some(posted) = pane.perf.key_posted.take() {
                    pane.perf.key_sent = Some((posted, std::time::Instant::now()));
                }
            });
        }
    })
    .detach();
    let (tx, mut requests) = futures::channel::mpsc::unbounded::<Request>();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if !peer_is_us(&stream) {
                continue;
            }
            let tx = tx.clone();
            thread::spawn(move || serve_client(stream, tx));
        }
    });
    cx.spawn(async move |cx| {
        while let Some((line, reply)) = requests.next().await {
            let out = window
                .update(cx, |_, window, cx| {
                    let out = execute(&line, window, &workspace, cx);
                    // A refresh here would draw a frame before a posted key arrives, and
                    // gpui then waits for the next display refresh to draw the key.
                    if !line.starts_with("post-key ") {
                        window.refresh();
                    }
                    out
                })
                .unwrap_or_else(|e| Err(e.to_string()));
            let _ = reply.send(out.unwrap_or_else(|e| format!("error {e}")));
        }
    })
    .detach();
    Ok(())
}

/// Serves the Welcome window: keys, clicks and actions go to the New Project window while
/// it is open, and to the Welcome window otherwise.
pub fn serve_welcome(
    path: PathBuf,
    window: AnyWindowHandle,
    welcome: Entity<crate::projects::Welcome>,
    cx: &mut App,
) -> io::Result<()> {
    let (listener, bound) = bind(&path)?;
    cx.on_app_quit(move |_| {
        remove_if_bound(&path, bound);
        async {}
    })
    .detach();
    let (tx, mut requests) = futures::channel::mpsc::unbounded::<Request>();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if !peer_is_us(&stream) {
                continue;
            }
            let tx = tx.clone();
            thread::spawn(move || serve_client(stream, tx));
        }
    });
    cx.spawn(async move |cx| {
        while let Some((line, reply)) = requests.next().await {
            let target = cx.update(|cx| cx.global::<crate::projects::Launch>().new_project);
            let run = |window: &mut Window, cx: &mut App| {
                let out = execute_welcome(&line, window, &welcome, cx);
                window.refresh();
                out
            };
            let out = match target.map(|target| target.update(cx, |_, window, cx| run(window, cx)))
            {
                Some(Ok(out)) => out,
                _ => window
                    .update(cx, |_, window, cx| run(window, cx))
                    .unwrap_or_else(|e| Err(e.to_string())),
            };
            let _ = reply.send(out.unwrap_or_else(|e| format!("error {e}")));
        }
    })
    .detach();
    Ok(())
}

fn execute_welcome(
    line: &str,
    window: &mut Window,
    welcome: &Entity<crate::projects::Welcome>,
    cx: &mut App,
) -> Result<String, String> {
    if let Some(text) = line.strip_prefix("type ") {
        for ch in text.chars() {
            let keystroke = Keystroke {
                modifiers: Modifiers::default(),
                key: ch.to_string(),
                key_char: Some(ch.to_string()),
            };
            window.dispatch_keystroke(keystroke, cx);
        }
        return Ok("ok".into());
    }
    if let Some(folder) = line.strip_prefix("go ") {
        crate::projects::go(Some(PathBuf::from(folder)), None, cx);
        return Ok("ok".into());
    }
    if let Some(folder) = line.strip_prefix("recent ") {
        welcome.update(cx, |welcome, cx| {
            welcome.open_recent(PathBuf::from(folder), cx)
        });
        return Ok("ok".into());
    }
    if let Some(folder) = line.strip_prefix("location ") {
        let view = window
            .root::<gpui_component::Root>()
            .flatten()
            .and_then(|root| {
                root.read(cx)
                    .view()
                    .clone()
                    .downcast::<crate::projects::NewProject>()
                    .ok()
            })
            .ok_or("the New Project window is not open")?;
        view.update(cx, |view, cx| {
            view.location = PathBuf::from(folder);
            cx.notify();
        });
        return Ok("ok".into());
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.as_slice() {
        ["dispatch", name] => {
            let action = cx.build_action(name, None).map_err(|e| e.to_string())?;
            window.dispatch_action(action, cx);
            Ok("ok".into())
        }
        ["key", keystroke] => {
            let source: &'static str = Box::leak(keystroke.to_string().into_boxed_str());
            let keystroke = Keystroke::parse(source).map_err(|e| e.to_string())?;
            window.dispatch_keystroke(keystroke, cx);
            Ok("ok".into())
        }
        ["click", x, y] => {
            click(
                window,
                point(px(number(x)?), px(number(y)?)),
                Modifiers::default(),
                cx,
            );
            Ok("ok".into())
        }
        ["window-id"] => window_number(window).map(|n| n.to_string()),
        ["activate"] => {
            window.activate_window();
            Ok("ok".into())
        }
        ["query", "status"] => Ok("Welcome".into()),
        ["query", "welcome"] => {
            let new_project = window
                .root::<gpui_component::Root>()
                .flatten()
                .and_then(|root| {
                    root.read(cx)
                        .view()
                        .clone()
                        .downcast::<crate::projects::NewProject>()
                        .ok()
                })
                .map(|view| {
                    let view = view.read(cx);
                    json!({
                        "template": view.template.label(),
                        "name": view.name.read(cx).value(),
                        "location": view.location,
                        "error": view.error(cx),
                    })
                });
            let welcome = welcome.read(cx);
            Ok(json!({
                "recent": welcome.recent,
                "notice": welcome.notice,
                "new_project": new_project,
            })
            .to_string())
        }
        _ => Err(format!("the Welcome window does not know {line:?}")),
    }
}

/// The device and inode of the socket file we bound.
type Bound = (u64, u64);

/// Binds a socket only this user can connect to. A stale socket at `path` is replaced. Any
/// other file there is left alone and fails the bind.
fn bind(path: &Path) -> io::Result<(UnixListener, Bound)> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let meta = std::fs::symlink_metadata(path)?;
    Ok((listener, (meta.dev(), meta.ino())))
}

/// Removes `path` only if it is still the socket that `bind` made.
fn remove_if_bound(path: &Path, bound: Bound) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| (m.dev(), m.ino()) == bound) {
        let _ = std::fs::remove_file(path);
    }
}

fn peer_is_us(stream: &UnixStream) -> bool {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the fd is a live socket and both out-pointers are valid.
    let ok = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } == 0;
    // SAFETY: geteuid(2) has no preconditions.
    ok && uid == unsafe { libc::geteuid() }
}

fn serve_client(stream: UnixStream, tx: UnboundedSender<Request>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { return };
        let (reply_tx, reply_rx) = mpsc::channel();
        if tx.unbounded_send((line, reply_tx)).is_err() {
            return;
        }
        let Ok(reply) = reply_rx.recv() else { return };
        if writeln!(writer, "{reply}").is_err() {
            return;
        }
    }
}

fn execute(
    line: &str,
    window: &mut Window,
    workspace: &Entity<Workspace>,
    cx: &mut App,
) -> Result<String, String> {
    if let Some(text) = line.strip_prefix("type ") {
        for ch in text.chars() {
            let keystroke = Keystroke {
                modifiers: Modifiers::default(),
                key: ch.to_string(),
                key_char: Some(ch.to_string()),
            };
            window.dispatch_keystroke(keystroke, cx);
        }
        return Ok("ok".into());
    }
    // `replace {"old": "…", "new": "…"}` edits the active file as if typed.
    if let Some(json) = line.strip_prefix("replace ") {
        let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let (Some(old), Some(new)) = (v["old"].as_str(), v["new"].as_str()) else {
            return Err("replace wants {\"old\": …, \"new\": …}".into());
        };
        let editor = workspace.read(cx).editor.clone();
        editor.update(cx, |pane, cx| pane.replace(old, new, window, cx))?;
        return Ok("ok".into());
    }
    // `pref <section.key> <json>` changes a preference the way Settings does.
    if let Some(rest) = line.strip_prefix("pref ") {
        let (name, value) = rest
            .split_once(' ')
            .ok_or("pref wants <section.key> <json value>")?;
        let value: serde_json::Value = serde_json::from_str(value).map_err(|e| e.to_string())?;
        crate::appearance::Prefs::set(name, value, cx)?;
        return Ok("ok".into());
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    match words.as_slice() {
        ["hotload", answer @ ("kill" | "keep")] => {
            workspace.update(cx, |ws, cx| ws.answer_prompt(*answer == "kill", cx));
            Ok("ok".into())
        }
        ["query", "hotload"] => {
            let build = workspace.update(cx, |ws, cx| {
                let problems = ws.editor.update(cx, |pane, _| pane.problems());
                ws.build_status(&problems)
            });
            Ok(hotload_state(workspace.read(cx), build).to_string())
        }
        // `nudge main|docs <dx> <dy>` moves a window by an offset, as a drag would.
        ["nudge", which, dx, dy] => {
            let (dx, dy) = (f64::from(number(dx)?), f64::from(number(dy)?));
            match *which {
                "main" => crate::docs_window::DocsWindow::nudge(window, dx, dy, cx),
                "docs" => {
                    let (handle, _) = workspace
                        .read(cx)
                        .docs_window
                        .clone()
                        .ok_or("no docs window")?;
                    handle
                        .update(cx, |_, w, cx| {
                            crate::docs_window::DocsWindow::nudge(w, dx, dy, cx)
                        })
                        .map_err(|e| e.to_string())?;
                }
                _ => return Err("nudge wants main or docs".into()),
            }
            Ok("ok".into())
        }
        ["go", "none"] => {
            crate::projects::go(None, None, cx);
            Ok("ok".into())
        }
        ["go", folder] => {
            crate::projects::go(Some(PathBuf::from(folder)), None, cx);
            Ok("ok".into())
        }
        ["dispatch", name] => {
            let action = cx.build_action(name, None).map_err(|e| e.to_string())?;
            window.dispatch_action(action, cx);
            Ok("ok".into())
        }
        ["key", keystroke] => {
            // `Keystroke::parse` wants a `&'static str`. Leaking a few bytes per dev command is fine.
            let source: &'static str = Box::leak(keystroke.to_string().into_boxed_str());
            let keystroke = Keystroke::parse(source).map_err(|e| e.to_string())?;
            window.dispatch_keystroke(keystroke, cx);
            Ok("ok".into())
        }
        ["post-key", keystroke] => {
            let source: &'static str = Box::leak(keystroke.to_string().into_boxed_str());
            let keystroke = Keystroke::parse(source).map_err(|e| e.to_string())?;
            post_key(window, &keystroke)?;
            let editor = workspace.read(cx).editor.clone();
            editor.update(cx, |pane, _| {
                pane.perf.key_posted = Some(std::time::Instant::now())
            });
            Ok("ok".into())
        }
        ["click", x, y, modifiers @ ..] => {
            let modifiers = parse_modifiers(modifiers)?;
            click(window, point(px(number(x)?), px(number(y)?)), modifiers, cx);
            Ok("ok".into())
        }
        ["assistant", answer @ ("allow" | "always" | "deny")] => {
            let assistant = workspace.read(cx).assistant.clone();
            assistant.update(cx, |a, cx| a.answer_first(answer, cx));
            Ok("ok".into())
        }
        ["right-click", x, y] => {
            let at = point(px(number(x)?), px(number(y)?));
            press_at(window, MouseButton::Right, at, Modifiers::default(), cx);
            Ok("ok".into())
        }
        ["move", x, y, modifiers @ ..] => {
            let modifiers = parse_modifiers(modifiers)?;
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: point(px(number(x)?), px(number(y)?)),
                    modifiers,
                    ..Default::default()
                }),
                cx,
            );
            Ok("ok".into())
        }
        ["point", line, column] => {
            let line: u32 = line.parse().map_err(|_| format!("bad line {line:?}"))?;
            let column: u32 = column
                .parse()
                .map_err(|_| format!("bad column {column:?}"))?;
            let state = workspace.read(cx).editor.read(cx).active_state().cloned();
            let state = state.ok_or("no file is open")?.read(cx);
            let offset = state
                .text()
                .position_to_offset(&gpui_component::input::Position::new(line, column));
            let bounds = state
                .range_to_bounds(&(offset..offset + 1))
                .ok_or("that position is not on screen")?;
            let center = bounds.center();
            Ok(format!("{} {}", f32::from(center.x), f32::from(center.y)))
        }
        ["lang", "reset"] => {
            workspace.update(cx, |ws, cx| {
                ws.editor.update(cx, |pane, _| pane.perf.clear_language())
            });
            Ok("ok".into())
        }
        ["query", "problems"] => {
            let rows = workspace.update(cx, |ws, cx| {
                let root = ws.root.clone();
                ws.editor.update(cx, |pane, _| {
                    pane.problems()
                        .into_iter()
                        .map(|p| {
                            json!({
                                "path": p.path.strip_prefix(&root).unwrap_or(&p.path),
                                "line": p.line,
                                "column": p.column,
                                "severity": p.severity,
                                "message": p.message,
                            })
                        })
                        .collect::<Vec<_>>()
                })
            });
            Ok(json!(rows).to_string())
        }
        ["click-tree", path] => {
            let ws = workspace.read(cx);
            let path = ws.root.join(path);
            let bounds = ws.tree.read(cx).row_bounds.borrow().get(&path).copied();
            let bounds =
                bounds.ok_or_else(|| format!("no visible tree row for {}", path.display()))?;
            click(window, bounds.center(), Modifiers::default(), cx);
            Ok("ok".into())
        }
        ["open", path] => {
            let path = workspace.read(cx).root.join(path);
            let editor = workspace.read(cx).editor.clone();
            editor.update(cx, |pane, cx| pane.open(path, window, cx));
            Ok("ok".into())
        }
        ["goto", line, column] => {
            let line: u32 = line.parse().map_err(|_| format!("bad line {line:?}"))?;
            let column: u32 = column
                .parse()
                .map_err(|_| format!("bad column {column:?}"))?;
            let state = workspace.read(cx).editor.read(cx).active_state().cloned();
            let state = state.ok_or("no file is open")?;
            state.update(cx, |state, cx| {
                state.set_cursor_position(
                    gpui_component::input::Position::new(line, column),
                    window,
                    cx,
                )
            });
            Ok("ok".into())
        }
        ["keylat", "reset"] => {
            workspace.update(cx, |ws, cx| {
                ws.editor.update(cx, |pane, _| pane.perf.clear_keys())
            });
            Ok("ok".into())
        }
        ["resize", w, h] => {
            window.resize(size(px(number(w)?), px(number(h)?)));
            Ok("ok".into())
        }
        ["window-id"] => window_number(window).map(|n| n.to_string()),
        ["minimize"] => {
            window.minimize_window();
            Ok("ok".into())
        }
        ["activate"] => {
            window.activate_window();
            Ok("ok".into())
        }
        ["press", server, button] => {
            let kind = server_kind(server)?;
            let button = Button::parse(button).ok_or_else(|| format!("no button {button:?}"))?;
            workspace.update(cx, |ws, cx| ws.press(kind, button, cx));
            Ok("ok".into())
        }
        ["set-source", server, source] => {
            let kind = server_kind(server)?;
            let source = SourceSetting::parse(source)?;
            workspace.read(cx).servers.set_source(kind, source);
            Ok("ok".into())
        }
        ["set-channel", server, channel] => {
            let kind = server_kind(server)?;
            let channel = match *channel {
                "stable" => Channel::Stable,
                "nightly" => Channel::Nightly,
                _ => return Err(format!("no channel {channel:?}")),
            };
            workspace.read(cx).servers.set_channel(kind, channel);
            Ok("ok".into())
        }
        ["frames", "start"] => {
            workspace.update(cx, |ws, cx| ws.start_frames(cx));
            Ok("ok".into())
        }
        ["frames", "stop"] => {
            workspace.update(cx, |ws, cx| {
                ws.frames = None;
                cx.notify();
            });
            Ok("ok".into())
        }
        ["mark-paint"] => {
            // The next painted frame renders every change made before this request.
            let next = workspace.update(cx, |ws, cx| {
                cx.notify();
                ws.paints + 1
            });
            Ok(next.to_string())
        }
        ["runtime", "fill", name, cookie] => {
            let panel = workspace.read(cx).runtime.clone();
            panel.update(cx, |panel, cx| panel.fill_attach(name, cookie, window, cx));
            Ok("ok".into())
        }
        ["runtime", "select", who] => {
            let panel = workspace.read(cx).runtime.read(cx);
            let pid = panel
                .model
                .list
                .iter()
                .flat_map(|l| l.rows.iter())
                .find(|r| r.name == *who || r.pid == *who)
                .map(|r| r.pid.clone())
                .ok_or_else(|| format!("no process {who:?} in the list"))?;
            click_runtime(window, workspace, &format!("runtime_row_{pid}"), cx)
        }
        // The same handlers as the clicks above, for a window that is not drawing, such as
        // behind a locked screen, where no button has painted bounds to click.
        ["runtime", "press", button] => {
            let button = match *button {
                "start" => PanelButton::Start,
                "attach" => PanelButton::Attach,
                "stop" => PanelButton::Stop,
                "detach" => PanelButton::Detach,
                _ => return Err(format!("no runtime button {button:?}")),
            };
            let panel = workspace.read(cx).runtime.clone();
            panel.update(cx, |panel, cx| panel.press(button, window, cx));
            Ok("ok".into())
        }
        ["trace", "view", view] => {
            let sequence = match *view {
                "sequence" => true,
                "list" => false,
                _ => return Err(format!("no trace view {view:?}")),
            };
            let traces = workspace.read(cx).traces.clone();
            traces.update(cx, |t, cx| t.set_sequence(sequence, cx));
            Ok("ok".into())
        }
        ["runtime", "act", action] => {
            let action = match *action {
                "kill" => ProcAction::Kill,
                "gc" => ProcAction::Gc,
                "suspend" => ProcAction::Suspend,
                "resume" => ProcAction::Resume,
                "restart" => ProcAction::Restart,
                _ => return Err(format!("no process action {action:?}")),
            };
            let panel = workspace.read(cx).runtime.clone();
            panel.update(cx, |panel, cx| panel.act(action, cx));
            Ok("ok".into())
        }
        ["runtime", "pick", who] => {
            let panel = workspace.read(cx).runtime.clone();
            let pid = panel
                .read(cx)
                .model
                .list
                .iter()
                .flat_map(|l| l.rows.iter())
                .find(|r| r.name == *who || r.pid == *who)
                .map(|r| r.pid.clone())
                .ok_or_else(|| format!("no process {who:?} in the list"))?;
            panel.update(cx, |panel, cx| panel.select(pid, cx));
            Ok("ok".into())
        }
        ["runtime", "connect-now"] => {
            let panel = workspace.read(cx).runtime.clone();
            panel.update(cx, |panel, cx| panel.connect(cx));
            Ok("ok".into())
        }
        ["runtime", "refresh-now"] => {
            let panel = workspace.read(cx).runtime.clone();
            panel.update(cx, |panel, cx| panel.refresh(cx));
            Ok("ok".into())
        }
        ["runtime", "sort", key] => {
            click_runtime(window, workspace, &format!("runtime_sort_{key}"), cx)
        }
        ["runtime", button] => click_runtime(window, workspace, &format!("runtime_{button}"), cx),
        ["query", "runtime"] => Ok(runtime_state(workspace.read(cx), cx).to_string()),
        ["query", "diagrams"] => Ok(diagrams_state(workspace.read(cx), cx).to_string()),
        ["diagram", rest @ ..] => diagram(rest, window, workspace, cx),
        ["wheel", x, y, dy] => {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: point(px(number(x)?), px(number(y)?)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(number(dy)?))),
                    ..Default::default()
                }),
                cx,
            );
            Ok("ok".into())
        }
        ["drag", x0, y0, x1, y1] => {
            let (a, b) = (
                point(px(number(x0)?), px(number(y0)?)),
                point(px(number(x1)?), px(number(y1)?)),
            );
            drag(window, a, b, cx);
            Ok("ok".into())
        }
        ["query", what] => query(what, window, workspace.read(cx), cx),
        _ => Err(format!("unknown command {line:?}")),
    }
}

fn hotload_state(ws: &Workspace, build: Option<String>) -> serde_json::Value {
    let hl = &ws.hotload;
    let samples = |v: &std::collections::VecDeque<f64>| v.iter().copied().collect::<Vec<_>>();
    let saves = &hl.perf.save_to_toast;
    json!({
        "build": build,
        "toast": hl.toast(std::time::Instant::now()),
        "last_toast": hl.toast.as_ref().map(|(t, _)| t),
        "toasts": hl.toasts,
        "prompt": hl.prompt.as_ref().map(|p| json!({
            "module": p.module,
            "node": p.node,
            "loaded": p.loaded,
            "pids": p.procs.iter().map(|p| &p.pid).collect::<Vec<_>>(),
            "text": p.text(),
        })),
        "last_saved_version": hl.perf.last_saved.as_ref().map(|s| s.version),
        "save_to_toast_ms": saves.iter().map(|s| s.ms).collect::<Vec<_>>(),
        "save_to_toast_versions": saves.iter().map(|s| s.saved.version).collect::<Vec<_>>(),
        "compile_ms": samples(&hl.perf.compile_ms),
        "load_ms": samples(&hl.perf.load_ms),
    })
}

fn query(what: &str, window: &Window, ws: &Workspace, cx: &App) -> Result<String, String> {
    let regions = || {
        let regions = ws.regions.borrow();
        let map: serde_json::Map<String, serde_json::Value> = regions
            .iter()
            .map(|(name, b)| {
                let r = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
                (name.to_string(), json!(r))
            })
            .collect();
        serde_json::Value::Object(map)
    };
    let core_pid = match ws.status {
        CoreStatus::Connected { os_pid } => json!(os_pid),
        _ => json!(null),
    };
    let projects = || serde_json::to_value(&ws.projects).expect("projects serialize");
    let servers = || {
        let shown = ws.shown_items();
        let items: Vec<_> = ws
            .servers
            .items()
            .iter()
            .zip(shown)
            .map(|(item, (_, text, buttons))| {
                json!({
                    "server": item.kind.key(),
                    "id": item.id.map(|id| id.to_string()),
                    "text": text,
                    "buttons": buttons.iter().map(|b| b.key()).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!(items)
    };
    let lsp = || {
        let clients: Vec<_> = ws
            .clients
            .iter()
            .map(|((kind, root), client)| {
                let status = client.status();
                json!({
                    "server": kind.key(),
                    "root": root,
                    "text": status.text(kind.name()),
                    "reason": match status {
                        beamarium_lsp::Status::Failed { reason, .. } => Some(reason),
                        _ => None,
                    },
                    "pid": client.pid(),
                    "exe": client.binary().map(|b| b.exe),
                })
            })
            .collect();
        json!(clients)
    };
    let prompt = || ws.prompt().map(|(_, text)| text).unwrap_or_default();
    let settings = || {
        let rows: Vec<_> = ws
            .servers
            .settings_rows()
            .into_iter()
            .map(|row| {
                json!({
                    "server": row.kind.key(),
                    "in_use": row.in_use_text(),
                    "version": row.version().cloned().map(String::from),
                    "source": row.source.map(String::from),
                    "channel": row.channel,
                })
            })
            .collect();
        json!({ "open": ws.settings_open, "page": ws.settings_page.key(), "servers": rows })
    };
    let value = match what {
        "status" => return Ok(ws.status.label().into()),
        "title" => return Ok(window.window_title()),
        "notice" => return Ok(ws.notice().unwrap_or("").into()),
        "prompt" => return Ok(prompt()),
        "servers" => servers(),
        "preferences" => {
            let prefs = cx.global::<crate::appearance::Prefs>();
            let theme = gpui_component::theme::Theme::global(cx);
            json!({
                "file": prefs.current.sections().into_iter().collect::<serde_json::Map<_, _>>(),
                "warnings": prefs.warnings,
                "applied": {
                    "mode": if theme.mode.is_dark() { "dark" } else { "light" },
                    "theme": theme.theme_name().to_string(),
                    "ui_font": theme.font_family.to_string(),
                    "ui_size": f32::from(theme.font_size),
                    "editor_font": theme.mono_font_family.to_string(),
                    "editor_size": f32::from(theme.mono_font_size),
                },
                "fonts_listed": prefs.fonts.as_ref().map(|f| f.len()),
            })
        }
        "lsp" => lsp(),
        "settings" => settings(),
        "frames" => match ws.frames {
            Some(f) => json!({
                "count": f.count,
                "fps": f.fps(std::time::Instant::now()),
                "max_ms": f.max.as_secs_f64() * 1000.0,
                "stall_ticks": f.ticks,
                "stall_max_ms": f.max_late.as_secs_f64() * 1000.0,
            }),
            None => json!(null),
        },
        "paints" => json!(ws.paints),
        "editor" => editor(ws, window, cx),
        "tree" => {
            let tree = ws.tree.read(cx);
            let rows: Vec<_> = tree
                .rows
                .iter()
                .take(2000)
                .map(|r| {
                    json!({
                        "path": r.path.strip_prefix(&ws.root).unwrap_or(&r.path),
                        "depth": r.depth,
                        "kind": format!("{:?}", r.kind),
                        "expanded": r.expanded,
                    })
                })
                .collect();
            json!({
                "rows": rows,
                "truncated": tree.truncated,
                "selected": tree.selected.as_ref().map(|p| p.strip_prefix(&ws.root).unwrap_or(p)),
                "editing": tree.editing(),
                "error": tree.error,
            })
        }
        "trace" => {
            let traces = ws.traces.read(cx);
            let seq = traces.diagram();
            let steps: Vec<String> = seq
                .steps
                .iter()
                .map(|(_, step)| match step {
                    crate::trace_sequence::Step::Activation {
                        lane, kind, text, ..
                    } => format!("{lane} {kind:?} {text}"),
                    crate::trace_sequence::Step::Message { from, to, text } => {
                        format!("{from}->{to} {text}")
                    }
                })
                .collect();
            let lanes: Vec<&String> = seq.lanes.iter().map(|l| &l.name).collect();
            let diagram = json!({"lanes": lanes, "hidden": seq.hidden, "steps": steps});
            json!({
                "shown": ws.bottom == crate::BottomTab::Trace,
                "points": traces.points().iter().map(|p| json!({
                    "name": crate::trace_view::name(&p.module, &p.function, p.arity),
                    "file": p.file,
                    "line": p.line,
                })).collect::<Vec<_>>(),
                "events": traces.events().map(|e| json!({
                    "kind": format!("{:?}", e.kind),
                    "who": if e.name.is_empty() { &e.pid } else { &e.name },
                    "depth": e.depth,
                    "text": e.text,
                })).collect::<Vec<_>>(),
                "notice": traces.notice().map(|n| n.to_string()),
                "view": if traces.sequence { "sequence" } else { "list" },
                "diagram": diagram,
                "marks": ws.editor.read(cx).trace_marks.borrow().iter()
                    .map(|(file, lines)| json!({"file": file, "lines": lines}))
                    .collect::<Vec<_>>(),
            })
        }
        "tests" => {
            let tests = ws.tests.read(cx);
            json!({
                "shown": ws.bottom == crate::BottomTab::Tests,
                "running": tests.running(),
                "status": tests.status().map(|(text, _)| text),
                "failed": tests.failed(),
                "output": tests.text(),
            })
        }
        "docs" => {
            let docs = ws.docs.read(cx);
            json!({
                "shown": ws.right == crate::RightPane::Docs,
                "follow": docs.model.follow,
                "title": docs.model.topic.as_ref().map(|t| &t.title),
                "markdown": docs.model.topic.as_ref().map(|t| &t.markdown),
                "online": docs.model.topic.as_ref().map(|t| &t.online),
                "history": docs.model.history(),
                "notice": docs.notice,
                "window": ws.docs_window.as_ref().map(|(_, view)| {
                    let frame = |f: Option<crate::docs_window::Frame>| {
                        f.map(|f| [f.x, f.y, f.width, f.height])
                    };
                    json!({
                        "attached": view.read(cx).attached,
                        "frame": frame(view.read(cx).last),
                        "main": frame(crate::docs_window::DocsWindow::frame(window)),
                    })
                }),
            })
        }
        "assistant" => {
            let mut shown = ws.assistant.read(cx).describe();
            shown["shown"] = json!(ws.right == crate::RightPane::Assistant);
            shown
        }
        "window" => json!(ws.window_state(cx)),
        "terminal" => {
            let panel = ws.terminals.read(cx);
            let mut shown = panel.describe(cx);
            shown["shown"] = json!(ws.bottom == crate::BottomTab::Terminal);
            shown["focused"] = json!(panel.focused(window, cx));
            shown
        }
        "console" => {
            let console = ws.console.read(cx);
            let menu = console.editor.read(cx).completion_menu_state();
            json!({
                "shown": ws.bottom == crate::BottomTab::Console,
                "lang": console.model.lang,
                "text": console.editor.read(cx).value(),
                "input": console.model.input,
                "running": console.model.running.is_some(),
                "cursor": console.editor.read(cx).cursor(),
                "suggestions": menu.open.then(|| {
                    menu.items
                        .iter()
                        .map(|i| json!([i.label, i.detail]))
                        .collect::<Vec<_>>()
                }),
            })
        }
        "palette" => match &ws.palette {
            Some(palette) => {
                let palette = palette.read(cx);
                json!({
                    "text": palette.text(cx),
                    "mode": format!("{:?}", palette.mode(cx)),
                    "selected": palette.selected,
                    "rows": palette
                        .rows
                        .iter()
                        .map(|r| json!({"label": r.label, "detail": r.detail}))
                        .collect::<Vec<_>>(),
                })
            }
            None => json!(null),
        },
        "socket_dir" => return Ok(ws.core.socket_dir().display().to_string()),
        "core_pid" => core_pid,
        "regions" => regions(),
        "projects" => projects(),
        "actions" => json!(
            cx.all_action_names()
                .iter()
                .filter(|n| n.starts_with("beamarium::"))
                .collect::<Vec<_>>()
        ),
        "state" => json!({
            "status": ws.status.label(),
            "title": window.window_title(),
            "notice": ws.notice(),
            "core_pid": core_pid,
            "socket_dir": ws.core.socket_dir(),
            "projects": projects(),
            "regions": regions(),
            "servers": servers(),
            "lsp": lsp(),
            "log_open": ws.log_open.map(|k| k.key()),
            "prompt": prompt(),
            "settings": settings(),
            "shortcuts_open": ws.shortcuts.is_some(),
        }),
        _ => return Err(format!("unknown query {what:?}")),
    };
    Ok(value.to_string())
}

fn diagram(
    words: &[&str],
    window: &mut Window,
    workspace: &Entity<Workspace>,
    cx: &mut App,
) -> Result<String, String> {
    let tabs = workspace.read(cx).diagrams.clone();
    match words {
        ["open", "cluster"] => tabs.update(cx, |t, cx| t.open_cluster(cx)),
        ["open", "tree"] => tabs.update(cx, |t, cx| t.open_tree(None, PAGE_SIZE, cx)),
        ["open", "tree", app, rest @ ..] => {
            let page_size = match rest {
                [] => PAGE_SIZE,
                [n] => n.parse().map_err(|_| format!("bad page size {n:?}"))?,
                _ => return Err("diagram open tree <app|-> [page size]".into()),
            };
            let app = (*app != "-").then(|| app.to_string());
            tabs.update(cx, |t, cx| t.open_tree(app, page_size, cx))
        }
        ["open", "neighborhood", who] => {
            let panel = workspace.read(cx).runtime.read(cx);
            let (pid, label) = panel
                .model
                .list
                .iter()
                .flat_map(|l| l.rows.iter())
                .find(|r| r.name == *who || r.pid == *who)
                .map(|r| (r.pid.clone(), r.name.clone()))
                .unwrap_or_else(|| (who.to_string(), who.to_string()));
            tabs.update(cx, |t, cx| t.open_neighborhood(pid, label, cx))
        }
        ["show", "editor"] => tabs.update(cx, |t, cx| t.show(None, cx)),
        ["show", i] => {
            let i = i.parse().map_err(|_| format!("bad tab {i:?}"))?;
            tabs.update(cx, |t, cx| t.show(Some(i), cx))
        }
        ["close", i] => {
            let i = i.parse().map_err(|_| format!("bad tab {i:?}"))?;
            tabs.update(cx, |t, cx| t.close(i, cx))
        }
        ["toggle-dir"] => tabs.update(cx, |t, cx| t.toggle_dir(cx)),
        ["panbench", secs] => {
            let secs = number(secs)?;
            let view = tabs.read(cx).shown_view().ok_or("no diagram is shown")?;
            view.update(cx, |v, cx| v.pan_bench(secs, cx));
        }
        [verb @ ("click" | "center"), who] => {
            let view = tabs.read(cx).shown_view().ok_or("no diagram is shown")?;
            let center = view
                .read(cx)
                .hit(who)
                .ok_or_else(|| format!("no card {who:?} is painted"))?
                .center();
            if *verb == "click" {
                let area = workspace.read(cx).regions.borrow().get("diagram").copied();
                if area.is_some_and(|a| !a.contains(&center)) {
                    return Err(format!("card {who:?} is outside the visible diagram"));
                }
                click(window, center, Modifiers::default(), cx);
            }
            return Ok(format!("{} {}", f32::from(center.x), f32::from(center.y)));
        }
        _ => return Err(format!("unknown diagram command {words:?}")),
    }
    Ok("ok".into())
}

fn diagrams_state(ws: &Workspace, cx: &App) -> serde_json::Value {
    let tabs = ws.diagrams.read(cx);
    json!({
        "tabs": tabs.tab_views().map(|(kind, title, view, shown)| {
            let mut v = view.read(cx).describe();
            v["kind"] = json!(format!("{kind:?}"));
            v["title"] = json!(title);
            v["shown"] = json!(shown);
            v
        }).collect::<Vec<_>>(),
        "miniature": tabs.miniature().map(|m| m.read(cx).describe()),
        "area": ws.regions.borrow().get("diagram").map(|b| {
            [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from)
        }),
    })
}

/// A press at `from`, ten moves with the button held, and a release at `to`.
fn drag(
    window: &mut Window,
    from: gpui::Point<gpui::Pixels>,
    to: gpui::Point<gpui::Pixels>,
    cx: &mut App,
) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position: from,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position: from,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    for i in 1..=10 {
        let t = i as f32 / 10.;
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: from + (to - from) * t,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
    }
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position: to,
            modifiers: Modifiers::default(),
            click_count: 1,
        }),
        cx,
    );
}

fn parse_modifiers(words: &[&str]) -> Result<Modifiers, String> {
    let mut modifiers = Modifiers::default();
    for word in words {
        match *word {
            "cmd" => modifiers.platform = true,
            "shift" => modifiers.shift = true,
            "alt" => modifiers.alt = true,
            "ctrl" => modifiers.control = true,
            _ => {
                return Err(format!(
                    "no modifier {word:?}; use cmd, shift, alt, or ctrl"
                ));
            }
        }
    }
    Ok(modifiers)
}

/// Clicks a runtime panel button or row where it was last painted, if it is inside the
/// panel's visible area.
fn click_runtime(
    window: &mut Window,
    workspace: &Entity<Workspace>,
    name: &str,
    cx: &mut App,
) -> Result<String, String> {
    let ws = workspace.read(cx);
    let bounds = ws.runtime.read(cx).regions.borrow().get(name).copied();
    let bounds = bounds.ok_or_else(|| format!("{name} is not shown"))?;
    let panel = ws.regions.borrow().get("runtime").copied();
    if panel.is_some_and(|p| !p.contains(&bounds.center())) {
        return Err(format!("{name} is scrolled out of view"));
    }
    click(window, bounds.center(), Modifiers::default(), cx);
    Ok("ok".into())
}

fn runtime_state(ws: &Workspace, cx: &App) -> serde_json::Value {
    let panel = ws.runtime.read(cx);
    let model = &panel.model;
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
    json!({
        "project": model.project,
        "status": model.status_text(),
        "status_tone": model.status_tone().key(),
        "node_text": model.node_text(),
        "state": model.known_state(),
        "buttons": model.buttons().iter().map(|b| b.key()).collect::<Vec<_>>(),
        "list": model.list.as_ref().map(|l| json!({
            "node": l.node,
            "sort": l.sort,
            "total": l.total,
            "count": l.rows.len(),
            "error": l.error,
            "rows": l.rows.iter().take(20).map(|r| json!({
                "pid": r.pid, "name": r.name, "memory": r.memory, "mailbox": r.mailbox,
            })).collect::<Vec<_>>(),
        })),
        "selected": model.selected,
        "acting": model.acting.as_ref().map(|(pid, action)| json!({"pid": pid, "action": action})),
        "arming": model.arming,
        "outcome": model.outcome.as_ref().map(|o| json!({
            "pid": o.pid, "text": o.text, "failed": o.failed,
        })),
        "detail": model.detail.as_ref().map(|d| json!({
            "pid": d.pid,
            "info": d.info,
            "error": d.error,
        })),
        "start_to_list_ms": panel.perf.start_to_list.map(ms),
        "refreshes": panel.perf.refreshes.len(),
        "last_refresh_ms": panel.perf.refreshes.back().copied().map(ms),
    })
}

fn click(
    window: &mut Window,
    position: gpui::Point<gpui::Pixels>,
    modifiers: Modifiers,
    cx: &mut App,
) {
    press_at(window, MouseButton::Left, position, modifiers, cx);
}

fn press_at(
    window: &mut Window,
    button: MouseButton,
    position: gpui::Point<gpui::Pixels>,
    modifiers: Modifiers,
    cx: &mut App,
) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            modifiers,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }),
        cx,
    );
}

fn editor(ws: &Workspace, window: &Window, cx: &App) -> serde_json::Value {
    let pane = ws.editor.read(cx);
    let tabs: Vec<_> = pane
        .tab_paths()
        .map(|path| {
            let buffer = pane.store.get(path);
            json!({
                "path": path.strip_prefix(&ws.root).unwrap_or(path),
                "active": pane.active_path() == Some(path),
                "dirty": buffer.is_some_and(|b| b.is_dirty()),
                "version": buffer.map(|b| b.version()),
                "conflict": buffer.is_some_and(|b| b.conflict().is_some()),
                "read_only": buffer.is_some_and(|b| b.is_read_only()),
            })
        })
        .collect();
    let active = pane.active_state().map(|state| {
        let state = state.read(cx);
        let text = state.text();
        let at = |offset: usize| {
            let p = text.offset_to_position(offset);
            json!([p.line, p.character])
        };
        let diagnostics: Vec<_> = state
            .diagnostics()
            .map(|set| {
                set.iter()
                    .map(|entry| {
                        json!({
                            "start": at(entry.range.start),
                            "end": at(entry.range.end),
                            "text": text.slice(entry.range.clone()).to_string(),
                            "message": entry.message.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let hover = state.hover_popover().map(|popover| {
            json!({
                "range": [at(popover.symbol_range.start), at(popover.symbol_range.end)],
                "contents": serde_json::to_value(&popover.hover.contents).unwrap_or_default(),
            })
        });
        let menu = state.completion_menu_state();
        let cursor = state.cursor_position();
        let selection = state.selected_range();
        json!({
            "len": text.len(),
            "text": if text.len() <= 4096 { Some(text.to_string()) } else { None },
            "focused": state.focus_handle(cx).is_focused(window),
            "cursor": [cursor.line, cursor.character],
            "selection": [selection.start, selection.end],
            "visible_rows": state.visible_row_range().map(|r| [r.start, r.end]),
            "vim": pane.vim.as_ref().map(|v| json!({
                "mode": format!("{:?}", v.mode()),
                "status": v.status(),
                "recording": v.recording().map(String::from),
            })),
            "diagnostics": diagnostics,
            "hover": hover,
            "completion": {
                "open": menu.open,
                "labels": menu.items.iter().take(50).map(|i| i.label.clone()).collect::<Vec<_>>(),
            },
        })
    });
    let stats = |samples: &std::collections::VecDeque<f64>| {
        let mut v: Vec<f64> = samples.iter().copied().collect();
        v.sort_by(f64::total_cmp);
        let pct = |p: f64| (!v.is_empty()).then(|| v[((v.len() - 1) as f64 * p).round() as usize]);
        json!({ "count": v.len(), "p50": pct(0.5), "p95": pct(0.95), "max": pct(1.0) })
    };
    json!({
        "tabs": tabs,
        "active": active,
        "message": pane.message().map(|m| m.to_string()),
        "notice": pane.notice().map(|m| m.to_string()),
        "open_ms": pane.perf.open_ms,
        "keys": stats(&pane.perf.key_ms),
        "key_cpu": stats(&pane.perf.key_cpu_ms),
        "diagnostics_ms": stats(&pane.perf.diagnostics_ms),
        "diagnostics_server_ms": stats(&pane.perf.diagnostics_server_ms),
        "completion_ms": stats(&pane.perf.completion_ms),
        "completion_server_ms": stats(&pane.perf.completion_server_ms),
        "completion_added_ms": stats(&pane.perf.completion_added_ms),
        "key_wait": stats(
            &pane.perf.key_ms.iter().zip(&pane.perf.key_cpu_ms).map(|(ms, cpu)| ms - cpu).collect()
        ),
    })
}

fn server_kind(key: &str) -> Result<ServerKind, String> {
    ServerKind::parse(key).ok_or_else(|| format!("no server {key:?}; use expert or elp"))
}

fn number(s: &str) -> Result<f32, String> {
    s.parse().map_err(|_| format!("not a number: {s:?}"))
}

/// Queues `keystroke` as a key down and key up on the main dispatch queue, each handed to
/// `-[NSApplication sendEvent:]`, so it reaches gpui the way typing does: through `keyDown:`,
/// which draws the frame right after the key instead of at the display's next refresh.
/// `dispatch_keystroke` skips that path.
///
/// `postEvent:atStart:` is not used: AppKit keeps a posted event in a queue that does not
/// wake the main thread, so it waited for the next display refresh before gpui saw it. A key
/// from the keyboard wakes the main thread when it arrives, and so does a dispatched block.
fn post_key(window: &Window, keystroke: &Keystroke) -> Result<(), String> {
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{Encode, Encoding, class, msg_send};
    use std::ffi::c_void;

    #[repr(C)]
    struct Point {
        x: f64,
        y: f64,
    }
    // SAFETY: `Point` has the layout of `CGPoint`, two `f64`s.
    unsafe impl Encode for Point {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }

    let shift = keystroke.modifiers.shift;
    let control = keystroke.modifiers.control;
    let plain = Modifiers {
        shift: false,
        control: false,
        ..keystroke.modifiers
    };
    if plain != Modifiers::default() {
        return Err("post-key takes a key with at most shift and ctrl".into());
    }
    let (chars, code): (String, u16) = match keystroke.key.as_str() {
        "escape" => ("\u{1b}".into(), 53),
        "enter" => ("\r".into(), 36),
        "backspace" => ("\u{7f}".into(), 51),
        "tab" => ("\t".into(), 48),
        "space" => (" ".into(), 49),
        key if key.chars().count() == 1 && shift => (shifted(key), key_code(key)),
        key if key.chars().count() == 1 => (key.into(), key_code(key)),
        key => return Err(format!("post-key cannot post {key:?}")),
    };
    let number = window_number(window)?;
    // Ctrl turns a letter into its control character; AppKit still names the key by the
    // letter.
    let typed = match chars.chars().next() {
        Some(c) if control && chars.len() == 1 && c.is_ascii_alphabetic() => {
            char::from(c.to_ascii_lowercase() as u8 & 0x1f).to_string()
        }
        _ => chars.clone(),
    };
    let typed = std::ffi::CString::new(typed).map_err(|e| e.to_string())?;
    let chars = std::ffi::CString::new(chars).map_err(|e| e.to_string())?;
    unsafe extern "C" {
        static _dispatch_main_q: c_void;
        fn dispatch_async_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }
    extern "C" fn send(event: *mut c_void) {
        let event = event.cast::<AnyObject>();
        // SAFETY: `event` is the `NSEvent` retained below, sent once on the main thread
        // outside any gpui update, then released.
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: () = msg_send![app, sendEvent: event];
            let _: () = msg_send![event, release];
        }
    }
    // SAFETY: plain AppKit class methods and getters, called on the main thread with valid
    // arguments. Each event is retained until `send` has sent it.
    unsafe {
        let string_class: &AnyClass = class!(NSString);
        let chars: *mut AnyObject = msg_send![string_class, stringWithUTF8String: chars.as_ptr()];
        let typed: *mut AnyObject = msg_send![string_class, stringWithUTF8String: typed.as_ptr()];
        // NSEventModifierFlagShift and NSEventModifierFlagControl.
        let flags = (u64::from(shift) << 17) | (u64::from(control) << 18);
        let info: *mut AnyObject = msg_send![class!(NSProcessInfo), processInfo];
        let now: f64 = msg_send![info, systemUptime];
        // NSEventTypeKeyDown and NSEventTypeKeyUp.
        for kind in [10u64, 11] {
            let event: *mut AnyObject = msg_send![
                class!(NSEvent),
                keyEventWithType: kind,
                location: Point { x: 0.0, y: 0.0 },
                modifierFlags: flags,
                timestamp: now,
                windowNumber: number,
                context: std::ptr::null_mut::<AnyObject>(),
                characters: typed,
                charactersIgnoringModifiers: chars,
                isARepeat: Bool::NO,
                keyCode: code
            ];
            if event.is_null() {
                return Err("AppKit made no key event".into());
            }
            let event: *mut AnyObject = msg_send![event, retain];
            dispatch_async_f(&raw const _dispatch_main_q, event.cast(), send);
        }
    }
    Ok(())
}

/// The US-layout virtual key code AppKit reports for a character, which gpui reads to name
/// the key. Characters without a key of their own keep 0.
fn key_code(key: &str) -> u16 {
    const KEYS: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
    let c = key.chars().next().unwrap_or('\0').to_ascii_lowercase();
    match c {
        '`' => 50,
        c => KEYS.find(c).map_or(0, |i| i as u16),
    }
}

/// What shift types on a US layout.
fn shifted(key: &str) -> String {
    const PLAIN: &str = "`1234567890-=[]\\;',./";
    const SHIFT: &str = "~!@#$%^&*()_+{}|:\"<>?";
    match PLAIN.find(key) {
        Some(i) => SHIFT[i..].chars().next().unwrap_or_default().to_string(),
        None => key.to_uppercase(),
    }
}

/// The CGWindowID that `screencapture -l` takes, which AppKit calls the window number.
fn window_number(window: &Window) -> Result<isize, String> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return Err("not an AppKit window".into());
    };
    // SAFETY: the handle borrows a live NSView owned by this window, and `window` and
    // `windowNumber` are plain AppKit getters called on the main thread.
    unsafe {
        let view: &AnyObject = appkit.ns_view.cast().as_ref();
        let ns_window: *mut AnyObject = msg_send![view, window];
        let ns_window = ns_window.as_ref().ok_or("view has no window")?;
        Ok(msg_send![ns_window, windowNumber])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bm-auto-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn bind_refuses_to_replace_a_regular_file() {
        let path = temp_path("file");
        std::fs::write(&path, "keep me").unwrap();
        assert!(bind(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep me");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn bind_replaces_a_stale_socket_with_a_private_one_that_admits_us() {
        let path = temp_path("stale");
        drop(UnixListener::bind(&path).unwrap());
        let (listener, bound) = bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _client = UnixStream::connect(&path).unwrap();
        assert!(peer_is_us(&listener.accept().unwrap().0));
        remove_if_bound(&path, bound);
        assert!(!path.exists());
    }

    #[test]
    fn quit_leaves_a_path_that_is_no_longer_our_socket() {
        let path = temp_path("replaced");
        let (_listener, bound) = bind(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, "someone else").unwrap();
        remove_if_bound(&path, bound);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "someone else");
        std::fs::remove_file(&path).unwrap();
    }
}
