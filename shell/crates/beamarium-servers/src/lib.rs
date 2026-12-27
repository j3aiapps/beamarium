//! Installs, updates, and rolls back Expert and ELP. The shell asks `Store::resolve` for a
//! binary; checks and installs run off the UI thread.

pub mod app_update;
pub mod github;
pub mod http;
pub mod install;
pub mod settings;
pub mod state;
pub mod store;

use std::path::PathBuf;

pub use github::{Platform, Releases};
pub use install::Stage;
pub use settings::{Choice, Settings};
pub use state::{
    Channel, RejectReason, Rejected, Resolved, ServerId, ServerKind, ServerState, Source,
    Unavailable, Version,
};
pub use store::{CheckError, Checked, Offer, Reported, Store, Trigger};

/// `~/Library/Application Support/Beamarium` on macOS, `$XDG_DATA_HOME/beamarium` elsewhere.
/// Debug builds take `BEAMARIUM_DATA_DIR` instead, so live checks run against an empty one.
pub fn data_dir() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("BEAMARIUM_DATA_DIR") {
        return dir.into();
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()));
    if cfg!(target_os = "macos") {
        return home.join("Library/Application Support/Beamarium");
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("beamarium")
}

/// GitHub's API. Debug builds take `BEAMARIUM_RELEASES_URL` instead, for `fake_releases`.
pub fn api_base() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("BEAMARIUM_RELEASES_URL") {
        return url;
    }
    github::GITHUB_API.into()
}

pub fn releases() -> Releases {
    Releases::new(api_base())
}

/// Beamarium's own updates, under `data_dir()/updates`.
pub fn app_updates() -> app_update::Updates {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    app_update::Updates::new(
        data_dir().join("updates"),
        &api_base(),
        arch,
        Box::new(http::Ureq::default()),
    )
}

/// The store for this machine, under `data_dir()/servers`.
pub fn default_store() -> Option<Store> {
    Some(Store::new(
        data_dir().join("servers"),
        releases(),
        Platform::current()?,
        Box::new(http::Ureq::default()),
    ))
}
