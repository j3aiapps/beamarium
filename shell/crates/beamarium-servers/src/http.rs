//! The two HTTP calls the store makes, behind a trait so tests never touch the network.

use std::io::{Read as _, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    NotModified,
    Ok { body: Vec<u8>, etag: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// No answer: no network, refused, reset, or timed out.
    Unreachable(String),
    /// A download answered and then stopped sending bytes: a read timed out or the
    /// connection dropped mid-body.
    Stalled(String),
    Status(u16),
    /// GitHub's rate limit answered, and no request should go out before `until`.
    RateLimited {
        until: SystemTime,
    },
    /// The body arrived but could not be written locally.
    Local(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Unreachable(e) => write!(f, "unreachable: {e}"),
            HttpError::Stalled(e) => write!(f, "stalled: {e}"),
            HttpError::Status(code) => write!(f, "HTTP {code}"),
            HttpError::RateLimited { until } => {
                let secs = until
                    .duration_since(SystemTime::now())
                    .unwrap_or_default()
                    .as_secs();
                write!(f, "rate limited for {secs} s more")
            }
            HttpError::Local(e) => write!(f, "cannot write the download: {e}"),
        }
    }
}

pub trait Http: Send + Sync {
    fn get(&self, url: &str, if_none_match: Option<&str>) -> Result<Fetched, HttpError>;

    /// Streams the body into `out`, reporting the running byte count.
    fn download(
        &self,
        url: &str,
        out: &mut dyn Write,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<(), HttpError>;
}

pub struct Ureq {
    api: ureq::Agent,
    files: ureq::Agent,
}

/// How long one read of a download may wait for bytes. A stream that stalls longer fails the
/// install instead of holding `servers/.lock` forever.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);

impl Default for Ureq {
    fn default() -> Self {
        Ureq::with_read_timeout(READ_TIMEOUT)
    }
}

impl Ureq {
    pub fn with_read_timeout(per_read: Duration) -> Self {
        let agent = |body: Option<Duration>| -> ureq::Agent {
            ureq::Agent::config_builder()
                .user_agent("beamarium")
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_recv_response(Some(Duration::from_secs(30)))
                .timeout_recv_body(body)
                .timeout_per_read(Some(per_read))
                .build()
                .into()
        };
        Ureq {
            api: agent(Some(Duration::from_secs(30))),
            files: agent(None),
        }
    }
}

/// When a 403 or 429 is GitHub's rate limit, the time it lifts. GitHub sends
/// `x-ratelimit-remaining: 0` with `x-ratelimit-reset` for the primary limit and `retry-after`
/// for the secondary one; a 429 without either means wait a minute.
pub fn rate_limit(
    status: u16,
    header: impl Fn(&str) -> Option<String>,
    now: SystemTime,
) -> Option<SystemTime> {
    if status != 403 && status != 429 {
        return None;
    }
    let secs = |name: &str| header(name)?.trim().parse::<u64>().ok();
    if let Some(after) = secs("retry-after") {
        return Some(now + Duration::from_secs(after));
    }
    let exhausted = header("x-ratelimit-remaining").is_some_and(|r| r.trim() == "0");
    if exhausted {
        let reset = secs("x-ratelimit-reset").map(|s| UNIX_EPOCH + Duration::from_secs(s));
        return Some(
            reset
                .filter(|r| *r > now)
                .unwrap_or(now + Duration::from_secs(60)),
        );
    }
    (status == 429).then(|| now + Duration::from_secs(60))
}

fn unreachable(e: impl std::fmt::Display) -> HttpError {
    HttpError::Unreachable(e.to_string())
}

impl Http for Ureq {
    fn get(&self, url: &str, if_none_match: Option<&str>) -> Result<Fetched, HttpError> {
        let mut request = self
            .api
            .get(url)
            .header("Accept", "application/vnd.github+json");
        if let Some(tag) = if_none_match {
            request = request.header("If-None-Match", tag);
        }
        let mut response = request.call().map_err(unreachable)?;
        match response.status().as_u16() {
            304 => Ok(Fetched::NotModified),
            200 => {
                let etag = response
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let body = response.body_mut().read_to_vec().map_err(unreachable)?;
                Ok(Fetched::Ok { body, etag })
            }
            code => {
                let header = |name: &str| {
                    let value = response.headers().get(name)?.to_str().ok()?;
                    Some(value.to_string())
                };
                match rate_limit(code, header, SystemTime::now()) {
                    Some(until) => Err(HttpError::RateLimited { until }),
                    None => Err(HttpError::Status(code)),
                }
            }
        }
    }

    fn download(
        &self,
        url: &str,
        out: &mut dyn Write,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<(), HttpError> {
        let mut response = self.files.get(url).call().map_err(unreachable)?;
        if response.status().as_u16() != 200 {
            return Err(HttpError::Status(response.status().as_u16()));
        }
        let mut reader = response.body_mut().as_reader();
        let mut buf = vec![0u8; 256 << 10];
        let mut total = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| HttpError::Stalled(e.to_string()))?;
            if n == 0 {
                return Ok(());
            }
            out.write_all(&buf[..n])
                .map_err(|e| HttpError::Local(e.to_string()))?;
            total += n as u64;
            on_bytes(total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::net::TcpListener;
    use std::time::Instant;

    #[test]
    fn a_download_that_stalls_mid_body_fails_instead_of_hanging() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/asset", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n0123456789")
                .unwrap();
            stream.flush().unwrap();
            // Holds the connection open without sending the rest.
            std::thread::sleep(Duration::from_secs(3));
        });
        let started = Instant::now();
        let mut out = Vec::new();
        let result = Ureq::with_read_timeout(Duration::from_millis(300)).download(
            &url,
            &mut out,
            &mut |_| {},
        );
        assert!(matches!(result, Err(HttpError::Stalled(_))), "{result:?}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "gave up in time"
        );
        server.join().unwrap();
    }

    #[test]
    fn rate_limit_answers_are_told_apart_from_other_errors() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let headers = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            rate_limit(
                403,
                headers(&[
                    ("x-ratelimit-remaining", "0"),
                    ("x-ratelimit-reset", "1000600")
                ]),
                now
            ),
            Some(UNIX_EPOCH + Duration::from_secs(1_000_600))
        );
        assert_eq!(
            rate_limit(403, headers(&[("retry-after", "30")]), now),
            Some(now + Duration::from_secs(30))
        );
        assert_eq!(
            rate_limit(429, headers(&[]), now),
            Some(now + Duration::from_secs(60))
        );
        assert_eq!(
            rate_limit(403, headers(&[("x-ratelimit-remaining", "12")]), now),
            None,
            "a 403 with quota left is not the rate limit"
        );
        assert_eq!(rate_limit(503, headers(&[("retry-after", "5")]), now), None);
    }
}
