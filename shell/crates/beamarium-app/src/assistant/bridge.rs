//! `beamarium --tools <socket>`: joins the core's tool server to the standard input and
//! output that Claude Code speaks MCP on.
//!
//! The server keeps nothing between messages, so a core that restarted is simply connected
//! to again.

use std::io::{self, BufRead, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread;
use std::time::Duration;

/// How long a message waits for a core that is starting, in tries of 200 ms.
const TRIES: usize = 25;

pub fn run(socket: &Path) -> io::Result<()> {
    let mut stream: Option<UnixStream> = None;
    for line in io::stdin().lock().lines() {
        let line = line? + "\n";
        if let Some(open) = &mut stream
            && open.write_all(line.as_bytes()).is_ok()
        {
            continue;
        }
        match connect(socket) {
            Some(mut open) => {
                open.write_all(line.as_bytes())?;
                stream = Some(open);
            }
            None => {
                stream = None;
                if let Some(reply) = refusal(&line) {
                    say(reply.as_bytes())?;
                }
            }
        }
    }
    if let Some(open) = stream {
        let _ = open.shutdown(Shutdown::Both);
    }
    Ok(())
}

fn connect(socket: &Path) -> Option<UnixStream> {
    for attempt in 0..TRIES {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(200));
        }
        let Ok(stream) = UnixStream::connect(socket) else {
            continue;
        };
        let replies = io::BufReader::new(stream.try_clone().ok()?);
        thread::spawn(move || {
            for line in replies.lines() {
                let Ok(line) = line else { return };
                if say((line + "\n").as_bytes()).is_err() {
                    return;
                }
            }
        });
        return Some(stream);
    }
    None
}

fn say(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(bytes)?;
    out.flush()
}

/// The error for a request that no core is there to answer. A notification takes none.
fn refusal(line: &str) -> Option<String> {
    let message: serde_json::Value = serde_json::from_str(line).ok()?;
    let id = message.get("id")?;
    let error = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": -32000, "message": "Beamarium's core is not running"},
    });
    Some(format!("{error}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_refused_and_a_notification_is_not_answered() {
        let reply = refusal(r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#).unwrap();
        assert!(reply.contains(r#""id":4"#) && reply.ends_with('\n'));
        assert_eq!(refusal(r#"{"jsonrpc":"2.0","method":"x"}"#), None);
    }
}
