//! The app's own icons, served to `svg().path(..)`.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        &[$((
            concat!("icons/", $name, ".svg"),
            include_bytes!(concat!("../assets/icons/", $name, ".svg")).as_slice(),
        )),*]
    };
}

const ICONS: &[(&str, &[u8])] = icons![
    "back",
    "check",
    "case-sensitive",
    "chevron-down",
    "chevron-left",
    "chevron-right",
    "close",
    "replace",
    "dock",
    "elixir",
    "erlang",
    "file",
    "fit",
    "flip",
    "float",
    "folder",
    "follow",
    "glass",
    "minus",
    "online",
    "plus",
    "refresh",
    "trace"
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let found = ICONS.iter().find(|(name, _)| *name == path);
        Ok(found.map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let names = ICONS.iter().filter(|(name, _)| name.starts_with(path));
        Ok(names.map(|(name, _)| (*name).into()).collect())
    }
}
