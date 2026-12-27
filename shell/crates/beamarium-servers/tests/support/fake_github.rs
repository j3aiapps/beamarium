//! Release answers shaped like GitHub's, built from the recorded ones in `fixtures/`, with
//! assets swapped for tiny fake executables. Shared by the store tests and `fake_releases`.

use std::collections::HashMap;

use beamarium_servers::install::{hex, sha256};
use serde_json::Value;

pub const EXPERT_JSON: &str = include_str!("../fixtures/expert-v0.2.4.json");
pub const ELP_JSON: &str = include_str!("../fixtures/elp-2026-11-30.json");
pub const EXPERT_BINARY: &[u8] = include_bytes!("../fixtures/expert_darwin_arm64");
pub const ELP_TARBALL: &[u8] = include_bytes!("../fixtures/elp-macos-aarch64-apple-darwin.tar.gz");

pub const EXPERT_REPO: &str = "expert-lsp/expert";
pub const ELP_REPO: &str = "WhatsApp/erlang-language-platform";

/// One release answer and the ETag served with it.
#[derive(Clone)]
pub struct Answer {
    pub json: Vec<u8>,
    pub etag: String,
}

pub struct FakeGithub {
    base: String,
    pub expert_binary: Vec<u8>,
    latest: HashMap<&'static str, Answer>,
    tags: HashMap<String, Answer>,
    assets: HashMap<String, Vec<u8>>,
}

impl FakeGithub {
    /// Publishes Expert 0.2.4 and ELP 2026-11-30, the recorded releases. Asset URLs point at
    /// `base`.
    pub fn new(base: &str, expert_binary: Vec<u8>) -> FakeGithub {
        let mut fake = FakeGithub {
            base: base.trim_end_matches('/').to_string(),
            expert_binary,
            latest: HashMap::new(),
            tags: HashMap::new(),
            assets: HashMap::new(),
        };
        fake.publish("expert", "0.2.4", false);
        fake.publish("elp", "2026-11-30", false);
        fake
    }

    /// Makes `version` the latest release of `server` (`expert` or `elp`). With `bad_digest`,
    /// the JSON lists a digest that the served bytes do not have.
    pub fn publish(&mut self, server: &str, version: &str, bad_digest: bool) {
        let (repo, recorded, tag) = match server {
            "expert" => (EXPERT_REPO, EXPERT_JSON, format!("v{version}")),
            "elp" => (ELP_REPO, ELP_JSON, version.to_string()),
            other => panic!("no server {other:?}"),
        };
        let mut served: HashMap<String, Vec<u8>> = HashMap::new();
        if server == "expert" {
            let binary = self.expert_binary.clone();
            let line = format!("{}  ./expert_darwin_arm64\n", hex(&sha256(&binary)));
            served.insert("expert_darwin_arm64".into(), binary);
            served.insert("expert_checksums.txt".into(), line.into_bytes());
        }

        let mut json: Value = serde_json::from_str(recorded).expect("recorded JSON parses");
        json["tag_name"] = Value::String(tag.clone());
        for asset in json["assets"].as_array_mut().expect("assets") {
            let name = asset["name"].as_str().expect("name").to_string();
            if server == "elp"
                && name.starts_with("elp-macos-aarch64-apple-darwin-otp-")
                && name.ends_with(".tar.gz")
            {
                served.insert(name.clone(), ELP_TARBALL.to_vec());
            }
            asset["browser_download_url"] =
                Value::String(format!("{}/download/{repo}/{tag}/{name}", self.base));
            if let Some(bytes) = served.get(&name) {
                let mut digest = sha256(bytes);
                if bad_digest && !name.ends_with("checksums.txt") {
                    digest[0] ^= 0xff;
                }
                asset["size"] = Value::from(bytes.len());
                asset["digest"] = Value::String(format!("sha256:{}", hex(&digest)));
            }
        }
        let json = serde_json::to_vec_pretty(&json).expect("JSON serializes");
        let answer = Answer {
            etag: format!("W/\"{}\"", &hex(&sha256(&json))[..16]),
            json,
        };
        for (name, bytes) in served {
            self.assets
                .insert(format!("/download/{repo}/{tag}/{name}"), bytes);
        }
        self.tags
            .insert(format!("/repos/{repo}/releases/tags/{tag}"), answer.clone());
        self.latest.insert(
            if server == "expert" {
                EXPERT_REPO
            } else {
                ELP_REPO
            },
            answer,
        );
    }

    /// The release answer at an API path, as `/repos/<owner>/<repo>/releases/...`.
    pub fn release(&self, path: &str) -> Option<&Answer> {
        let repo = path
            .strip_prefix("/repos/")?
            .strip_suffix("/releases/latest");
        match repo {
            Some(repo) => self.latest.get(repo),
            None => self.tags.get(path),
        }
    }

    /// Serves other bytes at `path` without changing what the release JSON says about them.
    pub fn replace_asset(&mut self, path: &str, bytes: Vec<u8>) {
        self.assets.insert(path.to_string(), bytes);
    }

    pub fn asset(&self, path: &str) -> Option<&[u8]> {
        self.assets.get(path).map(Vec::as_slice)
    }
}
