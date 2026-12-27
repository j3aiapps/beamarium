mod support {
    pub mod fake_github;
}

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use beamarium_servers::github::{Pick, Platform, Releases, parse_release};
use beamarium_servers::http::{Fetched, Http, HttpError};
use beamarium_servers::{
    Channel, CheckError, Checked, Offer, Reported, Resolved, ServerId, ServerKind, Source, Stage,
    Store, Unavailable, Version,
};
use support::fake_github::{ELP_JSON, EXPERT_BINARY, EXPERT_JSON, FakeGithub};

const BASE: &str = "http://fake-releases";

#[derive(Default)]
struct Log {
    /// `(path, if_none_match, answered_304)` per release request.
    releases: Vec<(String, Option<String>, bool)>,
    /// Paths of asset downloads.
    assets: Vec<String>,
    /// Every release API call, answered or not.
    gets: usize,
}

#[derive(Clone)]
struct FakeHttp {
    github: Arc<Mutex<FakeGithub>>,
    log: Arc<Mutex<Log>>,
    offline: Arc<Mutex<bool>>,
    /// Answers every release request with GitHub's rate limit until this time.
    limited: Arc<Mutex<Option<SystemTime>>>,
    /// Downloads send half the bytes, then fail the way a read timeout does.
    stall: Arc<Mutex<bool>>,
}

impl FakeHttp {
    fn new() -> FakeHttp {
        FakeHttp::with_binary(EXPERT_BINARY.to_vec())
    }

    fn with_binary(binary: Vec<u8>) -> FakeHttp {
        FakeHttp {
            github: Arc::new(Mutex::new(FakeGithub::new(BASE, binary))),
            log: Arc::default(),
            offline: Arc::default(),
            limited: Arc::default(),
            stall: Arc::default(),
        }
    }

    fn publish(&self, server: &str, version: &str, bad_digest: bool) {
        self.github
            .lock()
            .unwrap()
            .publish(server, version, bad_digest);
    }

    fn asset_requests(&self) -> Vec<String> {
        self.log.lock().unwrap().assets.clone()
    }

    fn release_requests(&self) -> Vec<(String, Option<String>, bool)> {
        self.log.lock().unwrap().releases.clone()
    }
}

impl Http for FakeHttp {
    fn get(&self, url: &str, if_none_match: Option<&str>) -> Result<Fetched, HttpError> {
        self.log.lock().unwrap().gets += 1;
        if let Some(until) = *self.limited.lock().unwrap() {
            return Err(HttpError::RateLimited { until });
        }
        if *self.offline.lock().unwrap() {
            return Err(HttpError::Unreachable("connection refused".into()));
        }
        let path = url.strip_prefix(BASE).expect("store asks the fake");
        let github = self.github.lock().unwrap();
        let answer = github.release(path).ok_or(HttpError::Status(404))?;
        let not_modified = if_none_match == Some(answer.etag.as_str());
        self.log.lock().unwrap().releases.push((
            path.to_string(),
            if_none_match.map(str::to_string),
            not_modified,
        ));
        Ok(if not_modified {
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
        if *self.offline.lock().unwrap() {
            return Err(HttpError::Unreachable("connection refused".into()));
        }
        let path = url.strip_prefix(BASE).expect("store asks the fake");
        let bytes = self
            .github
            .lock()
            .unwrap()
            .asset(path)
            .ok_or(HttpError::Status(404))?
            .to_vec();
        if !path.ends_with("checksums.txt") {
            self.log.lock().unwrap().assets.push(path.to_string());
        }
        if *self.stall.lock().unwrap() {
            out.write_all(&bytes[..bytes.len() / 2]).unwrap();
            return Err(HttpError::Stalled("timed out reading response".into()));
        }
        out.write_all(&bytes).unwrap();
        on_bytes(bytes.len() as u64);
        Ok(())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    servers: PathBuf,
    http: FakeHttp,
}

impl Fixture {
    fn new() -> Fixture {
        Fixture::with(FakeHttp::new())
    }

    fn with(http: FakeHttp) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        Fixture {
            servers: dir.path().join("servers"),
            _dir: dir,
            http,
        }
    }

    fn store(&self) -> Store {
        Store::new(
            self.servers.clone(),
            Releases::new(BASE),
            Platform::DARWIN_ARM64,
            Box::new(self.http.clone()),
        )
    }

    fn check(&self, id: ServerId, source: &Source) -> Result<Checked, CheckError> {
        self.store().check_updates(id, source, &mut |_| {})
    }

    fn dirs(&self, server: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.servers.join(server))
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn state_bytes(&self, file: &str) -> Vec<u8> {
        std::fs::read(self.servers.join("expert").join(file)).unwrap()
    }
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn managed() -> Source {
    Source::Managed {
        channel: Channel::Stable,
    }
}

const ELP29: ServerId = ServerId::Elp { otp_major: 29 };

fn installed(version: &str, previous: Option<&str>) -> Checked {
    Checked::Installed {
        version: v(version),
        previous: previous.map(v),
    }
}

#[test]
fn expert_on_darwin_arm64_is_the_raw_binary_with_its_api_digest_and_checksums_file() {
    let release = parse_release(ServerKind::Expert, EXPERT_JSON.as_bytes()).unwrap();
    assert_eq!(release.version, v("0.2.4"));
    let Pick::Build {
        asset, checksums, ..
    } = release.pick(ServerId::Expert, Platform::DARWIN_ARM64)
    else {
        panic!("no Expert build for darwin arm64");
    };
    assert_eq!(asset.name, "expert_darwin_arm64");
    assert_eq!(asset.size, 42_744_472);
    assert_eq!(
        beamarium_servers::install::hex(&asset.sha256.unwrap()),
        "c8c97d822b235122744f2841629328917708f03b6e0d91def5c4fea92ef501c7"
    );
    assert_eq!(checksums.unwrap().name, "expert_checksums.txt");
}

#[test]
fn elp_picks_the_tarball_for_the_projects_otp_major() {
    let release = parse_release(ServerKind::Elp, ELP_JSON.as_bytes()).unwrap();
    assert_eq!(release.version, v("2026-11-30"));
    for (otp_major, name) in [
        (27, "elp-macos-aarch64-apple-darwin-otp-27.3.tar.gz"),
        (28, "elp-macos-aarch64-apple-darwin-otp-28.5.tar.gz"),
        (29, "elp-macos-aarch64-apple-darwin-otp-29.1.tar.gz"),
    ] {
        match release.pick(ServerId::Elp { otp_major }, Platform::DARWIN_ARM64) {
            Pick::Build { asset, .. } => {
                assert_eq!(asset.name, name);
                assert!(asset.sha256.is_some(), "{name} has a digest");
            }
            Pick::NoBuild { .. } => panic!("no ELP build for OTP {otp_major}"),
        }
    }
}

#[test]
fn elp_for_otp_26_is_unavailable_not_an_error() {
    let release = parse_release(ServerKind::Elp, ELP_JSON.as_bytes()).unwrap();
    assert_eq!(
        release.pick(ServerId::Elp { otp_major: 26 }, Platform::DARWIN_ARM64),
        Pick::NoBuild { oldest: Some(27) }
    );

    let f = Fixture::new();
    let otp26 = ServerId::Elp { otp_major: 26 };
    let unavailable = Unavailable::NoBuild {
        otp_major: 26,
        oldest: Some(27),
    };
    assert_eq!(
        f.check(otp26, &managed()),
        Ok(Checked::Unavailable(unavailable.clone()))
    );
    assert_eq!(
        f.store().offer(otp26, Channel::Stable),
        Ok(Err(unavailable))
    );
    assert!(f.http.asset_requests().is_empty());
}

#[test]
fn the_offer_names_the_latest_version_and_its_size() {
    let f = Fixture::new();
    assert_eq!(
        f.store().offer(ServerId::Expert, Channel::Stable),
        Ok(Ok(Offer {
            version: v("0.2.4"),
            size: EXPERT_BINARY.len() as u64,
        }))
    );
}

#[test]
fn expert_installs_verified_and_executable_and_resolves_to_it() {
    let f = Fixture::new();
    let store = f.store();
    assert_eq!(
        store.resolve(ServerId::Expert, &managed()),
        Resolved::Unavailable {
            reason: Unavailable::NotInstalled
        }
    );
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.4", None))
    );
    let exe = f.servers.join("expert/0.2.4/expert");
    assert_eq!(
        store.resolve(ServerId::Expert, &managed()),
        Resolved::Ready {
            version: v("0.2.4"),
            exe: exe.clone()
        }
    );
    assert_eq!(std::fs::read(&exe).unwrap(), EXPERT_BINARY);
    let state = store.state(ServerId::Expert).unwrap();
    assert_eq!(state.current, Some(v("0.2.4")));
    assert!(state.etag.is_some());
    assert_eq!(f.dirs("expert"), ["0.2.4"]);
}

#[test]
fn elp_extracts_the_binary_from_its_tarball() {
    let f = Fixture::new();
    assert_eq!(
        f.check(ELP29, &managed()),
        Ok(installed("2026-11-30", None))
    );
    let exe = f.servers.join("elp/2026-11-30-otp29/elp");
    let out = std::process::Command::new(&exe)
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "elp 1.1.0+build-2026-11-30"
    );
    assert_eq!(f.dirs("elp"), ["2026-11-30-otp29"]);
    assert!(f.servers.join("elp/state-otp29.json").is_file());
}

#[test]
fn a_digest_mismatch_installs_nothing_and_keeps_current() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    let before = f.store().state(ServerId::Expert).unwrap();
    f.http.publish("expert", "0.2.6", true);

    let result = f.check(ServerId::Expert, &managed());
    assert!(
        matches!(&result, Err(CheckError::Verification { version, .. }) if *version == v("0.2.6")),
        "{result:?}"
    );
    assert_eq!(f.dirs("expert"), ["0.2.4"], "no 0.2.6 and no .partial");
    let after = f.store().state(ServerId::Expert).unwrap();
    assert_eq!(
        (after.current, after.previous),
        (before.current, before.previous)
    );
}

#[test]
fn a_checksums_file_that_does_not_match_its_digest_fails_verification() {
    let f = Fixture::new();
    f.http.github.lock().unwrap().replace_asset(
        "/download/expert-lsp/expert/v0.2.4/expert_checksums.txt",
        b"0000  ./expert_darwin_arm64\n".to_vec(),
    );
    let result = f.check(ServerId::Expert, &managed());
    assert!(
        matches!(&result, Err(CheckError::Verification { reason, .. }) if reason.contains("expert_checksums.txt")),
        "{result:?}"
    );
    assert!(f.dirs("expert").is_empty());
}

#[test]
fn a_304_changes_nothing() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    let before = f.state_bytes("state.json");
    let etag = f
        .store()
        .state(ServerId::Expert)
        .unwrap()
        .etag
        .unwrap()
        .value;

    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(Checked::UpToDate {
            current: v("0.2.4")
        })
    );
    let last = f.http.release_requests().pop().unwrap();
    assert_eq!(last.1.as_deref(), Some(etag.as_str()), "sent If-None-Match");
    assert!(last.2, "answered 304");
    assert_eq!(f.state_bytes("state.json"), before);
    assert_eq!(f.http.asset_requests().len(), 1);
}

#[test]
fn installing_the_same_version_twice_downloads_once() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    let mut state = f.store().state(ServerId::Expert).unwrap();
    state.etag = None;
    state.write(&f.servers.join("expert/state.json")).unwrap();
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(Checked::UpToDate {
            current: v("0.2.4")
        })
    );
    assert_eq!(f.http.asset_requests().len(), 1);

    let again = Fixture::new();
    let stores: Vec<Store> = (0..4).map(|_| again.store()).collect();
    std::thread::scope(|s| {
        for store in &stores {
            s.spawn(|| {
                store
                    .check_updates(ServerId::Expert, &managed(), &mut |_| {})
                    .unwrap()
            });
        }
    });
    assert_eq!(
        again.http.asset_requests(),
        ["/download/expert-lsp/expert/v0.2.4/expert_darwin_arm64"],
        "concurrent installs serialize on the lock, and the later ones find it installed"
    );
    assert_eq!(again.dirs("expert"), ["0.2.4"]);
}

#[test]
fn a_leftover_partial_is_deleted() {
    let f = Fixture::new();
    let partial = f.servers.join("expert/0.2.4.partial");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join("download"), b"half a binary").unwrap();
    std::fs::create_dir_all(f.servers.join("expert/0.2.3.partial")).unwrap();

    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.4", None))
    );
    assert_eq!(f.dirs("expert"), ["0.2.4"]);
}

#[test]
fn report_failed_rolls_back_and_the_bad_version_is_not_retried() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    f.http.publish("expert", "0.2.5", false);
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.5", Some("0.2.4")))
    );
    assert_eq!(f.dirs("expert"), ["0.2.4", "0.2.5"]);

    assert_eq!(
        f.store()
            .report_failed(ServerId::Expert, &managed(), &v("0.2.5"))
            .unwrap(),
        Reported::RolledBack {
            current: Some(v("0.2.4"))
        }
    );
    let state = f.store().state(ServerId::Expert).unwrap();
    assert_eq!(state.current, Some(v("0.2.4")));
    assert_eq!(state.previous, None);
    assert_eq!(state.bad, [v("0.2.5")]);
    assert_eq!(f.dirs("expert"), ["0.2.4"]);
    assert!(matches!(
        f.store().resolve(ServerId::Expert, &managed()),
        Resolved::Ready { version, .. } if version == v("0.2.4")
    ));

    let downloads = f.http.asset_requests().len();
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(Checked::LatestIsBad {
            latest: v("0.2.5"),
            current: Some(v("0.2.4"))
        })
    );
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(Checked::UpToDate {
            current: v("0.2.4")
        }),
        "the bad release is now answered 304"
    );
    assert_eq!(f.http.asset_requests().len(), downloads, "no new download");

    f.http.publish("expert", "0.2.6", false);
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.6", Some("0.2.4"))),
        "the next release is tried"
    );
}

#[test]
fn a_pin_ignores_a_newer_release() {
    let f = Fixture::new();
    let pinned = Source::Pinned(v("0.2.4"));
    assert_eq!(
        f.check(ServerId::Expert, &pinned),
        Ok(installed("0.2.4", None))
    );
    assert_eq!(
        f.http.release_requests()[0].0,
        "/repos/expert-lsp/expert/releases/tags/v0.2.4"
    );
    f.http.publish("expert", "0.2.7", false);
    let requests = f.http.release_requests().len();

    assert_eq!(f.check(ServerId::Expert, &pinned), Ok(Checked::Fixed));
    assert_eq!(
        f.http.release_requests().len(),
        requests,
        "no request at all"
    );
    assert_eq!(f.http.asset_requests().len(), 1);
    assert!(matches!(
        f.store().resolve(ServerId::Expert, &pinned),
        Resolved::Ready { version, .. } if version == v("0.2.4")
    ));
}

#[test]
fn a_pin_to_a_version_github_lacks_is_unavailable() {
    let f = Fixture::new();
    let pinned = Source::Pinned(v("9.9.9"));
    assert_eq!(
        f.check(ServerId::Expert, &pinned),
        Ok(Checked::Unavailable(Unavailable::NoSuchVersion(v("9.9.9"))))
    );
}

#[test]
fn only_current_and_previous_are_kept() {
    let f = Fixture::new();
    for (version, previous) in [
        ("0.2.4", None),
        ("0.2.5", Some("0.2.4")),
        ("0.2.6", Some("0.2.5")),
    ] {
        if version != "0.2.4" {
            f.http.publish("expert", version, false);
        }
        assert_eq!(
            f.check(ServerId::Expert, &managed()),
            Ok(installed(version, previous))
        );
    }
    assert_eq!(f.dirs("expert"), ["0.2.5", "0.2.6"]);
}

#[test]
fn offline_with_nothing_installed_is_an_error_and_resolve_stays_local() {
    let f = Fixture::new();
    *f.http.offline.lock().unwrap() = true;
    assert!(matches!(
        f.check(ServerId::Expert, &managed()),
        Err(CheckError::Offline(_))
    ));
    assert_eq!(
        f.store().resolve(ServerId::Expert, &managed()),
        Resolved::Unavailable {
            reason: Unavailable::NotInstalled
        }
    );
}

#[test]
fn a_binary_that_fails_its_version_check_is_not_installed() {
    let f = Fixture::with(FakeHttp::with_binary(b"#!/bin/sh\nexit 3\n".to_vec()));
    let result = f.check(ServerId::Expert, &managed());
    assert!(
        matches!(result, Err(CheckError::Broken { .. })),
        "{result:?}"
    );
    assert!(f.dirs("expert").is_empty());
}

#[test]
fn a_path_source_resolves_without_the_store() {
    let f = Fixture::new();
    let exe = f.servers.parent().unwrap().join("my-expert");
    std::fs::write(&exe, EXPERT_BINARY).unwrap();
    make_executable(&exe);
    assert_eq!(
        f.store()
            .resolve(ServerId::Expert, &Source::Path(exe.clone())),
        Resolved::Own { exe }
    );
    let missing = PathBuf::from("/nonexistent/expert");
    assert_eq!(
        f.store()
            .resolve(ServerId::Expert, &Source::Path(missing.clone())),
        Resolved::Unavailable {
            reason: Unavailable::NotFound(missing)
        }
    );
    assert_eq!(
        f.check(ServerId::Expert, &Source::Path("/x".into())),
        Ok(Checked::Fixed)
    );
    assert!(f.http.release_requests().is_empty());
}

#[test]
fn a_failed_pinned_version_keeps_its_files_and_never_downloads_again() {
    let f = Fixture::new();
    let pinned = Source::Pinned(v("0.2.4"));
    f.check(ServerId::Expert, &pinned).unwrap();
    for _ in 0..3 {
        assert_eq!(
            f.store()
                .report_failed(ServerId::Expert, &pinned, &v("0.2.4"))
                .unwrap(),
            Reported::Kept
        );
        assert_eq!(f.check(ServerId::Expert, &pinned), Ok(Checked::Fixed));
    }
    assert_eq!(f.dirs("expert"), ["0.2.4"]);
    assert!(f.store().state(ServerId::Expert).unwrap().bad.is_empty());
    assert_eq!(f.http.asset_requests().len(), 1, "one download in all");

    let exe = f.servers.join("expert/0.2.4/expert");
    let own = Source::Path(exe.clone());
    assert_eq!(
        f.store()
            .report_failed(ServerId::Expert, &own, &v("0.2.4"))
            .unwrap(),
        Reported::Kept
    );
    assert!(exe.is_file());
}

#[test]
fn a_failed_only_managed_version_stays_with_nothing_to_roll_back_to() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    assert_eq!(f.dirs("expert"), ["0.2.4"]);

    assert_eq!(
        f.store()
            .report_failed(ServerId::Expert, &managed(), &v("0.2.4"))
            .unwrap(),
        Reported::Kept
    );
    let state = f.store().state(ServerId::Expert).unwrap();
    assert_eq!(state.current, Some(v("0.2.4")));
    assert!(state.bad.is_empty(), "not marked bad");
    assert_eq!(f.dirs("expert"), ["0.2.4"], "the only install stays");
    assert!(matches!(
        f.store().resolve(ServerId::Expert, &managed()),
        Resolved::Ready { version, .. } if version == v("0.2.4")
    ));
}

#[test]
fn a_pin_keeps_the_managed_versions_for_the_return_to_managed() {
    let f = Fixture::new();
    f.http.publish("expert", "0.2.3", false);
    f.http.publish("expert", "0.2.4", false);
    f.check(ServerId::Expert, &managed()).unwrap();
    f.http.publish("expert", "0.2.5", false);
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.5", Some("0.2.4")))
    );

    let pinned = Source::Pinned(v("0.2.3"));
    f.check(ServerId::Expert, &pinned).unwrap();
    assert_eq!(f.dirs("expert"), ["0.2.3", "0.2.4", "0.2.5"]);
    let downloads = f.http.asset_requests().len();

    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(Checked::UpToDate {
            current: v("0.2.5")
        })
    );
    let state = f.store().state(ServerId::Expert).unwrap();
    assert_eq!(
        (state.current, state.previous, state.pinned),
        (Some(v("0.2.5")), Some(v("0.2.4")), None)
    );
    assert_eq!(f.dirs("expert"), ["0.2.4", "0.2.5"], "the pin is gone");
    assert_eq!(
        f.store()
            .report_failed(ServerId::Expert, &managed(), &v("0.2.5"))
            .unwrap(),
        Reported::RolledBack {
            current: Some(v("0.2.4"))
        },
        "the rollback target survived the pin"
    );
    assert_eq!(f.http.asset_requests().len(), downloads, "no download");
}

#[test]
fn a_release_that_failed_verification_is_not_downloaded_again_until_it_changes() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    f.http.publish("expert", "0.2.6", true);
    let failed = |r: &Result<Checked, CheckError>| matches!(r, Err(CheckError::Verification { version, .. }) if *version == v("0.2.6"));

    assert!(failed(&f.check(ServerId::Expert, &managed())));
    let downloads = f.http.asset_requests().len();
    for _ in 0..3 {
        assert!(failed(&f.check(ServerId::Expert, &managed())));
    }
    assert_eq!(
        f.http.asset_requests().len(),
        downloads,
        "automatic checks skip it"
    );

    let store = f.store();
    assert!(failed(&store.check_now(
        ServerId::Expert,
        &managed(),
        &mut |_| {}
    )));
    assert_eq!(
        f.http.asset_requests().len(),
        downloads + 1,
        "Check now tries once more"
    );

    f.http.publish("expert", "0.2.6", false);
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.6", Some("0.2.4"))),
        "a release with another digest is tried"
    );
    assert_eq!(f.store().state(ServerId::Expert).unwrap().rejected, None);
}

#[test]
fn a_rate_limit_is_not_offline_and_nothing_is_asked_before_it_lifts() {
    let f = Fixture::new();
    let now_ms = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let until = SystemTime::UNIX_EPOCH + Duration::from_millis(now_ms + 600);
    *f.http.limited.lock().unwrap() = Some(until);
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Err(CheckError::RateLimited { until })
    );
    assert_eq!(f.store().rate_limited_until(), Some(until));

    *f.http.limited.lock().unwrap() = None;
    let gets = f.http.log.lock().unwrap().gets;
    assert_eq!(
        f.store().offer(ServerId::Expert, Channel::Stable),
        Err(CheckError::RateLimited { until })
    );
    assert!(matches!(
        f.check(ServerId::Expert, &managed()),
        Err(CheckError::RateLimited { .. })
    ));
    assert_eq!(
        f.http.log.lock().unwrap().gets,
        gets,
        "another store, as another process would, asks nothing before the reset"
    );

    std::thread::sleep(until.duration_since(SystemTime::now()).unwrap_or_default());
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.4", None))
    );
}

#[test]
fn a_download_that_stalls_leaves_no_partial_and_can_be_retried() {
    let f = Fixture::new();
    *f.http.stall.lock().unwrap() = true;
    assert!(
        matches!(
            f.check(ServerId::Expert, &managed()),
            Err(CheckError::Stalled { version, .. }) if version == v("0.2.4")
        ),
        "a stall is not offline"
    );
    assert!(f.dirs("expert").is_empty(), "no .partial left");
    *f.http.stall.lock().unwrap() = false;
    assert_eq!(
        f.store()
            .check_now(ServerId::Expert, &managed(), &mut |_| {}),
        Ok(installed("0.2.4", None))
    );
}

#[test]
fn a_store_waiting_on_another_process_says_so() {
    let f = Fixture::new();
    std::fs::create_dir_all(&f.servers).unwrap();
    let mut holder = std::process::Command::new("perl")
        .arg("-e")
        .arg(
            r#"use Fcntl ":flock"; open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
               $| = 1; print "locked
"; sleep 1;"#,
        )
        .arg(f.servers.join(".lock"))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(holder.stdout.take().unwrap()),
        &mut line,
    )
    .unwrap();
    assert_eq!(
        line,
        "locked
"
    );

    let started = Instant::now();
    let mut stages = Vec::new();
    let result = f
        .store()
        .check_updates(ServerId::Expert, &managed(), &mut |stage| {
            if stages.last() != Some(&stage) {
                stages.push(stage)
            }
        });
    holder.wait().unwrap();
    assert_eq!(result, Ok(installed("0.2.4", None)));
    assert!(started.elapsed() >= Duration::from_millis(500));
    assert_eq!(stages.first(), Some(&Stage::Waiting), "{stages:?}");
    assert!(matches!(stages.get(1), Some(Stage::Downloading { .. })));
}

#[test]
fn a_state_file_that_does_not_parse_is_repaired_and_stale_temps_are_removed() {
    let f = Fixture::new();
    let dir = f.servers.join("expert");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("state.json"), b"{\"current\": ").unwrap();
    std::fs::write(dir.join(".state.json.tmp-99999"), b"half").unwrap();
    assert_eq!(
        f.check(ServerId::Expert, &managed()),
        Ok(installed("0.2.4", None))
    );
    assert_eq!(
        f.store().state(ServerId::Expert).unwrap().current,
        Some(v("0.2.4"))
    );
    assert!(!dir.join(".state.json.tmp-99999").exists());
}

#[test]
fn a_state_file_that_does_not_parse_keeps_the_valid_installs_through_report_failed() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    f.http.publish("expert", "0.2.5", false);
    f.check(ServerId::Expert, &managed()).unwrap();
    std::fs::write(f.servers.join("expert/state.json"), b"{\"current\": ").unwrap();

    assert!(matches!(
        f.store().resolve(ServerId::Expert, &managed()),
        Resolved::Ready { version, .. } if version == v("0.2.5")
    ));
    assert_eq!(
        f.store()
            .report_failed(ServerId::Expert, &managed(), &v("0.2.5"))
            .unwrap(),
        Reported::RolledBack {
            current: Some(v("0.2.4"))
        }
    );
    assert_eq!(f.dirs("expert"), ["0.2.4"], "the good install survives");
}

#[test]
fn a_new_pin_deletes_the_version_the_old_pin_kept() {
    let f = Fixture::new();
    f.check(ServerId::Expert, &managed()).unwrap();
    f.http.publish("expert", "0.2.5", false);
    f.http.publish("expert", "0.2.6", false);

    f.check(ServerId::Expert, &Source::Pinned(v("0.2.5")))
        .unwrap();
    assert_eq!(f.dirs("expert"), ["0.2.4", "0.2.5"]);
    f.check(ServerId::Expert, &Source::Pinned(v("0.2.6")))
        .unwrap();
    assert_eq!(
        f.dirs("expert"),
        ["0.2.4", "0.2.6"],
        "a download replaces the pin"
    );
    assert_eq!(
        f.check(ServerId::Expert, &Source::Pinned(v("0.2.4"))),
        Ok(Checked::Fixed)
    );
    assert_eq!(
        f.dirs("expert"),
        ["0.2.4"],
        "an installed pin replaces it too"
    );
}

#[test]
fn a_store_waiting_on_another_window_of_this_process_says_so() {
    let f = Fixture::new();
    let lock = beamarium_servers::install::lock(&f.servers).unwrap();
    let store = f.store();
    let check = std::thread::spawn(move || {
        let mut stages = Vec::new();
        let result = store.check_updates(ServerId::Expert, &managed(), &mut |stage| {
            if stages.last() != Some(&stage) {
                stages.push(stage)
            }
        });
        (result, stages)
    });
    std::thread::sleep(Duration::from_millis(200));
    drop(lock);
    let (result, stages) = check.join().unwrap();
    assert_eq!(result, Ok(installed("0.2.4", None)));
    assert_eq!(stages.first(), Some(&Stage::Waiting), "{stages:?}");
}

#[test]
fn temp_files_of_dead_processes_are_removed_from_the_servers_root() {
    let f = Fixture::new();
    let mut dead = std::process::Command::new("true").spawn().unwrap();
    dead.wait().unwrap();
    std::fs::create_dir_all(&f.servers).unwrap();
    let stale = f
        .servers
        .join(format!(".rate-limit.json.tmp-{}", dead.id()));
    let live = f
        .servers
        .join(format!(".rate-limit.json.tmp-{}", std::process::id()));
    std::fs::write(&stale, b"{").unwrap();
    std::fs::write(&live, b"{").unwrap();

    f.check(ServerId::Expert, &managed()).unwrap();
    assert!(!stale.exists(), "a dead process's temp file is removed");
    assert!(live.exists(), "a live process may still be writing its own");
}

#[test]
fn a_binary_that_prints_another_version_fails_verification() {
    let f = Fixture::with(FakeHttp::with_binary(b"#!/bin/sh\necho 0.2.4\n".to_vec()));
    f.check(ServerId::Expert, &managed()).unwrap();
    f.http.publish("expert", "0.2.5", false);
    assert!(matches!(
        f.check(ServerId::Expert, &managed()),
        Err(CheckError::Verification { version, reason })
            if version == v("0.2.5") && reason.contains("--version printed \"0.2.4\"")
    ));
    assert_eq!(f.dirs("expert"), ["0.2.4"]);
    assert_eq!(
        f.store().state(ServerId::Expert).unwrap().current,
        Some(v("0.2.4"))
    );
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
