//! The status items' workers against a fake release server: how often they ask GitHub, and
//! that a failure report never blocks its caller.

#[path = "../../beamarium-servers/tests/support/fake_github.rs"]
#[allow(dead_code)]
mod fake_github;

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use beamarium_app::servers::{Button, InUse, ServerHost, Servers, Status};
use beamarium_lsp::{Binary, Host as _, Status as LspStatus};
use beamarium_servers::github::{Platform, Releases};
use beamarium_servers::http::{Fetched, Http, HttpError};
use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{Channel, ServerId, ServerKind, Settings, Source, Store, Version};
use fake_github::{EXPERT_BINARY, FakeGithub};

const BASE: &str = "http://fake-releases";

#[derive(Clone)]
struct FakeHttp {
    github: Arc<Mutex<FakeGithub>>,
    gets: Arc<AtomicUsize>,
    limited: Arc<Mutex<Option<SystemTime>>>,
}

impl FakeHttp {
    fn new() -> FakeHttp {
        FakeHttp {
            github: Arc::new(Mutex::new(FakeGithub::new(BASE, EXPERT_BINARY.to_vec()))),
            gets: Arc::default(),
            limited: Arc::default(),
        }
    }

    fn gets(&self) -> usize {
        self.gets.load(Ordering::SeqCst)
    }
}

impl Http for FakeHttp {
    fn get(&self, url: &str, if_none_match: Option<&str>) -> Result<Fetched, HttpError> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        if let Some(until) = *self.limited.lock().unwrap() {
            return Err(HttpError::RateLimited { until });
        }
        let github = self.github.lock().unwrap();
        let answer = github
            .release(url.strip_prefix(BASE).unwrap())
            .ok_or(HttpError::Status(404))?;
        Ok(if if_none_match == Some(answer.etag.as_str()) {
            Fetched::NotModified
        } else {
            Fetched::Ok {
                body: answer.json.clone(),
                etag: Some(answer.etag.clone()),
            }
        })
    }

    fn download(
        &self,
        url: &str,
        out: &mut dyn Write,
        on_bytes: &mut dyn FnMut(u64),
    ) -> Result<(), HttpError> {
        let github = self.github.lock().unwrap();
        let bytes = github
            .asset(url.strip_prefix(BASE).unwrap())
            .ok_or(HttpError::Status(404))?;
        out.write_all(bytes).unwrap();
        on_bytes(bytes.len() as u64);
        Ok(())
    }
}

struct Fixture {
    dir: PathBuf,
    http: FakeHttp,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        let dir = std::env::temp_dir().join(format!("bm-servers-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = Settings::load(dir.join("settings.json"));
        settings.set_source(ServerKind::Expert, SourceSetting::Managed);
        settings.save().unwrap();
        Fixture {
            dir,
            http: FakeHttp::new(),
        }
    }

    fn store(&self) -> Store {
        Store::new(
            self.dir.join("servers"),
            Releases::new(BASE),
            Platform::DARWIN_ARM64,
            Box::new(self.http.clone()),
        )
    }

    fn install(&self, version: &str) {
        if version != "0.2.4" {
            self.http
                .github
                .lock()
                .unwrap()
                .publish("expert", version, false);
        }
        let managed = Source::Managed {
            channel: Channel::Stable,
        };
        self.store()
            .check_updates(ServerId::Expert, &managed, &mut |_| {})
            .unwrap();
    }

    fn servers(&self) -> Arc<Servers> {
        let store = self.store();
        Servers::new(
            move || Some(store),
            Settings::load(self.dir.join("settings.json")),
            || {},
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_for(servers: &Servers, what: &str, done: impl Fn(&Status) -> bool) -> Status {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = servers.items().first().map(|item| item.status.clone());
        if let Some(status) = status.filter(&done) {
            return status;
        }
        assert!(Instant::now() < deadline, "no {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

#[test]
fn a_launch_asks_github_once_per_server() {
    let f = Fixture::new("once");
    f.install("0.2.4");
    let before = f.http.gets();

    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    wait_for(&servers, "installed item", |s| {
        *s == Status::Installed {
            version: v("0.2.4"),
        }
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        f.http.gets() - before,
        1,
        "the start-up check and the workspace's need share one request"
    );

    servers.press(ServerKind::Expert, Button::CheckNow);
    let deadline = Instant::now() + Duration::from_secs(10);
    while f.http.gets() - before < 2 {
        assert!(Instant::now() < deadline, "Check now asks again");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn report_failed_returns_at_once_and_the_worker_rolls_back() {
    let f = Fixture::new("report");
    f.install("0.2.4");
    f.install("0.2.5");
    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    wait_for(&servers, "installed item", |s| {
        *s == Status::Installed {
            version: v("0.2.5"),
        }
    });

    let lock = beamarium_servers::install::lock(&f.dir.join("servers")).unwrap();
    let started = Instant::now();
    servers.report_failed(ServerKind::Expert, v("0.2.5"));
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "the caller never waits on the install lock"
    );
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        servers.items()[0].text(),
        "Expert 0.2.5 installed",
        "the worker is still waiting on the lock"
    );
    drop(lock);
    wait_for(&servers, "rollback", |s| {
        *s == Status::RolledBack {
            bad: v("0.2.5"),
            current: v("0.2.4"),
        }
    });
}

#[test]
fn a_rate_limit_shows_its_own_item_and_retries_after_the_reset() {
    let f = Fixture::new("limit");
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let until = UNIX_EPOCH + Duration::from_millis(now_ms + 500);
    *f.http.limited.lock().unwrap() = Some(until);

    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    wait_for(&servers, "rate-limit item", |s| {
        *s == Status::RateLimited { until }
    });
    assert!(
        servers.items()[0]
            .text()
            .starts_with("Expert check limited by GitHub, retrying at ")
    );
    *f.http.limited.lock().unwrap() = None;
    assert_eq!(f.http.gets(), 1);

    wait_for(&servers, "install after the reset", |s| {
        *s == Status::Installed {
            version: v("0.2.4"),
        }
    });
    assert!(SystemTime::now() >= until, "the retry came after the reset");
    assert_eq!(f.http.gets(), 2, "one request before the reset, one after");
}

#[test]
fn an_install_on_disk_is_used_without_the_first_download_prompt() {
    let f = Fixture::new("adopt");
    f.install("0.2.4");
    std::fs::remove_file(f.dir.join("settings.json")).unwrap();

    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    wait_for(&servers, "installed item", |s| {
        *s == Status::Installed {
            version: v("0.2.4"),
        }
    });
    assert_eq!(
        Settings::load(f.dir.join("settings.json")).source(ServerKind::Expert),
        Some(&SourceSetting::Managed),
        "the install counts as the Download answer"
    );
}

fn host(servers: &Arc<Servers>) -> ServerHost {
    ServerHost {
        kind: ServerKind::Expert,
        servers: servers.clone(),
        changed: Box::new(|| {}),
    }
}

fn stopped() -> LspStatus {
    LspStatus::Failed {
        reason: "exited 6 times in 180 s".into(),
        log_tail: vec![],
    }
}

#[test]
fn a_failed_own_binary_stays_and_the_item_follows_the_client() {
    let f = Fixture::new("own");
    let exe = f.dir.join("my-expert");
    std::fs::write(&exe, "").unwrap();
    std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut settings = Settings::load(f.dir.join("settings.json"));
    settings.set_source(ServerKind::Expert, SourceSetting::Path(Some(exe.clone())));
    settings.save().unwrap();
    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    let own = Status::Own { exe: exe.clone() };
    wait_for(&servers, "own item", |s| *s == own);

    host(&servers).report_failed(&Binary {
        exe: exe.clone(),
        version: None,
    });
    std::thread::sleep(Duration::from_millis(500));
    let item = servers.items()[0].clone();
    assert_eq!(item.status, own);
    assert_eq!(
        item.shown(Some(&stopped())),
        (
            "Expert stopped".to_string(),
            &[Button::ViewLog, Button::Restart][..]
        )
    );
    assert_eq!(item.shown(Some(&LspStatus::Ready)).0, "Expert ready");
}

#[test]
fn a_failed_pinned_version_stays_and_the_item_follows_the_client() {
    let f = Fixture::new("pinned");
    f.install("0.2.4");
    let mut settings = Settings::load(f.dir.join("settings.json"));
    settings.set_source(ServerKind::Expert, SourceSetting::Pinned(v("0.2.4")));
    settings.save().unwrap();
    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    let installed = Status::Installed {
        version: v("0.2.4"),
    };
    wait_for(&servers, "installed item", |s| *s == installed);

    host(&servers).report_failed(&Binary {
        exe: "expert".into(),
        version: Some(v("0.2.4")),
    });
    std::thread::sleep(Duration::from_millis(500));
    let item = servers.items()[0].clone();
    assert_eq!(item.status, installed);
    assert_eq!(item.shown(Some(&stopped())).0, "Expert stopped");
    assert_eq!(item.shown(Some(&LspStatus::Ready)).0, "Expert ready");
}

#[test]
fn a_failed_managed_version_rolls_back_and_the_stopped_server_restarts_on_the_older_one() {
    let f = Fixture::new("managed");
    f.install("0.2.4");
    f.install("0.2.5");
    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    wait_for(&servers, "installed item", |s| {
        *s == Status::Installed {
            version: v("0.2.5"),
        }
    });
    let bad = Binary {
        exe: "expert".into(),
        version: Some(v("0.2.5")),
    };
    host(&servers).report_failed(&bad);
    wait_for(&servers, "rollback", |s| {
        matches!(s, Status::RolledBack { .. })
    });
    let item = servers.items()[0].clone();
    assert_eq!(
        item.shown(Some(&stopped())),
        (
            "Expert stopped".to_string(),
            &[Button::ViewLog, Button::Restart][..]
        )
    );
    assert!(item.replaces(&bad), "the workspace restarts it on 0.2.4");
}

#[test]
fn a_failed_only_managed_version_stays_and_the_item_offers_view_log_and_restart() {
    let f = Fixture::new("only");
    f.install("0.2.4");
    let servers = f.servers();
    servers.need(ServerKind::Expert, None);
    let installed = Status::Installed {
        version: v("0.2.4"),
    };
    wait_for(&servers, "installed item", |s| *s == installed);

    host(&servers).report_failed(&Binary {
        exe: "expert".into(),
        version: Some(v("0.2.4")),
    });
    std::thread::sleep(Duration::from_millis(500));
    let item = servers.items()[0].clone();
    assert_eq!(item.status, installed);
    assert_eq!(
        item.shown(Some(&stopped())),
        (
            "Expert stopped".to_string(),
            &[Button::ViewLog, Button::Restart][..]
        )
    );
    assert!(
        f.dir.join("servers/expert/0.2.4").is_dir(),
        "the only install stays"
    );
}

#[test]
fn settings_shows_a_path_source_in_use() {
    let f = Fixture::new("settings-path");
    let exe = f.dir.join("my-expert");
    std::fs::write(&exe, "").unwrap();
    std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut settings = Settings::load(f.dir.join("settings.json"));
    settings.set_source(ServerKind::Expert, SourceSetting::Path(Some(exe.clone())));
    settings.save().unwrap();
    let servers = f.servers();
    assert_eq!(
        servers.settings_rows()[0].in_use,
        Some(InUse::Path(exe.clone())),
        "shown before any project needs the server"
    );
    servers.need(ServerKind::Expert, None);
    wait_for(&servers, "own item", |s| {
        *s == Status::Own { exe: exe.clone() }
    });

    let row = servers.settings_rows().remove(0);
    assert_eq!(row.in_use, Some(InUse::Path(exe)));
    assert_eq!(row.in_use_text(), "path in use");
}
