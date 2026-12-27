pub mod app_updates;
pub mod core_client;
#[path = "editor/diagnostics.rs"]
pub mod diagnostics;
#[path = "editor/format.rs"]
pub mod format;
pub mod hotload;
#[path = "editor/outbox.rs"]
pub mod outbox;
pub mod preferences;
#[path = "editor/read_only.rs"]
pub mod read_only;
pub mod servers;
pub mod workspace_lock;

use std::time::{SystemTime, UNIX_EPOCH};

/// One line on stderr per lifecycle milestone, stamped with wall-clock time so a launcher
/// can measure from the moment it spawned the shell.
pub fn log_milestone(name: &str) {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    eprintln!("beamarium: {name} unix_ms={ms}");
}
