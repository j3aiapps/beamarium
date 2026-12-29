//! "Sign in with ChatGPT", as OpenAI describes it for open-source apps, so that Codex can
//! work under the user's ChatGPT plan. The sign-in happens in the user's browser. What
//! comes back is kept in one file that only the user can read, and goes nowhere but to
//! OpenAI.
//!
//! Codex asks for the access token by running this program (`--chatgpt-token`), so the
//! token is in no command line and in no environment that the commands of a chat inherit.

use std::io::{self, Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::{digest, signature};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use super::session::Model;

/// The app's name as OpenAI shows it. Codex sends the same one with each request.
pub const APP: &str = "Beamarium";
/// Where the user sees and limits what Beamarium uses of the plan.
pub const USAGE: &str = "https://chatgpt.com/settings/usage";

const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The client that a first sign-in names. OpenAI answers with one for this user.
const NEW_CLIENT: &str = "dynamic_agent_client";
const CALLBACK: &str = "/auth/callback";
const SIGN_IN_TIME: Duration = Duration::from_secs(10 * 60);
/// How long before its end a token is renewed, in seconds.
const EARLY: u64 = 5 * 60;
/// Answers that mean the renewal token will never work again.
const ENDED: &[&str] = &[
    "invalid_grant",
    "invalid_refresh_token",
    "token_expired",
    "refresh_token_expired",
    "refresh_token_invalidated",
    "refresh_token_reused",
];

/// A stand-in for OpenAI's servers, for tests of a debug build.
pub fn stand_in() -> Option<String> {
    let set = std::env::var("BEAMARIUM_TEST_OPENAI").ok();
    set.filter(|_| cfg!(debug_assertions))
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    /// This Mac, to OpenAI: a random name, made once.
    host: String,
    account: Option<Registration>,
    /// The user has read that their plan is in use.
    #[serde(default)]
    welcomed: bool,
}

/// What OpenAI knows the app by for one account. It outlives a sign-out.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Registration {
    client_id: String,
    subject: Option<String>,
    email: Option<String>,
    /// The user signed in but did not let the app use the plan.
    #[serde(default)]
    declined: bool,
    /// The models that OpenAI offers this account, the first of which is the default. Codex
    /// by itself may choose one that the account does not have.
    #[serde(default)]
    models: Vec<Model>,
    tokens: Option<Tokens>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Tokens {
    access: String,
    refresh: String,
    /// In seconds since 1970.
    ends: u64,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tokens until {}", self.ends)
    }
}

/// What the app shows of the sign-in.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub signed_in: bool,
    pub email: Option<String>,
    /// An account was used here before, so a sign-in goes back to it.
    pub known: bool,
    pub welcomed: bool,
    pub models: Vec<Model>,
}

pub const SIGNED_OUT: &str = "ChatGPT is not signed in.";

#[derive(Debug, PartialEq)]
pub enum Failure {
    /// The user has to sign in again.
    SignedOut,
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::SignedOut => write!(f, "{SIGNED_OUT}"),
            Failure::Other(why) => write!(f, "{why}"),
        }
    }
}

impl From<String> for Failure {
    fn from(why: String) -> Self {
        Failure::Other(why)
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Other(format!("The sign-in could not be saved: {e}"))
    }
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    let filled = SystemRandom::new().fill(&mut bytes);
    filled.expect("macOS gives random bytes");
    bytes
}

fn secret() -> String {
    BASE64.encode(random::<32>())
}

fn new_host() -> String {
    let mut b = random::<16>();
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// The file that keeps the sign-in. Every window and Codex itself share it, so each change
/// is made under a lock.
#[derive(Debug, Clone)]
pub struct Store {
    pub file: PathBuf,
    /// OpenAI's sign-in server.
    issuer: String,
}

impl Store {
    pub fn new(file: PathBuf) -> Store {
        let issuer = stand_in().unwrap_or(ISSUER.into());
        Store { file, issuer }
    }

    /// Where Codex sends its requests.
    pub fn api(&self) -> String {
        match self.issuer == ISSUER {
            true => RESOURCE.into(),
            false => self.at("/v1"),
        }
    }

    fn at(&self, path: &str) -> String {
        format!("{}{path}", self.issuer)
    }

    fn load(&self) -> Saved {
        let text = std::fs::read_to_string(&self.file).unwrap_or_default();
        let mut saved: Saved = serde_json::from_str(&text).unwrap_or_default();
        if saved.host.is_empty() {
            saved.host = new_host();
        }
        saved
    }

    fn save(&self, saved: &Saved) -> io::Result<()> {
        let part = self.file.with_extension("part");
        match std::fs::remove_file(&part) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut open = std::fs::OpenOptions::new();
        let mut file = open.write(true).create_new(true).mode(0o600).open(&part)?;
        file.write_all(serde_json::to_string_pretty(saved)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&part, &self.file)
    }

    fn lock(&self) -> io::Result<std::fs::File> {
        if let Some(dir) = self.file.parent() {
            let mut make = std::fs::DirBuilder::new();
            make.recursive(true).mode(0o700).create(dir)?;
        }
        let mut open = std::fs::OpenOptions::new();
        open.create(true).truncate(false).write(true).mode(0o600);
        let file = open.open(self.file.with_extension("lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn change(&self, make: impl FnOnce(&mut Saved)) -> io::Result<()> {
        let _lock = self.lock()?;
        let mut saved = self.load();
        make(&mut saved);
        self.save(&saved)
    }

    pub fn status(&self) -> Status {
        let saved = self.load();
        let account = saved.account.as_ref();
        Status {
            signed_in: account.is_some_and(|a| a.tokens.is_some()),
            email: account.and_then(|a| a.email.clone()),
            known: account.is_some(),
            welcomed: saved.welcomed,
            models: account.map(|a| a.models.clone()).unwrap_or_default(),
        }
    }

    pub fn welcomed(&self) -> io::Result<()> {
        self.change(|saved| saved.welcomed = true)
    }

    /// The token that Codex sends to OpenAI, renewed when it is about to end, or at once
    /// when `renew` says that OpenAI no longer took it.
    pub fn token(&self, renew: bool) -> Result<String, Failure> {
        // One renewal at a time: each one makes the token before it useless.
        let _lock = self.lock()?;
        let mut saved = self.load();
        let account = saved.account.as_mut().ok_or(Failure::SignedOut)?;
        let tokens = account.tokens.clone().ok_or(Failure::SignedOut)?;
        if !renew && now() + EARLY < tokens.ends {
            return Ok(tokens.access);
        }
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", &account.client_id),
            ("refresh_token", &tokens.refresh),
            ("resource", RESOURCE),
        ];
        let granted = match post(&self.at("/api/accounts/oauth/token"), &form) {
            Ok(body) => Granted::read(&body)?,
            Err(Refusal::Said(code)) if ENDED.contains(&code.as_str()) => {
                account.tokens = None;
                self.save(&saved)?;
                return Err(Failure::SignedOut);
            }
            // The one at hand may still have a few minutes.
            Err(_) if !renew && now() < tokens.ends => return Ok(tokens.access),
            Err(refusal) => return Err(refusal.failure("renew the ChatGPT sign-in")),
        };
        if !granted.plan {
            account.tokens = None;
            account.declined = true;
            self.save(&saved)?;
            return Err(Failure::SignedOut);
        }
        let access = granted.access.clone();
        account.tokens = Some(granted.tokens(Some(tokens.refresh))?);
        // Before anything else, since the tokens before these are now useless.
        self.save(&saved)?;
        if let Some(models) = self.models(&access)
            && let Some(account) = &mut saved.account
        {
            account.models = models;
            self.save(&saved)?;
        }
        Ok(access)
    }

    /// Asks for the models, for a sign-in that was saved without them.
    pub fn look_up_models(&self) -> Result<(), Failure> {
        let access = self.token(false)?;
        if let Some(models) = self.models(&access) {
            self.change(|saved| {
                if let Some(account) = &mut saved.account {
                    account.models = models;
                }
            })?;
        }
        Ok(())
    }

    fn models(&self, access: &str) -> Option<Vec<Model>> {
        let ask = agent().get(format!("{}/models", self.api()));
        let ask = ask.header("Authorization", format!("Bearer {access}"));
        let ask = ask.config().timeout_global(Some(Duration::from_secs(8)));
        let list = answer(ask.build().call()).ok()?;
        let listed = list["models"].as_array()?.iter();
        let listed = listed.filter(|model| model["visibility"] == "list");
        let models = listed.filter_map(|model| {
            let id = model["slug"].as_str()?;
            Some(Model {
                id: id.into(),
                name: model["display_name"].as_str().unwrap_or(id).into(),
                more: false,
            })
        });
        Some(models.collect()).filter(|models: &Vec<_>| !models.is_empty())
    }

    /// Ends the sign-in. False means that OpenAI did not confirm it.
    pub fn sign_out(&self) -> io::Result<bool> {
        let _lock = self.lock()?;
        let mut saved = self.load();
        let Some(account) = &mut saved.account else {
            return Ok(true);
        };
        let Some(tokens) = account.tokens.take() else {
            return Ok(true);
        };
        let form = [
            ("token", tokens.refresh.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", &account.client_id),
        ];
        let revoke = || post(&self.at("/api/accounts/oauth/revoke"), &form).is_ok();
        let confirmed = revoke() || {
            sleep(Duration::from_secs(1));
            revoke()
        };
        self.save(&saved)?;
        Ok(confirmed)
    }
}

enum Refusal {
    /// OpenAI's code for what is wrong.
    Said(String),
    Unreachable(String),
}

impl Refusal {
    fn failure(self, what: &str) -> Failure {
        Failure::Other(match self {
            Refusal::Said(code) => format!("OpenAI did not {what}: {code}"),
            Refusal::Unreachable(why) => format!("OpenAI could not be reached: {why}"),
        })
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("beamarium")
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn post(url: &str, form: &[(&str, &str)]) -> Result<Value, Refusal> {
    let sent = agent().post(url).send_form(form.iter().copied());
    answer(sent)
}

fn answer(sent: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Value, Refusal> {
    let unreachable = |e: ureq::Error| Refusal::Unreachable(e.to_string());
    let mut response = sent.map_err(unreachable)?;
    let status = response.status().as_u16();
    let body = response.body_mut().with_config().limit(1 << 20);
    let text = body.read_to_string().map_err(unreachable)?;
    let body: Value = serde_json::from_str(&text).unwrap_or_default();
    if status == 200 {
        return Ok(body);
    }
    let error = &body["error"];
    let code = error.as_str().or(error["code"].as_str());
    let code = code.map(Into::into);
    Err(Refusal::Said(code.unwrap_or(format!("HTTP {status}"))))
}

struct Granted {
    access: String,
    refresh: Option<String>,
    id: Option<String>,
    lasts: u64,
    plan: bool,
}

impl Granted {
    fn read(body: &Value) -> Result<Granted, Failure> {
        let text = |key: &str| body[key].as_str().map(String::from);
        let scopes = body["scope"].as_str().unwrap_or_default();
        Ok(Granted {
            access: text("access_token").ok_or("OpenAI sent no access token.".to_string())?,
            refresh: text("refresh_token"),
            id: text("id_token"),
            lasts: body["expires_in"].as_u64().unwrap_or(3600),
            plan: scopes.split_whitespace().any(|s| s == PLAN_SCOPE),
        })
    }

    fn tokens(self, before: Option<String>) -> Result<Tokens, Failure> {
        let refresh = self.refresh.or(before);
        Ok(Tokens {
            access: self.access,
            refresh: refresh.ok_or("OpenAI sent no renewal token.".to_string())?,
            ends: now() + self.lasts,
        })
    }
}

/// One try at signing in, from the page in the browser to the saved tokens.
pub struct Attempt {
    store: Store,
    listener: TcpListener,
    /// The page to open.
    pub page: String,
    back: String,
    state: String,
    nonce: String,
    verifier: String,
    /// The account to go back to. Without one, OpenAI registers the app for a new one.
    account: Option<Registration>,
}

impl Attempt {
    /// `another` leaves the account that was used here before.
    pub fn new(store: &Store, another: bool) -> io::Result<Attempt> {
        store.change(|_| ())?;
        let saved = store.load();
        let account = saved.account.filter(|_| !another);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let back = format!("http://127.0.0.1:{port}{CALLBACK}");
        let (state, nonce, verifier) = (secret(), secret(), secret());
        let challenge = BASE64.encode(digest::digest(&digest::SHA256, verifier.as_bytes()));
        let page = store.at("/api/accounts/authorize");
        let mut page = Url::parse(&page).map_err(io::Error::other)?;
        {
            let mut query = page.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &back)
                .append_pair("scope", SCOPES)
                .append_pair("resource", RESOURCE)
                .append_pair("ext_agent_host_id", &saved.host)
                .append_pair("state", &state)
                .append_pair("nonce", &nonce)
                .append_pair("code_challenge_method", "S256")
                .append_pair("code_challenge", &challenge);
            match &account {
                None => {
                    query
                        .append_pair("client_id", NEW_CLIENT)
                        .append_pair("agent_name_hint", APP);
                }
                Some(account) => {
                    query.append_pair("client_id", &account.client_id);
                    if let Some(email) = &account.email {
                        query.append_pair("login_hint", email);
                    }
                    if account.declined {
                        query.append_pair("prompt", "consent");
                    }
                }
            }
        }
        Ok(Attempt {
            store: store.clone(),
            listener,
            page: page.into(),
            back,
            state,
            nonce,
            verifier,
            account,
        })
    }

    /// Waits for the browser to come back. Not for the UI thread.
    pub fn finish(self, stop: &AtomicBool) -> Result<(), Failure> {
        let by = Instant::now() + SIGN_IN_TIME;
        while !stop.load(Ordering::Relaxed) {
            if Instant::now() > by {
                return Err("The sign-in took too long.".to_string().into());
            }
            let Ok((mut stream, _)) = self.listener.accept() else {
                sleep(Duration::from_millis(100));
                continue;
            };
            let Some(query) = asked(&mut stream).and_then(|target| self.callback(&target)) else {
                reply(&mut stream, 404, "There is nothing here.");
                continue;
            };
            let done = query.and_then(|back| self.take(back));
            match &done {
                Ok(()) => reply(&mut stream, 200, "You are signed in. Go back to Beamarium."),
                Err(_) => reply(
                    &mut stream,
                    200,
                    "The sign-in did not finish. Go back to Beamarium.",
                ),
            }
            return done;
        }
        Err("The sign-in was cancelled.".to_string().into())
    }

    /// The code and the client that the browser brings. None is a request that does not
    /// belong to this try, which any program on the Mac can send.
    fn callback(&self, target: &str) -> Option<Result<Back, Failure>> {
        let url = Url::parse("http://127.0.0.1").ok()?.join(target).ok()?;
        let one = |name: &str| {
            let mut all = url.query_pairs().filter(|(key, _)| key == name);
            all.next().map(|(_, value)| value.into_owned())
        };
        if url.path() != CALLBACK || one("state")? != self.state {
            return None;
        }
        if one("iss").is_some_and(|iss| iss != self.store.issuer) {
            return Some(Err("The answer did not come from OpenAI."
                .to_string()
                .into()));
        }
        if let Some(error) = one("error") {
            return Some(Err(match error.as_str() {
                "access_denied" => "You did not allow it in the browser.".to_string(),
                error => format!("OpenAI refused the sign-in: {error}"),
            }
            .into()));
        }
        let known = self.account.as_ref().map(|a| a.client_id.clone());
        let client = match (known, one("client_id")) {
            (Some(known), Some(sent)) if known != sent => {
                Err("OpenAI answered for another account.".to_string())
            }
            (Some(known), _) => Ok(known),
            (None, Some(sent)) if sent != NEW_CLIENT => Ok(sent),
            (None, _) => Err("OpenAI did not finish registering Beamarium.".to_string()),
        };
        Some(match (client, one("code")) {
            (Ok(client_id), Some(code)) => Ok(Back { client_id, code }),
            (Err(why), _) => Err(why.into()),
            (_, None) => Err("OpenAI sent no code.".to_string().into()),
        })
    }

    fn take(&self, back: Back) -> Result<(), Failure> {
        let mut account = self.account.clone().unwrap_or(Registration {
            client_id: back.client_id,
            subject: None,
            email: None,
            declined: false,
            models: Vec::new(),
            tokens: None,
        });
        // The next try goes on with this registration, even if this one fails from here on.
        if self.account.is_none() {
            self.keep(&account)?;
        }
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", &account.client_id),
            ("code", &back.code),
            ("code_verifier", &self.verifier),
            ("redirect_uri", &self.back),
            ("resource", RESOURCE),
        ];
        let body = post(&self.store.at("/api/accounts/oauth/token"), &form)
            .map_err(|refusal| refusal.failure("finish the sign-in"))?;
        let granted = Granted::read(&body)?;
        let keys = agent().get(self.store.at("/.well-known/jwks.json"));
        let keys = answer(keys.call()).map_err(|r| r.failure("give its keys"))?;
        let id = granted.id.as_deref().unwrap_or_default();
        let who = check(
            id,
            &keys,
            &self.store.issuer,
            &account.client_id,
            &self.nonce,
            now(),
        )
        .map_err(|why| Failure::Other(format!("The sign-in could not be checked: {why}")))?;
        if account.subject.as_ref().is_some_and(|s| *s != who.subject) {
            return Err(
                "That is another account than before. To switch, open Settings, choose Assistant, \
                 and then Use another account."
                    .to_string()
                    .into(),
            );
        }
        account.subject = Some(who.subject);
        account.email = who.email;
        account.declined = !granted.plan;
        account.tokens = match granted.plan {
            true => {
                if let Some(models) = self.store.models(&granted.access) {
                    account.models = models;
                }
                Some(granted.tokens(None)?)
            }
            false => None,
        };
        self.keep(&account)?;
        match account.declined {
            true => Err(
                "Beamarium was not allowed to use your ChatGPT plan. Sign in again to allow it."
                    .to_string()
                    .into(),
            ),
            false => Ok(()),
        }
    }

    fn keep(&self, account: &Registration) -> io::Result<()> {
        self.store
            .change(|saved| saved.account = Some(account.clone()))
    }
}

struct Back {
    client_id: String,
    code: String,
}

/// The target of a `GET`, from the first line of a request.
fn asked(stream: &mut TcpStream) -> Option<String> {
    stream.set_nonblocking(false).ok()?;
    let wait = Some(Duration::from_secs(2));
    stream.set_read_timeout(wait).ok()?;
    stream.set_write_timeout(wait).ok()?;
    let by = Instant::now() + Duration::from_secs(5);
    let (mut read, mut chunk) = (Vec::new(), [0; 2048]);
    while !read.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut chunk).ok().filter(|n| *n > 0)?;
        read.extend_from_slice(&chunk[..n]);
        if read.len() > 32 * 1024 || Instant::now() > by {
            return None;
        }
    }
    let text = String::from_utf8_lossy(&read);
    let mut words = text.lines().next()?.split(' ');
    (words.next()? == "GET").then(|| words.next().map(String::from))?
}

fn reply(stream: &mut TcpStream, status: u16, text: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Beamarium</title>\
         <body style=\"font:17px -apple-system;margin:20vh auto;text-align:center\">{text}"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status} OK\r\ncontent-type: text/html; charset=utf-8\r\n\
         content-length: {}\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\n\
         connection: close\r\n\r\n{page}",
        page.len()
    );
}

#[derive(Debug, PartialEq)]
struct Identity {
    subject: String,
    email: Option<String>,
}

/// Checks that OpenAI made this ID token, for this client and this try.
fn check(
    token: &str,
    keys: &Value,
    issuer: &str,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<Identity, &'static str> {
    let (signed, sig) = token.rsplit_once('.').ok_or("it is not a token")?;
    let (head, claims) = signed.split_once('.').ok_or("it is not a token")?;
    let bytes = |text: &str| BASE64.decode(text).map_err(|_| "it is not a token");
    let json = |text: &str| {
        let read = serde_json::from_slice::<Value>(&bytes(text)?);
        read.map_err(|_| "it is not a token")
    };
    let head = json(head)?;
    if head["alg"] != "RS256" {
        return Err("it is signed in another way");
    }
    let mut known = keys["keys"].as_array().into_iter().flatten();
    let key = known
        .find(|key| key["kty"] == "RSA" && key["kid"].is_string() && key["kid"] == head["kid"])
        .ok_or("its key is not OpenAI's")?;
    let part = |name: &str| bytes(key[name].as_str().unwrap_or_default());
    let key = signature::RsaPublicKeyComponents {
        n: part("n")?,
        e: part("e")?,
    };
    let algorithm = &signature::RSA_PKCS1_2048_8192_SHA256;
    key.verify(algorithm, signed.as_bytes(), &bytes(sig)?)
        .map_err(|_| "its signature is wrong")?;

    let claims = json(claims)?;
    if claims["iss"] != issuer {
        return Err("another service made it");
    }
    let ours = match &claims["aud"] {
        Value::Array(all) => {
            all.iter().any(|a| a == client_id) && (all.len() == 1 || claims["azp"] == client_id)
        }
        one => one == client_id,
    };
    if !ours {
        return Err("it is for another app");
    }
    if claims["exp"].as_u64().is_none_or(|end| end + 5 < now) {
        return Err("it has ended");
    }
    if claims["nonce"] != nonce {
        return Err("it is from another sign-in");
    }
    let subject = claims["sub"].as_str().filter(|s| !s.is_empty());
    Ok(Identity {
        subject: subject.ok_or("it names no account")?.into(),
        email: claims["email"].as_str().map(Into::into),
    })
}

/// Prints the token for Codex, and nothing else.
pub fn print_token(file: &Path) -> Result<(), Failure> {
    let store = Store::new(file.into());
    println!("{}", store.token(false)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::mpsc::{Receiver, channel};

    use serde_json::json;

    use super::*;

    /// The public half of a key that was made for this test and thrown away, and a token
    /// that it signed.
    const KEY: &str = "sl9BMV45UTu3xyaKc5EJQyS8BwppVr3uqvpSg095qumHzetY2tLsVaUf-AKLIKVZIhUS5NV8KmTvtCdro66xoGsinsbs02wUmkasy5N8nVuVoVeZ26sHGtuQpcBusbCezyzIxnmGiwgsDluZRSZ7J2iuLslCFKZBtbkJjeOftZmJyfCUG0AdOXC0jy7QK2MFvPmBNakUNVMXXWOJ5t-3eBEbo1dUEoK9WA-g7rDlS-C4-gNKzf8M_C3BZoQJCGmbgbxF70TAr2z2GxG-QRGMAVP4wnNPYu7UnslZWUihSk9dlmK31E9FQcDN7L4wYvHChiwIWdDsYIIrebojOhRRdQ";
    const TOKEN: &str = "eyJhbGciOiAiUlMyNTYiLCAia2lkIjogInRlc3QifQ.eyJpc3MiOiAiaHR0cHM6Ly9hdXRoLm9wZW5haS5jb20iLCAiYXVkIjogImFwcF8xIiwgImV4cCI6IDIwMDAsICJub25jZSI6ICJuIiwgInN1YiI6ICJ1c2VyIiwgImVtYWlsIjogInNvbWVvbmVAZXhhbXBsZS5jb20ifQ.BfQ0GNIA9NUA-FjIUBM7jT1pJ1q8qSN5afussgdNV89W1ab3gl9fNIgMUCqnv1URytja2e-mHjGx2OjCCciiyCvHZa-gfWmyPETpK38TR5xFxjusCCrQZZ3P9KZtRqNZo2OQK8FMW-9_KHDGGOw8_tOBcXS2WpT8t3S7t6tk4niIslGS8-owfa1Huq8JHp5DOaLqlDebbBcoVqQY_43zFz9xv9me30IeeFlSvT0kl_cXG6u0jaPfP2ccR4SwlBqsLPbu87pgayr1R3pjD8uWxwFD4Fqgusc7mVzsfiU4fBYkHZR2mBhKHj-jyL24inAfGRE9-psPU3orfP2x0lIFxA";

    fn keys() -> Value {
        json!({"keys": [{"kty": "RSA", "kid": "test", "n": KEY, "e": "AQAB"}]})
    }

    /// A server that gives these answers in turn, and tells what it was asked.
    fn server(answers: Vec<(u16, Value)>) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let (heard, asked) = channel();
        std::thread::spawn(move || {
            for (status, body) in answers {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    if line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let mut form = vec![0; length];
                reader.read_exact(&mut form).unwrap();
                let first = head.lines().next().unwrap();
                let form = String::from_utf8(form).unwrap();
                heard.send(format!("{first} {form}")).unwrap();
                let body = body.to_string();
                write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (at, asked)
    }

    fn account(ends: u64) -> Registration {
        Registration {
            client_id: "app_1".into(),
            subject: Some("user".into()),
            email: Some("someone@example.com".into()),
            declined: false,
            models: Vec::new(),
            tokens: Some(Tokens {
                access: "access-1".into(),
                refresh: "refresh-1".into(),
                ends,
            }),
        }
    }

    fn store(dir: &Path, issuer: &str, account: Option<Registration>) -> Store {
        let store = Store {
            file: dir.join("data/account.json"),
            issuer: issuer.into(),
        };
        store.change(|saved| saved.account = account).unwrap();
        store
    }

    fn renewed(scope: &str) -> Value {
        json!({"access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 3600,
               "scope": scope})
    }

    #[test]
    fn an_id_token_counts_only_when_openai_made_it_for_this_sign_in() {
        let ok = |token: &str, keys: &Value, iss: &str, client: &str, nonce: &str, now: u64| {
            check(token, keys, iss, client, nonce, now)
        };
        let who = ok(TOKEN, &keys(), ISSUER, "app_1", "n", 1000).unwrap();
        assert_eq!(who.subject, "user");
        assert_eq!(who.email.as_deref(), Some("someone@example.com"));

        let mut parts: Vec<&str> = TOKEN.split('.').collect();
        let forged = json!({"iss": ISSUER, "aud": "app_1", "exp": 2000, "nonce": "n", "sub": "x"});
        let forged = BASE64.encode(forged.to_string());
        parts[1] = &forged;
        let forged = parts.join(".");
        let none = BASE64.encode(r#"{"alg":"none","kid":"test"}"#);
        parts[0] = &none;
        let unsigned = parts.join(".");
        let no_keys = json!({"keys": []});
        for bad in [
            ok(&forged, &keys(), ISSUER, "app_1", "n", 1000),
            ok(&unsigned, &keys(), ISSUER, "app_1", "n", 1000),
            ok("", &keys(), ISSUER, "app_1", "n", 1000),
            ok(TOKEN, &no_keys, ISSUER, "app_1", "n", 1000),
            ok(TOKEN, &keys(), "https://example.com", "app_1", "n", 1000),
            ok(TOKEN, &keys(), ISSUER, "app_2", "n", 1000),
            ok(TOKEN, &keys(), ISSUER, "app_1", "m", 1000),
            ok(TOKEN, &keys(), ISSUER, "app_1", "n", 2006),
        ] {
            assert!(bad.is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_page_registers_the_app_once_and_then_goes_back_to_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), ISSUER, None);
        let query = |attempt: &Attempt| -> std::collections::HashMap<String, String> {
            let page = Url::parse(&attempt.page).unwrap();
            page.query_pairs().into_owned().collect()
        };
        let first = Attempt::new(&store, false).unwrap();
        let asks = query(&first);
        assert!(
            first
                .page
                .starts_with("https://auth.openai.com/api/accounts/authorize?")
        );
        assert_eq!(asks["client_id"], NEW_CLIENT);
        assert_eq!(asks["agent_name_hint"], "Beamarium");
        assert_eq!(asks["scope"], SCOPES);
        assert_eq!(asks["resource"], RESOURCE);
        assert!(asks["redirect_uri"].starts_with("http://127.0.0.1:"));
        assert!(asks["ext_agent_host_id"].starts_with("urn:uuid:"));
        let hashed = digest::digest(&digest::SHA256, first.verifier.as_bytes());
        assert_eq!(asks["code_challenge"], BASE64.encode(hashed));
        assert!(!first.page.contains(&first.verifier));

        store.change(|s| s.account = Some(account(0))).unwrap();
        let again = query(&Attempt::new(&store, false).unwrap());
        assert_eq!(again["client_id"], "app_1");
        assert_eq!(again["login_hint"], "someone@example.com");
        assert_eq!(again["ext_agent_host_id"], asks["ext_agent_host_id"]);
        assert_ne!(again["state"], asks["state"]);
        assert!(!again.contains_key("agent_name_hint"));
        let another = query(&Attempt::new(&store, true).unwrap());
        assert_eq!(another["client_id"], NEW_CLIENT);
    }

    #[test]
    fn only_the_browser_of_this_try_can_finish_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = store(dir.path(), ISSUER, None);
        let new = Attempt::new(&store, false).unwrap();
        let state = new.state.clone();
        let back = |attempt: &Attempt, rest: &str| {
            let back = attempt.callback(&format!("{CALLBACK}?state={}{rest}", attempt.state));
            back.unwrap().map(|b| (b.client_id, b.code))
        };
        assert!(
            new.callback(&format!("{CALLBACK}?state=x&code=c&client_id=a"))
                .is_none()
        );
        assert!(
            new.callback(&format!("{CALLBACK}?code=c&client_id=a"))
                .is_none()
        );
        assert!(
            new.callback(&format!("/other?state={state}&code=c"))
                .is_none()
        );

        let done = Ok(("app_1".to_string(), "c".to_string()));
        assert_eq!(back(&new, "&code=c&client_id=app_1"), done);
        assert!(back(&new, "&code=c").is_err());
        assert!(back(&new, "&client_id=app_1").is_err());
        assert!(back(&new, "&code=c&client_id=app_1&iss=https://example.com").is_err());
        let denied = back(&new, "&error=access_denied").unwrap_err();
        assert_eq!(denied.to_string(), "You did not allow it in the browser.");

        store.change(|s| s.account = Some(account(0))).unwrap();
        let known = Attempt::new(&store, false).unwrap();
        assert_eq!(back(&known, "&code=c"), done);
        assert!(back(&known, "&code=c&client_id=app_2").is_err());
    }

    fn models() -> Value {
        json!({"models": [{"slug": "hidden", "visibility": "hide"},
                          {"slug": "first", "display_name": "First", "visibility": "list"},
                          {"slug": "second", "visibility": "list"}]})
    }

    #[test]
    fn a_token_is_renewed_near_its_end_and_replaces_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        let (at, asked) = server(vec![
            (200, renewed(SCOPES)),
            (200, models()),
            (200, renewed(SCOPES)),
            (503, json!({})),
        ]);
        let store = store(dir.path(), &at, Some(account(now() + 3600)));
        assert_eq!(store.token(false).unwrap(), "access-1");
        assert!(asked.try_recv().is_err());

        store
            .change(|s| s.account = Some(account(now() + 60)))
            .unwrap();
        // Two windows at once: the second one finds the new token.
        let other = store.clone();
        let other = std::thread::spawn(move || other.token(false).unwrap());
        assert_eq!(store.token(false).unwrap(), "access-2");
        assert_eq!(other.join().unwrap(), "access-2");
        let form = asked.recv().unwrap();
        assert!(form.starts_with("POST /api/accounts/oauth/token"), "{form}");
        assert!(form.contains("refresh_token=refresh-1"), "{form}");
        assert!(asked.recv().unwrap().starts_with("GET /v1/models"));
        assert!(asked.try_recv().is_err());
        let names = || store.status().models.into_iter().map(|m| (m.id, m.name));
        let names = || names().collect::<Vec<_>>();
        let pair = |id: &str, name: &str| (id.to_string(), name.to_string());
        let listed = [pair("first", "First"), pair("second", "second")];
        assert_eq!(names(), listed);

        assert_eq!(store.token(true).unwrap(), "access-2");
        assert!(asked.recv().unwrap().contains("refresh_token=refresh-2"));
        assert_eq!(names(), listed);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&store.file), 0o600);
        assert!(!format!("{:?}", store.load()).contains("access-2"));
    }

    #[test]
    fn a_failed_renewal_signs_out_only_when_openai_ended_it() {
        let dir = tempfile::tempdir().unwrap();
        let ended = json!({"error": {"code": "refresh_token_reused"}});
        let no_plan = renewed("openid profile email");
        let (at, _asked) = server(vec![
            (503, json!({})),
            (503, json!({})),
            (400, json!({"error": "invalid_client"})),
            (400, ended),
            (200, no_plan),
        ]);
        let store = store(dir.path(), &at, Some(account(now() + 60)));
        assert_eq!(store.token(false).unwrap(), "access-1");
        for _ in 0..2 {
            assert!(matches!(store.token(true), Err(Failure::Other(_))));
            assert!(store.status().signed_in);
        }
        for _ in 0..2 {
            assert_eq!(store.token(true), Err(Failure::SignedOut));
            assert!(!store.status().signed_in);
            assert!(store.status().known);
            store.change(|s| s.account = Some(account(0))).unwrap();
        }
    }

    #[test]
    fn signing_out_forgets_the_tokens_even_when_openai_does_not_answer() {
        let dir = tempfile::tempdir().unwrap();
        let (at, asked) = server(vec![(200, json!({}))]);
        let store = store(dir.path(), &at, Some(account(now() + 3600)));
        let host = store.load().host;
        assert!(store.sign_out().unwrap());
        let form = asked.recv().unwrap();
        assert!(
            form.starts_with("POST /api/accounts/oauth/revoke"),
            "{form}"
        );
        assert!(form.contains("token=refresh-1"), "{form}");
        assert_eq!(store.token(false), Err(Failure::SignedOut));

        store.change(|s| s.account = Some(account(0))).unwrap();
        assert!(!store.sign_out().unwrap());
        let text = std::fs::read_to_string(&store.file).unwrap();
        assert!(!text.contains("refresh-1") && !text.contains("access-1"));
        assert_eq!(store.load().host, host);
        assert_eq!(store.load().account.unwrap().client_id, "app_1");
    }
}
