//! `beamarium-drive servers ...`: the store, driven directly, for lanes and the E2 spike.
//! Honors `BEAMARIUM_DATA_DIR` and `BEAMARIUM_RELEASES_URL` like a debug shell.

use beamarium_servers::{
    Channel, Choice, ServerId, Settings, Source, Stage, Store, Version, data_dir, default_store,
};
use serde_json::json;

pub const USAGE: &str = "usage: beamarium-drive servers install <expert|elp:<otp>>
       beamarium-drive servers check <expert|elp:<otp>>
       beamarium-drive servers report-failed <expert|elp:<otp>> <version>
       beamarium-drive servers state <expert|elp:<otp>>
install fetches the latest stable release whatever the settings say. check uses the
settings' source, managed when none is saved.";

fn id(spec: &str) -> Result<ServerId, String> {
    ServerId::parse(spec).ok_or_else(|| format!("no server {spec:?}; use expert or elp:<otp>"))
}

fn store() -> Result<Store, String> {
    default_store().ok_or_else(|| "no Expert or ELP builds for this platform".into())
}

fn settings_source(id: ServerId) -> Source {
    match Settings::load(data_dir().join("settings.json")).choice(id.kind()) {
        Choice::Use(source) => source,
        Choice::Ask | Choice::NeedsBinary => Source::Managed {
            channel: Channel::Stable,
        },
    }
}

fn check(id: ServerId, source: &Source) -> Result<(), String> {
    let store = store()?;
    let mut last = None;
    let result = store.check_now(id, source, &mut |stage| match &stage {
        Stage::Waiting => eprintln!("waiting for another Beamarium window"),
        Stage::Downloading { version, fraction } => {
            let tenth = (fraction * 10.0) as u8;
            if last != Some(tenth) {
                last = Some(tenth);
                eprintln!("downloading {id} {version} {}%", tenth * 10);
            }
        }
        Stage::Verifying { .. } => {}
    });
    match result {
        Ok(checked) => {
            println!("{checked:?}");
            println!("{:?}", store.resolve(id, source));
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

pub fn main(words: &[&str]) -> Result<(), String> {
    match words {
        ["install", spec] => check(
            id(spec)?,
            &Source::Managed {
                channel: Channel::Stable,
            },
        ),
        ["check", spec] => {
            let id = id(spec)?;
            check(id, &settings_source(id))
        }
        ["report-failed", spec, version] => {
            let version = Version::parse(version)?;
            let id = id(spec)?;
            let store = store()?;
            let reported = store
                .report_failed(id, &settings_source(id), &version)
                .map_err(|e| e.to_string())?;
            eprintln!("{reported:?}");
            let state = store.state(id).map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string(&state).expect("state serializes")
            );
            Ok(())
        }
        ["state", spec] => {
            let id = id(spec)?;
            let store = store()?;
            let state = store.state(id).map_err(|e| e.to_string())?;
            let source = settings_source(id);
            println!(
                "{}",
                json!({
                    "data_dir": data_dir(),
                    "source": source.to_string(),
                    "state": state,
                    "resolved": format!("{:?}", store.resolve(id, &source)),
                })
            );
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}
