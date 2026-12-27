//! A local stand-in for GitHub's release API and downloads, for live checks. It serves the
//! recorded releases with fake executables, and its control endpoints publish new versions,
//! list a wrong digest, slow the download, delay the API answer, or answer 503 to everything.

#[path = "../../beamarium-servers/tests/support/fake_github.rs"]
#[allow(dead_code)]
mod fake_github;

use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use fake_github::{EXPERT_BINARY, FakeGithub};
use tiny_http::{Header, Request, Response, Server, StatusCode};

#[derive(Debug, Clone, Copy, Default)]
pub struct Mode {
    /// Every release API answer waits this long.
    pub delay_ms: u64,
    /// Asset bodies trickle at this rate. 0 is full speed.
    pub bytes_per_sec: u64,
    /// Answer 503 to everything, as if GitHub were down.
    pub down: bool,
    /// Until this Unix time in seconds, release API requests get GitHub's rate-limit 403.
    pub limited_until: u64,
    /// Asset bodies stop after this many bytes and the connection stays open. 0 is never.
    pub stall_after: u64,
}

struct State {
    github: FakeGithub,
    mode: Mode,
    asset_log: Vec<String>,
}

pub struct FakeReleases {
    pub url: String,
    state: Arc<Mutex<State>>,
    server: Arc<Server>,
}

impl Drop for FakeReleases {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

/// The size of the real `expert_darwin_arm64` 0.2.4, the fake's default size.
pub const EXPERT_SIZE: usize = 42_744_472;

/// The fake Expert binary, padded to `size` bytes when that is larger, so a perf run can
/// install something as big as the real one. The script exits before the padding.
pub fn expert_binary(size: usize) -> Vec<u8> {
    let mut bytes = String::from_utf8_lossy(EXPERT_BINARY).into_owned();
    let line = "# padding to the size of the real binary\n";
    while bytes.len() + line.len() <= size {
        bytes.push_str(line);
    }
    bytes.into_bytes()
}

impl FakeReleases {
    pub fn start(port: u16, mode: Mode, expert_size: usize) -> io::Result<FakeReleases> {
        let server = Server::http(("127.0.0.1", port)).map_err(io::Error::other)?;
        let port = server
            .server_addr()
            .to_ip()
            .ok_or_else(|| io::Error::other("not an IP listener"))?
            .port();
        let url = format!("http://127.0.0.1:{port}");
        let state = Arc::new(Mutex::new(State {
            github: FakeGithub::new(&url, expert_binary(expert_size)),
            mode,
            asset_log: Vec::new(),
        }));
        let server = Arc::new(server);
        let (accept_server, accept_state) = (server.clone(), state.clone());
        thread::spawn(move || {
            for request in accept_server.incoming_requests() {
                let state = accept_state.clone();
                thread::spawn(move || handle(request, &state));
            }
        });
        Ok(FakeReleases { url, state, server })
    }

    pub fn publish(&self, server: &str, version: &str, bad_digest: bool) {
        self.state
            .lock()
            .unwrap()
            .github
            .publish(server, version, bad_digest);
    }

    pub fn set_mode(&self, mode: Mode) {
        self.state.lock().unwrap().mode = mode;
    }

    pub fn asset_log(&self) -> Vec<String> {
        self.state.lock().unwrap().asset_log.clone()
    }
}

fn query(url: &str) -> HashMap<String, String> {
    url.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn handle(request: Request, state: &Mutex<State>) {
    let url = request.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    let text = |code: u16, body: String| Response::from_string(body).with_status_code(code);

    if let Some(control) = path.strip_prefix("/_control/") {
        let q = query(&url);
        let mut s = state.lock().unwrap();
        let reply = match control {
            "publish" => match (q.get("server").map(String::as_str), q.get("version")) {
                (Some(server @ ("expert" | "elp")), Some(version)) => {
                    let bad = q.get("bad_digest").is_some_and(|v| v == "1");
                    s.github.publish(server, version, bad);
                    println!(
                        "publish {server} {version}{}",
                        if bad { " bad_digest" } else { "" }
                    );
                    text(200, "ok\n".into())
                }
                _ => text(400, "publish needs server=expert|elp and version\n".into()),
            },
            "mode" => {
                let num = |k: &str, old: u64| q.get(k).and_then(|v| v.parse().ok()).unwrap_or(old);
                let limited_until = match q.get("limit_secs").and_then(|v| v.parse().ok()) {
                    Some(0) => 0,
                    Some(secs) => unix_secs() + secs,
                    None => s.mode.limited_until,
                };
                s.mode = Mode {
                    delay_ms: num("delay_ms", s.mode.delay_ms),
                    bytes_per_sec: num("bytes_per_sec", s.mode.bytes_per_sec),
                    down: q.get("down").map_or(s.mode.down, |v| v == "1"),
                    limited_until,
                    stall_after: num("stall_after", s.mode.stall_after),
                };
                println!("mode {:?}", s.mode);
                text(200, format!("{:?}\n", s.mode))
            }
            "log" => text(200, s.asset_log.iter().map(|l| format!("{l}\n")).collect()),
            _ => text(404, "no such control\n".into()),
        };
        drop(s);
        let _ = request.respond(reply);
        return;
    }

    let mode = state.lock().unwrap().mode;
    if mode.down {
        println!("down {path}");
        let _ = request.respond(text(503, "down\n".into()));
        return;
    }
    if path.starts_with("/repos/") && unix_secs() < mode.limited_until {
        println!("release {path} 403 rate limited");
        let header = |k: &str, v: &str| Header::from_bytes(k, v).expect("valid header");
        let response = text(403, "{\"message\":\"API rate limit exceeded\"}".into())
            .with_header(header("x-ratelimit-limit", "60"))
            .with_header(header("x-ratelimit-remaining", "0"))
            .with_header(header("x-ratelimit-reset", &mode.limited_until.to_string()));
        let _ = request.respond(response);
        return;
    }
    if path.starts_with("/repos/") {
        thread::sleep(Duration::from_millis(mode.delay_ms));
        let answer = state.lock().unwrap().github.release(&path).cloned();
        let Some(answer) = answer else {
            println!("release {path} 404");
            let _ = request.respond(text(404, "{\"message\":\"Not Found\"}".into()));
            return;
        };
        let etag = Header::from_bytes("ETag", answer.etag.as_bytes()).expect("valid header");
        let matched = request
            .headers()
            .iter()
            .any(|h| h.field.equiv("If-None-Match") && h.value.as_str() == answer.etag);
        println!("release {path} {}", if matched { 304 } else { 200 });
        let response = if matched {
            Response::from_data(Vec::new()).with_status_code(304)
        } else {
            Response::from_data(answer.json).with_header(
                Header::from_bytes("Content-Type", "application/json").expect("valid header"),
            )
        };
        let _ = request.respond(response.with_header(etag));
        return;
    }
    let bytes = {
        let mut s = state.lock().unwrap();
        let bytes = s.github.asset(&path).map(<[u8]>::to_vec);
        if bytes.is_some() && !path.ends_with("checksums.txt") {
            s.asset_log.push(path.clone());
        }
        bytes
    };
    let Some(bytes) = bytes else {
        println!("asset {path} 404");
        let _ = request.respond(text(404, "Not Found".into()));
        return;
    };
    println!("asset {path} {} bytes", bytes.len());
    let len = bytes.len();
    let body = Throttled {
        bytes,
        at: 0,
        bytes_per_sec: mode.bytes_per_sec,
        stall_after: mode.stall_after as usize,
        started: None,
    };
    let _ = request.respond(Response::new(
        StatusCode(200),
        Vec::new(),
        body,
        Some(len),
        None,
    ));
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A body that arrives at `bytes_per_sec` on average, and stops for good after `stall_after`
/// bytes when that is not 0.
struct Throttled {
    bytes: Vec<u8>,
    at: usize,
    bytes_per_sec: u64,
    stall_after: usize,
    started: Option<Instant>,
}

impl Read for Throttled {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stall_after > 0 && self.at >= self.stall_after {
            thread::sleep(Duration::from_secs(3600));
            return Err(io::Error::other("stalled"));
        }
        let mut n = buf.len().min(self.bytes.len() - self.at).min(64 << 10);
        if self.stall_after > 0 {
            n = n.min(self.stall_after - self.at);
        }
        if self.bytes_per_sec > 0 && n > 0 {
            let started = *self.started.get_or_insert_with(Instant::now);
            let due = Duration::from_secs_f64((self.at + n) as f64 / self.bytes_per_sec as f64);
            thread::sleep(due.saturating_sub(started.elapsed()));
        }
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// `beamarium-drive fake-releases ...`.
pub fn main(words: &[&str]) -> Result<(), String> {
    let mut port = 0u16;
    let mut mode = Mode::default();
    let mut expert_size = EXPERT_SIZE;
    let mut url = std::env::var("BEAMARIUM_RELEASES_URL").ok();
    let mut rest = Vec::new();
    let mut it = words.iter();
    while let Some(word) = it.next() {
        let mut value = || it.next().copied().ok_or(format!("{word} needs a value"));
        match *word {
            "--port" => port = value()?.parse().map_err(|_| "bad --port")?,
            "--delay-ms" => mode.delay_ms = value()?.parse().map_err(|_| "bad --delay-ms")?,
            "--bytes-per-sec" => {
                mode.bytes_per_sec = value()?.parse().map_err(|_| "bad --bytes-per-sec")?
            }
            "--expert-size" => expert_size = value()?.parse().map_err(|_| "bad --expert-size")?,
            "--url" => url = Some(value()?.to_string()),
            other => rest.push(other),
        }
    }
    let control = |path: String| -> Result<(), String> {
        let base = url
            .clone()
            .ok_or("pass --url or set BEAMARIUM_RELEASES_URL")?;
        let mut response = ureq::post(format!("{base}{path}"))
            .send_empty()
            .map_err(|e| e.to_string())?;
        print!(
            "{}",
            response
                .body_mut()
                .read_to_string()
                .map_err(|e| e.to_string())?
        );
        Ok(())
    };
    match rest.as_slice() {
        ["serve"] => {
            let fake = FakeReleases::start(port, mode, expert_size).map_err(|e| e.to_string())?;
            println!("fake_releases listening {}", fake.url);
            loop {
                thread::park();
            }
        }
        ["publish", server, version] => control(format!(
            "/_control/publish?server={server}&version={version}"
        )),
        ["publish", server, version, "--bad-digest"] => control(format!(
            "/_control/publish?server={server}&version={version}&bad_digest=1"
        )),
        ["mode", settings @ ..] => {
            let q: Vec<String> = settings
                .iter()
                .map(|s| match *s {
                    "down" => "down=1".to_string(),
                    "up" => "down=0".to_string(),
                    other => other.to_string(),
                })
                .collect();
            control(format!("/_control/mode?{}", q.join("&")))
        }
        ["log"] => control("/_control/log".into()),
        _ => Err(FAKE_USAGE.into()),
    }
}

pub const FAKE_USAGE: &str =
    "usage: beamarium-drive fake-releases serve [--port <n>] [--delay-ms <ms>]
                                   [--bytes-per-sec <n>] [--expert-size <bytes>]
       (the fake Expert is padded to the real binary's size unless --expert-size says)
       beamarium-drive fake-releases publish <expert|elp> <version> [--bad-digest] [--url <url>]
       beamarium-drive fake-releases mode [delay_ms=<ms>] [bytes_per_sec=<n>] [down|up]
                                          [limit_secs=<n>] [stall_after=<bytes>] [--url <url>]
       (limit_secs answers release requests with GitHub's rate-limit 403 for n seconds;
        stall_after stops every asset body after that many bytes, 0 for never)
       beamarium-drive fake-releases log [--url <url>]
--url defaults to $BEAMARIUM_RELEASES_URL.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_fake_releases_prints_usage_instead_of_serving() {
        assert_eq!(main(&[]), Err(FAKE_USAGE.to_string()));
        assert_eq!(main(&["--port", "0"]), Err(FAKE_USAGE.to_string()));
    }

    #[test]
    fn a_rate_limit_answers_403_with_githubs_headers_until_it_lifts() {
        let fake = FakeReleases::start(0, Mode::default(), 0).unwrap();
        fake.set_mode(Mode {
            limited_until: unix_secs() + 60,
            ..Mode::default()
        });
        let latest = format!("{}/repos/expert-lsp/expert/releases/latest", fake.url);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let response = agent.get(&latest).call().unwrap();
        assert_eq!(response.status().as_u16(), 403);
        assert_eq!(response.headers()["x-ratelimit-remaining"], "0");
        fake.set_mode(Mode::default());
        assert_eq!(agent.get(&latest).call().unwrap().status().as_u16(), 200);
    }

    #[test]
    fn the_padded_binary_still_answers_its_version() {
        let bytes = expert_binary(4096);
        assert!(bytes.len() <= 4096 && bytes.len() > 4000);
        let dir = std::env::temp_dir()
            .join(format!("bm-fake-expert-{}", std::process::id()))
            .join("0.2.4");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("expert"), &bytes).unwrap();
        let out = std::process::Command::new("sh")
            .arg(dir.join("expert"))
            .output()
            .unwrap();
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "0.2.4\n");
    }

    #[test]
    fn serves_releases_with_etags_and_logs_asset_requests() {
        let fake = FakeReleases::start(0, Mode::default(), 0).unwrap();
        let latest = format!("{}/repos/expert-lsp/expert/releases/latest", fake.url);
        let response = ureq::get(&latest).call().unwrap();
        let etag = response.headers()["etag"].to_str().unwrap().to_string();
        let again = ureq::get(&latest)
            .header("If-None-Match", &etag)
            .call()
            .unwrap();
        assert_eq!(again.status().as_u16(), 304);

        fake.publish("expert", "0.2.5", false);
        let changed = ureq::get(&latest)
            .header("If-None-Match", &etag)
            .call()
            .unwrap();
        assert_eq!(changed.status().as_u16(), 200);

        let asset = format!(
            "{}/download/expert-lsp/expert/v0.2.5/expert_darwin_arm64",
            fake.url
        );
        let mut body = ureq::get(&asset).call().unwrap();
        assert_eq!(body.body_mut().read_to_vec().unwrap(), expert_binary(0));
        assert_eq!(
            fake.asset_log(),
            ["/download/expert-lsp/expert/v0.2.5/expert_darwin_arm64"]
        );

        fake.set_mode(Mode {
            down: true,
            ..Mode::default()
        });
        let down = ureq::get(&latest).call();
        assert!(
            matches!(down, Err(ureq::Error::StatusCode(503))),
            "{down:?}"
        );
    }
}
