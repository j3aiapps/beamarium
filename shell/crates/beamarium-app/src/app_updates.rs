//! Keeps Beamarium up to date from its GitHub releases, on a worker thread. It checks at start
//! and every 24 hours, and on Check for Updates. A newer release downloads and unpacks in the
//! background; the status bar then offers Restart to Update.
//!
//! A failed automatic check is logged and never shown. Check for Updates shows every outcome.

use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use beamarium_servers::app_update::{self, AppVersion, Checked, Signer, Updates};

use crate::servers::CHECK_EVERY;

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Nothing to show.
    Quiet,
    Checking,
    Downloading {
        version: AppVersion,
        fraction: f32,
    },
    Ready {
        version: AppVersion,
        app: PathBuf,
    },
    /// A newer version is out, but this copy of the app cannot replace itself, as when it
    /// runs from a disk image or a folder this account cannot change, or no Developer ID
    /// signed it.
    Manual {
        version: AppVersion,
    },
    /// What an asked-for check found.
    Told(String),
}

/// The button a status item offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    RestartToUpdate,
    ShowRelease,
}

impl Button {
    pub fn label(self) -> &'static str {
        match self {
            Button::RestartToUpdate => "Restart to Update",
            Button::ShowRelease => "Show Release",
        }
    }
}

impl Status {
    /// The status bar's text and button, or none when there is nothing to say.
    pub fn shown(&self) -> Option<(String, Option<Button>)> {
        match self {
            Status::Quiet => None,
            Status::Checking => Some(("Checking for Beamarium updates".into(), None)),
            Status::Downloading { version, fraction } => Some((
                format!("Beamarium {version} downloading {:.0}%", fraction * 100.0),
                None,
            )),
            Status::Ready { version, .. } => Some((
                format!("Beamarium {version} ready"),
                Some(Button::RestartToUpdate),
            )),
            Status::Manual { version } => Some((
                format!("Beamarium {version} available"),
                Some(Button::ShowRelease),
            )),
            Status::Told(text) => Some((text.clone(), None)),
        }
    }
}

pub const RELEASE_PAGE: &str = "https://github.com/j3aiapps/beamarium/releases/latest";

pub struct AppUpdates {
    status: Arc<Mutex<Status>>,
    running: PathBuf,
    asks: Sender<()>,
}

impl AppUpdates {
    /// Starts checking for the app bundle at `running`, at version `current`. `notify` runs on
    /// the worker thread after the status changes.
    pub fn start(
        updates: Updates,
        running: PathBuf,
        current: AppVersion,
        notify: impl Fn() + Send + 'static,
    ) -> AppUpdates {
        let status = Arc::new(Mutex::new(Status::Quiet));
        let (asks, asked) = mpsc::channel::<()>();
        let shared = status.clone();
        let bundle = running.clone();
        thread::spawn(move || {
            let signer = app_update::replaceable(&bundle)
                .then(|| Signer::of(&bundle))
                .flatten();
            let set = |s: Status| {
                *shared.lock().unwrap() = s;
                notify();
            };
            let mut asked_now = false;
            loop {
                if asked_now {
                    set(Status::Checking);
                }
                let checked = updates.check(current, signer.as_ref(), &mut |version, fraction| {
                    set(Status::Downloading { version, fraction })
                });
                let next = match checked {
                    Ok(Checked::Available(version)) => Status::Manual { version },
                    Ok(Checked::Ready { version, app }) => Status::Ready { version, app },
                    Ok(Checked::UpToDate) if asked_now => {
                        Status::Told(format!("Beamarium {current} is up to date"))
                    }
                    Ok(Checked::NoBuild(version)) if asked_now => {
                        Status::Told(format!("Beamarium {version} has no build for this Mac"))
                    }
                    Err(e) if asked_now => Status::Told(format!("Update check failed: {e}")),
                    Err(e) => {
                        eprintln!("beamarium: update check failed: {e}");
                        Status::Quiet
                    }
                    Ok(_) => Status::Quiet,
                };
                set(next);
                match asked.recv_timeout(CHECK_EVERY) {
                    Ok(()) => asked_now = true,
                    Err(RecvTimeoutError::Timeout) => asked_now = false,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        AppUpdates {
            status,
            running,
            asks,
        }
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn check_now(&self) {
        let _ = self.asks.send(());
    }

    /// Starts the swap to the ready update, which runs once this process ends and opens the
    /// new app. True when the caller should quit now.
    pub fn apply(&self) -> bool {
        let Status::Ready { app, .. } = self.status() else {
            return false;
        };
        match app_update::apply(&self.running, &app, std::process::id(), true) {
            Ok(_) => true,
            Err(e) => {
                *self.status.lock().unwrap() = Status::Told(format!("Cannot update: {e}"));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_status_reads_as_one_short_item() {
        let v = AppVersion(0, 2, 0);
        let shown = |s: Status| s.shown();
        assert_eq!(shown(Status::Quiet), None);
        assert_eq!(
            shown(Status::Downloading {
                version: v,
                fraction: 0.416
            }),
            Some(("Beamarium 0.2.0 downloading 42%".into(), None))
        );
        assert_eq!(
            shown(Status::Ready {
                version: v,
                app: "/u/0.2.0/Beamarium.app".into()
            }),
            Some((
                "Beamarium 0.2.0 ready".into(),
                Some(Button::RestartToUpdate)
            ))
        );
        assert_eq!(
            shown(Status::Manual { version: v }).unwrap().1,
            Some(Button::ShowRelease)
        );
    }
}
