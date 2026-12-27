//! The one table of language servers: what each serves, which projects it accepts, and how
//! it starts. The binary itself comes from `beamarium-servers`.

use std::path::PathBuf;

use beamarium_protocol::ProjectKind;
use beamarium_servers::{Resolved, ServerKind, Version};

#[derive(Debug)]
pub struct Server {
    pub kind: ServerKind,
    /// LSP language ids it serves.
    pub languages: &'static [&'static str],
    pub accepts: &'static [ProjectKind],
    pub args: &'static [&'static str],
    /// Titles of its progress that end in a build, after which it needs open documents again.
    pub rebuilds: &'static [&'static str],
}

pub const SERVERS: [Server; 2] = [
    Server {
        kind: ServerKind::Expert,
        languages: &["elixir", "eex", "heex"],
        accepts: &[ProjectKind::Mix, ProjectKind::Umbrella],
        args: &["--stdio"],
        // Expert builds the project after it starts and drops edits it gets meanwhile.
        rebuilds: &["Building "],
    },
    Server {
        kind: ServerKind::Elp,
        languages: &["erlang"],
        accepts: &[ProjectKind::Rebar3],
        args: &["server"],
        rebuilds: &[],
    },
];

pub fn server(kind: ServerKind) -> &'static Server {
    SERVERS
        .iter()
        .find(|s| s.kind == kind)
        .expect("every server kind has a row")
}

/// The servers a project of this kind needs.
pub fn for_project(kind: ProjectKind) -> impl Iterator<Item = &'static Server> {
    SERVERS.iter().filter(move |s| s.accepts.contains(&kind))
}

/// A binary to run. `version` is `None` for the user's own binary.
#[derive(Debug, Clone, PartialEq)]
pub struct Binary {
    pub exe: PathBuf,
    pub version: Option<Version>,
}

impl Binary {
    /// The binary the store resolved, or why there is none to run.
    pub fn from_resolved(resolved: Resolved) -> Result<Binary, String> {
        match resolved {
            Resolved::Ready { version, exe } => Ok(Binary {
                exe,
                version: Some(version),
            }),
            Resolved::Own { exe } => Ok(Binary { exe, version: None }),
            Resolved::Installing { version, .. } => Err(format!("{version} is installing")),
            Resolved::Unavailable { reason } => Err(format!("unavailable: {reason:?}")),
        }
    }
}
