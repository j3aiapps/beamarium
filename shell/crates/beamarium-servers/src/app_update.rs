//! Beamarium's own updates, from the DMGs its GitHub releases carry.
//!
//! A check asks for the latest release. A newer one downloads into `<dir>/<version>.partial/`,
//! where its digest is checked against the one GitHub lists, the DMG is mounted read-only,
//! and the app inside is copied out. The app must name the release's version and be signed by
//! the running app's [`Signer`], so a DMG that someone else put in a release never installs.
//! Then the directory is renamed to `<dir>/<version>/`, so a crash at any step leaves only a
//! `.partial` directory that the next check deletes.
//!
//! The running app is never changed. [`apply`] starts a script that waits for this process to
//! end, moves the running bundle aside, moves the new one into its place, and opens it. If the
//! move fails, the old bundle goes back.

use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use serde::Deserialize;

use crate::github::Asset;
use crate::http::{Fetched, Http, HttpError};
use crate::install::{hex, sha256};

pub const REPO: &str = "j3aiapps/beamarium";
const PARTIAL: &str = ".partial";
const APP: &str = "Beamarium.app";

/// A release's version, `major.minor.patch`, as its tag `v<version>` and `Cargo.toml` give it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct AppVersion(pub u32, pub u32, pub u32);

impl AppVersion {
    pub fn parse(text: &str) -> Option<AppVersion> {
        let mut parts = text.split('.').map(|p| p.parse::<u32>().ok());
        let version = AppVersion(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

impl fmt::Display for AppVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// The DMG a release carries for `arch`, as `package-macos.sh` names it.
pub fn dmg_name(version: AppVersion, arch: &str) -> String {
    format!("Beamarium-{version}-macos-{arch}.dmg")
}

/// The latest release and its DMG for this Mac, when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latest {
    pub version: AppVersion,
    pub dmg: Option<Asset>,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

pub fn parse_latest(json: &[u8], arch: &str) -> Result<Latest, String> {
    let raw: RawRelease = serde_json::from_slice(json).map_err(|e| format!("release JSON: {e}"))?;
    let version = raw
        .tag_name
        .strip_prefix('v')
        .and_then(AppVersion::parse)
        .ok_or_else(|| format!("the release tag {} is not v<version>", raw.tag_name))?;
    let name = dmg_name(version, arch);
    let dmg = raw
        .assets
        .into_iter()
        .find(|a| a.name == name)
        .map(|a| Asset {
            sha256: a.digest.as_deref().and_then(crate::github::parse_digest),
            name: a.name,
            size: a.size,
            url: a.browser_download_url,
        });
    Ok(Latest { version, dmg })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    UpToDate,
    /// The latest release has no DMG for this Mac.
    NoBuild(AppVersion),
    /// A newer release is out. Nothing was downloaded, as the check had no signer.
    Available(AppVersion),
    /// The new app is unpacked and checked, ready for [`apply`].
    Ready {
        version: AppVersion,
        app: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Http(HttpError),
    Release(String),
    /// The download or the app in it is not what the release says.
    Verification(String),
    Local(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Http(e) => write!(f, "{e}"),
            UpdateError::Release(e) => write!(f, "{e}"),
            UpdateError::Verification(e) => write!(f, "verification failed: {e}"),
            UpdateError::Local(e) => write!(f, "{e}"),
        }
    }
}

impl From<io::Error> for UpdateError {
    fn from(e: io::Error) -> Self {
        UpdateError::Local(e.to_string())
    }
}

/// Who must have signed an update: the running app's own designated requirement, which names
/// its identifier and its Developer ID team. A renewed certificate of the team still meets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signer(String);

impl Signer {
    /// The signer of `app`, or none when no Developer ID signed it, as for a local build.
    pub fn of(app: &Path) -> Option<Signer> {
        let out = Command::new("codesign")
            .args(["-d", "-r-"])
            .arg(app)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        Signer::parse(&String::from_utf8_lossy(&out.stdout))
    }

    fn parse(codesign: &str) -> Option<Signer> {
        let requirement = codesign
            .lines()
            .find_map(|line| line.strip_prefix("designated => "))?;
        [
            "identifier ",
            "anchor apple generic",
            "certificate leaf[field.1.2.840.113635.100.6.1.13]",
            "certificate leaf[subject.OU] = ",
        ]
        .iter()
        .all(|part| requirement.contains(part))
        .then(|| Signer(requirement.to_string()))
    }
}

/// Checks for and prepares updates, keeping them under `dir`.
pub struct Updates {
    dir: PathBuf,
    api: String,
    arch: &'static str,
    http: Box<dyn Http>,
}

impl Updates {
    pub fn new(dir: PathBuf, api: &str, arch: &'static str, http: Box<dyn Http>) -> Updates {
        Updates {
            dir,
            api: format!("{}/repos/{REPO}/releases/latest", api.trim_end_matches('/')),
            arch,
            http,
        }
    }

    /// Asks for the latest release and, when it is newer than `current`, makes it ready.
    /// `progress` gets the version and the downloaded fraction. An update made ready before
    /// is not downloaded again. Without a `signer` it only says that a release is available.
    pub fn check(
        &self,
        current: AppVersion,
        signer: Option<&Signer>,
        progress: &mut dyn FnMut(AppVersion, f32),
    ) -> Result<Checked, UpdateError> {
        let body = match self.http.get(&self.api, None).map_err(UpdateError::Http)? {
            Fetched::Ok { body, .. } => body,
            Fetched::NotModified => return Err(UpdateError::Release("no release body".into())),
        };
        let latest = parse_latest(&body, self.arch).map_err(UpdateError::Release)?;
        if latest.version <= current {
            self.keep(None)?;
            return Ok(Checked::UpToDate);
        }
        let Some(dmg) = latest.dmg else {
            return Ok(Checked::NoBuild(latest.version));
        };
        let Some(signer) = signer else {
            return Ok(Checked::Available(latest.version));
        };
        let ready = self.dir.join(latest.version.to_string()).join(APP);
        if verify(&ready, latest.version, signer).is_ok() {
            return Ok(Checked::Ready {
                version: latest.version,
                app: ready,
            });
        }
        let app = self.prepare(latest.version, &dmg, signer, progress)?;
        self.keep(Some(latest.version))?;
        Ok(Checked::Ready {
            version: latest.version,
            app,
        })
    }

    fn prepare(
        &self,
        version: AppVersion,
        dmg: &Asset,
        signer: &Signer,
        progress: &mut dyn FnMut(AppVersion, f32),
    ) -> Result<PathBuf, UpdateError> {
        let expected = dmg.sha256.ok_or_else(|| {
            UpdateError::Verification(format!("the release lists no digest for {}", dmg.name))
        })?;
        let partial = self.dir.join(format!("{version}{PARTIAL}"));
        let _ = fs::remove_dir_all(&partial);
        fs::create_dir_all(&partial)?;
        let file = partial.join("update.dmg");
        {
            let mut out = File::create(&file)?;
            let size = dmg.size.max(1) as f32;
            self.http
                .download(&dmg.url, &mut out, &mut |bytes| {
                    progress(version, (bytes as f32 / size).min(1.0))
                })
                .map_err(UpdateError::Http)?;
        }
        let actual = sha256(&fs::read(&file)?);
        if actual != expected {
            let _ = fs::remove_dir_all(&partial);
            return Err(UpdateError::Verification(format!(
                "{} has digest {}, the release lists {}",
                dmg.name,
                hex(&actual),
                hex(&expected)
            )));
        }
        let app = partial.join(APP);
        let unpacked = unpack(&file, &partial.join("mnt"), &app);
        let _ = fs::remove_file(&file);
        if let Err(e) = unpacked.and_then(|()| verify(&app, version, signer)) {
            let _ = fs::remove_dir_all(&partial);
            return Err(e);
        }
        let done = self.dir.join(version.to_string());
        let _ = fs::remove_dir_all(&done);
        fs::rename(&partial, &done)?;
        Ok(done.join(APP))
    }

    /// Deletes every update but `version`'s, and every leftover `.partial` directory.
    fn keep(&self, version: Option<AppVersion>) -> io::Result<()> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Ok(());
        };
        let keep = version.map(|v| v.to_string());
        for entry in entries.flatten() {
            if keep.as_deref() != entry.file_name().to_str() {
                let path = entry.path();
                if path.is_dir() {
                    fs::remove_dir_all(path)?;
                }
            }
        }
        Ok(())
    }
}

/// Copies the app out of `dmg`, mounted read-only at `mount` and detached after.
fn unpack(dmg: &Path, mount: &Path, app: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(mount)?;
    run(Command::new("hdiutil")
        .args(["attach", "-quiet", "-nobrowse", "-noautoopen", "-readonly"])
        .arg("-mountpoint")
        .arg(mount)
        .arg(dmg))
    .map_err(|e| UpdateError::Verification(format!("cannot open the DMG: {e}")))?;
    let copied = run(Command::new("ditto").arg(mount.join(APP)).arg(app))
        .map_err(|e| UpdateError::Verification(format!("the DMG holds no {APP}: {e}")));
    let _ = run(Command::new("hdiutil")
        .args(["detach", "-quiet", "-force"])
        .arg(mount));
    let _ = fs::remove_dir(mount);
    copied
}

/// The app must be the release's version, and `signer`'s signature must hold.
fn verify(app: &Path, version: AppVersion, signer: &Signer) -> Result<(), UpdateError> {
    match bundle_version(app) {
        Some(v) if v == version => {}
        found => {
            return Err(UpdateError::Verification(format!(
                "the app is version {}, the release is {version}",
                found.map_or("unknown".into(), |v| v.to_string())
            )));
        }
    }
    run(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(format!("-R={}", signer.0))
        .arg(app))
    .map_err(|e| UpdateError::Verification(format!("the app's signature: {e}")))
}

fn run(command: &mut Command) -> Result<(), String> {
    let out = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(err.trim().lines().last().unwrap_or("failed").to_string())
}

/// The version in an app's `Info.plist`, as `bundle-macos.sh` writes it.
pub fn bundle_version(app: &Path) -> Option<AppVersion> {
    let plist = fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    let after = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?;
    let value = after.trim_start().strip_prefix("<string>")?;
    AppVersion::parse(value.split("</string>").next()?.trim())
}

/// The app bundle the running binary is in, when it runs from one.
pub fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.parent()?.parent()?.parent()?;
    (app.extension()? == "app" && app.join("Contents/Info.plist").is_file())
        .then(|| app.to_path_buf())
}

/// Whether this process may replace `app`: its folder must be writable, which an app that
/// macOS runs from a randomized read-only copy, or from a disk image, is not.
pub fn replaceable(app: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let Some(folder) = app.parent() else {
        return false;
    };
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a valid NUL-terminated string for the call's duration.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

const SWAP: &str = r#"
pid=$1 running=$2 new=$3 aside=$4 relaunch=$5
while kill -0 "$pid" 2>/dev/null; do sleep 0.2; done
rm -rf "$aside"
mv "$running" "$aside" || exit 1
if mv "$new" "$running"; then
  rm -rf "$aside"
else
  mv "$aside" "$running"
fi
if [ "$relaunch" = 1 ]; then open "$running"; fi
"#;

/// Starts the script that replaces `running` with `new` once process `pid` ends, and opens
/// the app again when `relaunch` is set. The caller quits next.
pub fn apply(running: &Path, new: &Path, pid: u32, relaunch: bool) -> io::Result<Child> {
    let aside = new.with_file_name("previous.app");
    Command::new("/bin/sh")
        .arg("-c")
        .arg(SWAP)
        .arg("beamarium-update")
        .arg(pid.to_string())
        .arg(running)
        .arg(new)
        .arg(aside)
        .arg(if relaunch { "1" } else { "0" })
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Mutex;

    #[test]
    fn versions_order_by_number_not_by_text() {
        let v = |s| AppVersion::parse(s).unwrap();
        assert!(v("0.10.0") > v("0.9.3"));
        assert!(v("1.0.0") > v("0.99.99"));
        assert_eq!(v("0.2.0").to_string(), "0.2.0");
        for bad in ["0.2", "0.2.0.1", "v0.2.0", "0.2.x", ""] {
            assert_eq!(AppVersion::parse(bad), None, "{bad}");
        }
    }

    fn release(tag: &str, assets: &[(&str, Option<&str>)]) -> Vec<u8> {
        let assets: Vec<String> = assets
            .iter()
            .map(|(name, digest)| {
                let digest = digest.map_or("null".into(), |d| format!("\"sha256:{d}\""));
                format!(
                    r#"{{"name":"{name}","size":3,"digest":{digest},"browser_download_url":"http://x/{name}"}}"#
                )
            })
            .collect();
        format!(r#"{{"tag_name":"{tag}","assets":[{}]}}"#, assets.join(",")).into_bytes()
    }

    #[test]
    fn the_latest_release_names_its_dmg_for_this_mac() {
        let digest = "c8c97d822b235122744f2841629328917708f03b6e0d91def5c4fea92ef501c7";
        let json = release(
            "v0.2.0",
            &[
                ("Beamarium-0.2.0-macos-x86_64.dmg", Some(digest)),
                ("Beamarium-0.2.0-macos-arm64.dmg", Some(digest)),
                ("Beamarium-0.2.0-macos-arm64.dmg.sha256", None),
            ],
        );
        let latest = parse_latest(&json, "arm64").unwrap();
        assert_eq!(latest.version, AppVersion(0, 2, 0));
        let dmg = latest.dmg.unwrap();
        assert_eq!(dmg.name, "Beamarium-0.2.0-macos-arm64.dmg");
        assert_eq!(dmg.sha256.unwrap()[0], 0xc8);
        assert_eq!(parse_latest(&json, "riscv64").unwrap().dmg, None);
        assert!(parse_latest(&release("nightly", &[]), "arm64").is_err());
    }

    /// Answers the release API with `release` and every download with `body`.
    struct Fake {
        release: Vec<u8>,
        body: Vec<u8>,
        downloads: Mutex<u32>,
    }

    impl Http for Fake {
        fn get(&self, _url: &str, _etag: Option<&str>) -> Result<Fetched, HttpError> {
            Ok(Fetched::Ok {
                body: self.release.clone(),
                etag: None,
            })
        }

        fn download(
            &self,
            _url: &str,
            out: &mut dyn Write,
            on_bytes: &mut dyn FnMut(u64),
        ) -> Result<(), HttpError> {
            *self.downloads.lock().unwrap() += 1;
            out.write_all(&self.body)
                .map_err(|e| HttpError::Local(e.to_string()))?;
            on_bytes(self.body.len() as u64);
            Ok(())
        }
    }

    fn updates(dir: &Path, release: Vec<u8>, body: Vec<u8>) -> Updates {
        let http = Fake {
            release,
            body,
            downloads: Mutex::new(0),
        };
        Updates::new(dir.to_path_buf(), "http://x", "arm64", Box::new(http))
    }

    #[test]
    fn a_release_no_newer_than_this_app_is_no_update_and_clears_old_ones() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("0.1.0/Beamarium.app")).unwrap();
        fs::create_dir_all(dir.path().join("0.2.0.partial")).unwrap();
        let u = updates(dir.path(), release("v0.2.0", &[]), vec![]);
        let checked = u
            .check(AppVersion(0, 2, 0), Some(&signer()), &mut |_, _| {})
            .unwrap();
        assert_eq!(checked, Checked::UpToDate);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let u = updates(dir.path(), release("v0.3.0", &[]), vec![]);
        let checked = u
            .check(AppVersion(0, 2, 0), Some(&signer()), &mut |_, _| {})
            .unwrap();
        assert_eq!(checked, Checked::NoBuild(AppVersion(0, 3, 0)));
    }

    #[test]
    fn a_download_whose_digest_differs_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let wrong = hex(&sha256(b"something else"));
        let json = release(
            "v0.2.0",
            &[("Beamarium-0.2.0-macos-arm64.dmg", Some(wrong.as_str()))],
        );
        let u = updates(dir.path(), json, b"dmg".to_vec());
        let mut seen = vec![];
        let err = u
            .check(AppVersion(0, 1, 0), Some(&signer()), &mut |v, f| {
                seen.push((v, f))
            })
            .unwrap_err();
        assert!(matches!(err, UpdateError::Verification(ref e) if e.contains("digest")));
        assert_eq!(seen, [(AppVersion(0, 2, 0), 1.0)]);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// A signer that the ad-hoc signed `fake_app` meets, as no test has a Developer ID.
    fn signer() -> Signer {
        Signer("identifier \"dev.beamarium.Beamarium\"".into())
    }

    const DEVELOPER_ID: &str = "identifier \"dev.beamarium.Beamarium\" and anchor apple generic \
        and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ \
        and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ \
        and certificate leaf[subject.OU] = \"ABCDE12345\"";

    #[test]
    fn only_a_developer_id_signature_names_a_signer() {
        let signed = format!("designated => {DEVELOPER_ID}\n");
        assert_eq!(Signer::parse(&signed), Some(Signer(DEVELOPER_ID.into())));
        for unsigned in [
            "# designated => cdhash H\"f8edc235\"\n",
            "designated => cdhash H\"f8\"\n",
            "",
        ] {
            assert_eq!(Signer::parse(unsigned), None, "{unsigned}");
        }
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join(APP);
        fake_app(&app, "0.1.0");
        assert_eq!(Signer::of(&app), None);
    }

    #[test]
    fn an_update_by_another_signer_is_refused_even_when_it_was_ready() {
        let dir = tempfile::tempdir().unwrap();
        let dmg = dmg_of("0.2.0");
        let digest = hex(&sha256(&dmg));
        let json = release(
            "v0.2.0",
            &[("Beamarium-0.2.0-macos-arm64.dmg", Some(digest.as_str()))],
        );
        fake_app(&dir.path().join("0.2.0").join(APP), "0.2.0");
        let u = updates(dir.path(), json, dmg);
        let team = Signer(DEVELOPER_ID.into());
        let err = u
            .check(AppVersion(0, 1, 0), Some(&team), &mut |_, _| {})
            .unwrap_err();
        assert!(
            matches!(err, UpdateError::Verification(ref e) if e.contains("requirement")),
            "{err}"
        );
        assert!(!dir.path().join("0.2.0.partial").exists());
    }

    #[test]
    fn without_a_signer_nothing_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let json = release("v0.2.0", &[("Beamarium-0.2.0-macos-arm64.dmg", None)]);
        let u = updates(dir.path(), json, vec![]);
        let checked = u
            .check(AppVersion(0, 1, 0), None, &mut |_, _| panic!("downloaded"))
            .unwrap();
        assert_eq!(checked, Checked::Available(AppVersion(0, 2, 0)));
    }

    /// A bundle as `bundle-macos.sh` makes one, ad-hoc signed.
    fn fake_app(at: &Path, version: &str) {
        fs::create_dir_all(at.join("Contents/MacOS")).unwrap();
        fs::write(
            at.join("Contents/Info.plist"),
            format!(
                "<plist><dict><key>CFBundleExecutable</key><string>beamarium</string>\
                 <key>CFBundleIdentifier</key><string>dev.beamarium.Beamarium</string>\
                 <key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>"
            ),
        )
        .unwrap();
        fs::write(at.join("Contents/MacOS/beamarium"), "#!/bin/sh\n").unwrap();
        let status = Command::new("codesign")
            .args(["--force", "--sign", "-"])
            .arg(at)
            .output()
            .unwrap()
            .status;
        assert!(status.success());
    }

    fn dmg_of(app_version: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        fake_app(&dir.path().join("stage/Beamarium.app"), app_version);
        let dmg = dir.path().join("x.dmg");
        let status = Command::new("hdiutil")
            .args([
                "create",
                "-quiet",
                "-volname",
                "Beamarium",
                "-fs",
                "HFS+",
                "-srcfolder",
            ])
            .arg(dir.path().join("stage"))
            .arg(&dmg)
            .status()
            .unwrap();
        assert!(status.success());
        fs::read(dmg).unwrap()
    }

    #[test]
    fn a_newer_release_unpacks_once_and_an_app_of_another_version_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let dmg = dmg_of("0.2.0");
        let digest = hex(&sha256(&dmg));
        let json = release(
            "v0.2.0",
            &[("Beamarium-0.2.0-macos-arm64.dmg", Some(digest.as_str()))],
        );
        let http = Fake {
            release: json.clone(),
            body: dmg,
            downloads: Mutex::new(0),
        };
        let u = Updates::new(
            dir.path().to_path_buf(),
            "http://x",
            "arm64",
            Box::new(http),
        );
        let ready = dir.path().join("0.2.0/Beamarium.app");
        for _ in 0..2 {
            let checked = u
                .check(AppVersion(0, 1, 0), Some(&signer()), &mut |_, _| {})
                .unwrap();
            assert_eq!(
                checked,
                Checked::Ready {
                    version: AppVersion(0, 2, 0),
                    app: ready.clone()
                }
            );
        }
        assert_eq!(bundle_version(&ready), Some(AppVersion(0, 2, 0)));
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["0.2.0"], "no partial is left");
        let inside: Vec<_> = fs::read_dir(dir.path().join("0.2.0"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(inside, ["Beamarium.app"], "no DMG or mount point is left");

        let other = tempfile::tempdir().unwrap();
        let dmg = dmg_of("0.1.9");
        let digest = hex(&sha256(&dmg));
        let json = release(
            "v0.2.0",
            &[("Beamarium-0.2.0-macos-arm64.dmg", Some(digest.as_str()))],
        );
        let u = updates(other.path(), json, dmg);
        let err = u
            .check(AppVersion(0, 1, 0), Some(&signer()), &mut |_, _| {})
            .unwrap_err();
        assert!(matches!(err, UpdateError::Verification(ref e) if e.contains("0.1.9")));
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }

    fn marker(app: &Path) -> String {
        fs::read_to_string(app.join("marker")).unwrap()
    }

    #[test]
    fn the_swap_waits_for_the_app_to_end_then_puts_the_new_one_in_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let running = dir.path().join("Applications/Beamarium.app");
        let new = dir.path().join("updates/0.2.0/Beamarium.app");
        for (app, text) in [(&running, "old"), (&new, "new")] {
            fs::create_dir_all(app).unwrap();
            fs::write(app.join("marker"), text).unwrap();
        }
        let mut app = Command::new("sleep").arg("1").spawn().unwrap();
        let mut swap = apply(&running, &new, app.id(), false).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(marker(&running), "old", "nothing moves while the app runs");
        app.wait().unwrap();
        assert!(swap.wait().unwrap().success());
        assert_eq!(marker(&running), "new");
        assert!(!new.exists());
        assert!(!dir.path().join("updates/0.2.0/previous.app").exists());
    }

    #[test]
    fn a_swap_that_cannot_move_the_new_app_keeps_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let running = dir.path().join("Beamarium.app");
        fs::create_dir_all(&running).unwrap();
        fs::write(running.join("marker"), "old").unwrap();
        let gone = dir.path().join("updates/0.2.0/Beamarium.app");
        fs::create_dir_all(gone.parent().unwrap()).unwrap();
        let mut ended = Command::new("true").spawn().unwrap();
        ended.wait().unwrap();
        apply(&running, &gone, ended.id(), false)
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(marker(&running), "old");
    }

    #[test]
    fn the_version_comes_from_the_bundles_info_plist() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Beamarium.app");
        fake_app(&app, "1.2.3");
        assert_eq!(bundle_version(&app), Some(AppVersion(1, 2, 3)));
        assert!(replaceable(&app));
        assert!(!replaceable(Path::new(
            "/System/Applications/Beamarium.app"
        )));
    }
}
