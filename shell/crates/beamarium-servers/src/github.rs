//! The only module that reads GitHub's release JSON and Expert's checksums file. Everything
//! past this boundary works with `Release` and `Asset`.

use serde::Deserialize;

use crate::state::{Channel, ServerId, ServerKind, Version};

pub const GITHUB_API: &str = "https://api.github.com";

/// Release URLs under one API base, GitHub's or `fake_releases`'.
#[derive(Debug, Clone)]
pub struct Releases {
    base: String,
}

impl Releases {
    pub fn new(base: impl Into<String>) -> Releases {
        Releases {
            base: base.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn latest_url(&self, kind: ServerKind, channel: Channel) -> String {
        let repo = kind.repo();
        match channel {
            Channel::Nightly if kind.has_nightly() => {
                format!("{}/repos/{repo}/releases/tags/nightly", self.base)
            }
            _ => format!("{}/repos/{repo}/releases/latest", self.base),
        }
    }

    pub fn tag_url(&self, kind: ServerKind, version: &Version) -> String {
        let tag = match kind {
            ServerKind::Expert => format!("v{version}"),
            ServerKind::Elp => version.to_string(),
        };
        format!("{}/repos/{}/releases/tags/{tag}", self.base, kind.repo())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Darwin,
    Linux,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    Arm64,
    X86_64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
}

impl Platform {
    pub const DARWIN_ARM64: Platform = Platform {
        os: Os::Darwin,
        arch: Arch::Arm64,
    };

    pub fn current() -> Option<Platform> {
        let os = match std::env::consts::OS {
            "macos" => Os::Darwin,
            "linux" => Os::Linux,
            _ => return None,
        };
        let arch = match std::env::consts::ARCH {
            "aarch64" => Arch::Arm64,
            "x86_64" => Arch::X86_64,
            _ => return None,
        };
        Some(Platform { os, arch })
    }

    fn expert_asset(self) -> String {
        let os = match self.os {
            Os::Darwin => "darwin",
            Os::Linux => "linux",
        };
        let arch = match self.arch {
            Arch::Arm64 => "arm64",
            Arch::X86_64 => "amd64",
        };
        format!("expert_{os}_{arch}")
    }

    fn elp_prefix(self) -> &'static str {
        match (self.os, self.arch) {
            (Os::Darwin, Arch::Arm64) => "elp-macos-aarch64-apple-darwin-otp-",
            (Os::Darwin, Arch::X86_64) => "elp-macos-x86_64-apple-darwin-otp-",
            (Os::Linux, Arch::Arm64) => "elp-linux-aarch64-unknown-linux-gnu-otp-",
            (Os::Linux, Arch::X86_64) => "elp-linux-x86_64-unknown-linux-gnu-otp-",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub assets: Vec<Asset>,
    /// The binary's `--version` names `version`. A nightly's does not: Beamarium makes its
    /// version from the publish time.
    pub prints_version: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// `None` when the API gave no digest. Such an asset never installs.
    pub sha256: Option<[u8; 32]>,
    pub url: String,
}

/// How an asset reaches disk: Expert is one raw binary, ELP a tarball holding `elp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packaging {
    Raw,
    TarGz,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick<'a> {
    Build {
        asset: &'a Asset,
        packaging: Packaging,
        /// Expert's `expert_checksums.txt`, a second source for the digest.
        checksums: Option<&'a Asset>,
    },
    NoBuild {
        oldest: Option<u8>,
    },
}

const EXPERT_CHECKSUMS: &str = "expert_checksums.txt";

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    published_at: Option<String>,
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

pub fn parse_release(kind: ServerKind, json: &[u8]) -> Result<Release, String> {
    let raw: RawRelease = serde_json::from_slice(json).map_err(|e| format!("release JSON: {e}"))?;
    let prints_version = !(kind == ServerKind::Expert && raw.tag_name == "nightly");
    let version = match (kind, raw.tag_name.as_str()) {
        // The nightly tag moves, and two builds can land on one day, so the version is the
        // full publish time with the colons dropped to keep it one safe path component.
        (ServerKind::Expert, "nightly") => {
            let published = raw
                .published_at
                .as_deref()
                .ok_or("nightly release without published_at")?;
            format!("nightly-{}", published.replace(':', ""))
        }
        (ServerKind::Expert, tag) => tag.strip_prefix('v').unwrap_or(tag).to_string(),
        (ServerKind::Elp, tag) => tag.to_string(),
    };
    let version = Version::parse(&version)?;
    let assets = raw
        .assets
        .into_iter()
        .map(|a| Asset {
            sha256: a.digest.as_deref().and_then(parse_digest),
            name: a.name,
            size: a.size,
            url: a.browser_download_url,
        })
        .collect();
    Ok(Release {
        version,
        assets,
        prints_version,
    })
}

impl Release {
    pub fn pick(&self, id: ServerId, platform: Platform) -> Pick<'_> {
        match id {
            ServerId::Expert => {
                let name = platform.expert_asset();
                match self.assets.iter().find(|a| a.name == name) {
                    Some(asset) => Pick::Build {
                        asset,
                        packaging: Packaging::Raw,
                        checksums: self.assets.iter().find(|a| a.name == EXPERT_CHECKSUMS),
                    },
                    None => Pick::NoBuild { oldest: None },
                }
            }
            ServerId::Elp { otp_major } => {
                let builds: Vec<(u8, u32, &Asset)> = self
                    .assets
                    .iter()
                    .filter_map(|a| {
                        let otp = a
                            .name
                            .strip_prefix(platform.elp_prefix())?
                            .strip_suffix(".tar.gz")?;
                        let (major, minor) = otp.split_once('.').unwrap_or((otp, "0"));
                        Some((major.parse().ok()?, minor.parse().ok()?, a))
                    })
                    .collect();
                let best = builds
                    .iter()
                    .filter(|(major, _, _)| *major == otp_major)
                    .max_by_key(|(_, minor, _)| *minor);
                match best {
                    Some((_, _, asset)) => Pick::Build {
                        asset,
                        packaging: Packaging::TarGz,
                        checksums: None,
                    },
                    None => Pick::NoBuild {
                        oldest: builds.iter().map(|(major, _, _)| *major).min(),
                    },
                }
            }
        }
    }
}

/// `sha256:<64 hex digits>`, the form of the API's `digest` field.
pub(crate) fn parse_digest(digest: &str) -> Option<[u8; 32]> {
    parse_hex(digest.strip_prefix("sha256:")?)
}

pub(crate) fn parse_hex(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// The digest `expert_checksums.txt` lists for `asset`. Lines read `<hex>  ./<name>`.
pub fn checksum_for(checksums: &str, asset: &str) -> Option<[u8; 32]> {
    checksums.lines().find_map(|line| {
        let (hex, name) = line.split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name.strip_prefix("./").unwrap_or(name) == asset).then(|| parse_hex(hex))?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_digests_parse_and_bad_ones_do_not() {
        let hex = "c8c97d822b235122744f2841629328917708f03b6e0d91def5c4fea92ef501c7";
        assert_eq!(parse_digest(&format!("sha256:{hex}")).unwrap()[0], 0xc8);
        assert!(parse_digest(hex).is_none());
        assert!(parse_digest("sha256:abc").is_none());
        assert!(parse_digest(&format!("sha512:{hex}")).is_none());
    }

    #[test]
    fn two_nightlies_on_one_day_are_two_versions() {
        let nightly = |published: &str| {
            let json =
                format!(r#"{{"tag_name":"nightly","published_at":"{published}","assets":[]}}"#);
            parse_release(ServerKind::Expert, json.as_bytes())
                .unwrap()
                .version
        };
        let morning = nightly("2026-12-01T03:04:05Z");
        let evening = nightly("2026-12-01T19:30:00Z");
        assert_ne!(morning, evening);
        assert_eq!(morning.as_str(), "nightly-2026-12-01T030405Z");
        let json = r#"{"tag_name":"nightly","published_at":"2026-12-01T03:04:05Z","assets":[]}"#;
        assert!(
            !parse_release(ServerKind::Expert, json.as_bytes())
                .unwrap()
                .prints_version,
            "a nightly's --version cannot name a version Beamarium made up"
        );
        assert!(Version::parse(evening.as_str()).is_ok());
    }

    #[test]
    fn the_checksums_file_names_assets_with_a_dot_slash() {
        let text = "e56a8ea1f2d56d244766a6d38d43df590febf2fcc318253f3142a2313f83f487  ./expert_darwin_amd64\n\
                    c8c97d822b235122744f2841629328917708f03b6e0d91def5c4fea92ef501c7  ./expert_darwin_arm64\n";
        assert_eq!(checksum_for(text, "expert_darwin_arm64").unwrap()[0], 0xc8);
        assert_eq!(checksum_for(text, "expert_darwin_amd64").unwrap()[0], 0xe5);
        assert!(checksum_for(text, "expert_linux_arm64").is_none());
    }
}
