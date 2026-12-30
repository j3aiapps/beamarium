//! Applies the preferences in `settings.json`: the theme, the fonts, and the options every
//! open editor reads. The file is watched, so a hand edit applies as soon as it is saved,
//! and the Settings view writes through the same file.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use beamarium_app::preferences::{
    self, DEFAULT_DARK_THEME, DEFAULT_LIGHT_THEME, Preferences, ThemeMode,
};
use gpui::{App, AppContext as _, Global, SharedString, WindowAppearance, px};
use gpui_component::theme::{Theme, ThemeRegistry};
use notify::Watcher as _;

const BUNDLED_THEMES: &str = include_str!("../themes/bundled.json");

/// The preferences in force and what was wrong with the file they came from.
pub struct Prefs {
    pub path: PathBuf,
    pub current: Preferences,
    /// File problems and fallbacks (a theme or font that does not exist), newest last.
    pub warnings: Vec<String>,
    /// Installed font families, listed in the background when Settings first opens.
    pub fonts: Option<Rc<Vec<String>>>,
    fonts_requested: bool,
    _watch: Option<Rc<notify::RecommendedWatcher>>,
}

impl Global for Prefs {}

impl Prefs {
    pub fn get(cx: &App) -> &Preferences {
        &cx.global::<Prefs>().current
    }

    /// Changes one preference, `section.key`, writes the file, and applies it.
    pub fn set(name: &str, value: serde_json::Value, cx: &mut App) -> Result<(), String> {
        let mut next = Prefs::get(cx).clone();
        next.set(name, value)?;
        let path = cx.global::<Prefs>().path.clone();
        beamarium_servers::settings::write_sections(&path, next.sections())
            .map_err(|e| format!("cannot save {}: {e}", path.display()))?;
        apply(next, Vec::new(), cx);
        Ok(())
    }

    /// Applies `name = value` without saving it, to preview a choice. `restore` undoes it.
    pub fn preview(name: &str, value: serde_json::Value, cx: &mut App) -> Result<(), String> {
        let mut next = Prefs::get(cx).clone();
        next.set(name, value)?;
        apply(next, Vec::new(), cx);
        Ok(())
    }

    /// Puts back the preferences a preview replaced.
    pub fn restore(prefs: Preferences, cx: &mut App) {
        apply(prefs, Vec::new(), cx);
    }

    /// Lists the installed font families once, off the UI thread: listing them takes about
    /// 290 ms on macOS.
    pub fn request_fonts(cx: &mut App) {
        let prefs = cx.global_mut::<Prefs>();
        if prefs.fonts_requested {
            return;
        }
        prefs.fonts_requested = true;
        let ts = cx.text_system().clone();
        let names = cx.background_spawn(async move { ts.all_font_names() });
        cx.spawn(async move |cx| {
            let names = names.await;
            cx.update(|cx| {
                cx.global_mut::<Prefs>().fonts = Some(Rc::new(names));
                cx.refresh_windows();
            });
        })
        .detach();
    }

    /// The names of every theme of one mode, sorted, for the theme pickers.
    pub fn theme_names(dark: bool, cx: &App) -> Vec<SharedString> {
        let mut names: Vec<SharedString> = ThemeRegistry::global(cx)
            .themes()
            .values()
            .filter(|t| t.mode.is_dark() == dark)
            .map(|t| t.name.clone())
            .collect();
        names.sort();
        names
    }
}

/// Loads the bundled and the user's themes, reads the preferences, applies them, and
/// starts watching the file. Runs once, after `gpui_component::init` and before the first
/// window opens.
pub fn init(data_dir: &Path, cx: &mut App) {
    load_themes(&data_dir.join("themes"), cx);
    let path = data_dir.join("settings.json");
    let loaded = Preferences::load(&path);
    for w in &loaded.warnings {
        eprintln!("beamarium: settings: {w}");
    }
    let watch = watch(&path, cx);
    cx.set_global(Prefs {
        path,
        current: loaded.prefs.clone(),
        warnings: Vec::new(),
        fonts: None,
        fonts_requested: false,
        _watch: watch,
    });
    apply(loaded.prefs, loaded.warnings, cx);
}

/// Bundled themes first, so a user theme of the same name loses to nothing it can't see:
/// the registry keeps the first theme of each name.
fn load_themes(user_dir: &Path, cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(e) = registry.load_themes_from_str(BUNDLED_THEMES) {
        eprintln!("beamarium: bundled themes: {e}");
    }
    let Ok(entries) = std::fs::read_dir(user_dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    files.sort();
    for file in files {
        let loaded = std::fs::read_to_string(&file)
            .map_err(anyhow::Error::from)
            .and_then(|text| registry.load_themes_from_str(&text));
        if let Err(e) = loaded {
            eprintln!("beamarium: ignoring theme {}: {e}", file.display());
        }
    }
}

/// Applies `next` to the theme and fonts, and stores it so editors and the Settings view
/// see it. `warnings` are the file's own problems; fallbacks found here are added.
fn apply(next: Preferences, mut warnings: Vec<String>, cx: &mut App) {
    let registry = ThemeRegistry::global(cx);
    let pick = |name: &str, default: &str, dark: bool, warnings: &mut Vec<String>| match registry
        .themes()
        .get(name)
        .filter(|t| t.mode.is_dark() == dark)
    {
        Some(t) => t.clone(),
        None => {
            warnings.push(format!(
                "no {} theme named {name:?}; using {default}",
                if dark { "dark" } else { "light" }
            ));
            registry
                .themes()
                .get(default)
                .cloned()
                .unwrap_or_else(|| registry.default_light_theme().clone())
        }
    };
    let light = pick(&next.theme.light, DEFAULT_LIGHT_THEME, false, &mut warnings);
    let dark = pick(&next.theme.dark, DEFAULT_DARK_THEME, true, &mut warnings);

    let ui_font = installed_family(
        &next.ui.font_family,
        preferences::DEFAULT_UI_FONT,
        &mut warnings,
        cx,
    );
    let editor_font = installed_family(
        &next.editor.font_family,
        preferences::DEFAULT_EDITOR_FONT,
        &mut warnings,
        cx,
    );

    let mode = mode_for(next.theme.mode, cx.window_appearance());
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
        theme.mode = mode;
    });
    // The theme's own fonts go in with its colors, so the user's fonts follow it.
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = ui_font;
        theme.font_size = px(next.ui.font_size);
        theme.mono_font_family = editor_font;
        theme.mono_font_size = px(next.editor.font_size);
    });

    cx.set_global(diagram_palette(Theme::global(cx)));
    for w in &warnings {
        eprintln!("beamarium: settings: {w}");
    }
    let prefs = cx.global_mut::<Prefs>();
    prefs.current = next;
    prefs.warnings = warnings;
    cx.refresh_windows();
}

/// Follows a macOS light/dark switch while the mode is System.
pub fn appearance_changed(cx: &mut App) {
    let prefs = Prefs::get(cx);
    if prefs.theme.mode == ThemeMode::System {
        let next = prefs.clone();
        let warnings = cx.global::<Prefs>().warnings.clone();
        apply(next, warnings, cx);
    }
}

fn mode_for(mode: ThemeMode, system: WindowAppearance) -> gpui_component::theme::ThemeMode {
    use gpui_component::theme::ThemeMode as M;
    match mode {
        ThemeMode::Light => M::Light,
        ThemeMode::Dark => M::Dark,
        ThemeMode::System => match system {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => M::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => M::Light,
        },
    }
}

/// The family to use for `wanted`: itself when installed, else `default` and a warning.
/// gpui falls back to another face without saying so, so the face it resolved is checked.
fn installed_family(
    wanted: &str,
    default: &str,
    warnings: &mut Vec<String>,
    cx: &App,
) -> SharedString {
    let name = preferences::platform_family(wanted);
    if name.starts_with('.') {
        return SharedString::from(name.to_owned());
    }
    let ts = cx.text_system();
    let id = ts.resolve_font(&gpui::font(name.to_owned()));
    let found = ts.get_font_for_id(id).map(|f| f.family);
    if found.is_some_and(|f| f.eq_ignore_ascii_case(name)) {
        SharedString::from(name.to_owned())
    } else {
        warnings.push(format!("font {wanted:?} is not installed; using {default}"));
        SharedString::from(preferences::platform_family(default).to_owned())
    }
}

/// Watches the settings file's folder and re-applies the preferences when the file
/// changes. Saves from the Settings view come back here too; applying is idempotent.
fn watch(path: &Path, cx: &mut App) -> Option<Rc<notify::RecommendedWatcher>> {
    let dir = path.parent()?.to_path_buf();
    std::fs::create_dir_all(&dir).ok()?;
    let name = path.file_name()?.to_owned();
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    let pending = Arc::new(Mutex::new(false));
    let flag = pending.clone();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else { return };
        if event.paths.iter().any(|p| p.file_name() == Some(&name)) {
            let mut p = flag.lock().unwrap();
            if !*p {
                *p = true;
                let _ = tx.unbounded_send(());
            }
        }
    })
    .map_err(|e| eprintln!("beamarium: cannot watch settings: {e}"))
    .ok()?;
    watcher
        .watch(&dir, notify::RecursiveMode::NonRecursive)
        .map_err(|e| eprintln!("beamarium: cannot watch {}: {e}", dir.display()))
        .ok()?;
    let file = path.to_path_buf();
    cx.spawn(async move |cx| {
        use futures::StreamExt as _;
        while rx.next().await.is_some() {
            *pending.lock().unwrap() = false;
            let loaded = Preferences::load(&file);
            cx.update(|cx| {
                let same = cx.global::<Prefs>().current == loaded.prefs;
                if !same || !loaded.warnings.is_empty() {
                    apply(loaded.prefs, loaded.warnings, cx);
                }
            });
        }
    })
    .detach();
    Some(Rc::new(watcher))
}

fn diagram_palette(theme: &Theme) -> beamarium_diagrams::Palette {
    if !theme.mode.is_dark() && theme.theme_name() == DEFAULT_LIGHT_THEME {
        return beamarium_diagrams::Palette::default();
    }
    beamarium_diagrams::Palette {
        background: theme.background,
        text: theme.foreground,
        muted: theme.muted_foreground,
        edge: theme.muted_foreground.opacity(0.8),
        border: theme.border,
        accent: theme.ring,
        card: theme.popover,
        group: theme.muted,
        flash: theme.success.opacity(0.5),
    }
}

/// Shows the About panel macOS has for every app, with its icon and version.
#[cfg(target_os = "macos")]
pub fn show_about() {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "\0");
    let options = [
        (c"ApplicationName", c"Beamarium"),
        (
            c"ApplicationVersion",
            std::ffi::CStr::from_bytes_with_nul(VERSION.as_bytes()).unwrap_or_default(),
        ),
        // The build number, which would only repeat the version.
        (c"Version", c""),
        (
            c"Copyright",
            c"An IDE for Elixir and Erlang\nOpen source under the Apache License 2.0",
        ),
    ];
    // SAFETY: called on the main thread, as every action is. The strings end in a nul, and
    // AppKit copies what it keeps of the dictionary.
    unsafe {
        let string = |text: &std::ffi::CStr| -> *mut AnyObject {
            msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()]
        };
        let dictionary: *mut AnyObject = msg_send![class!(NSMutableDictionary), dictionary];
        for (key, value) in options {
            let _: () = msg_send![dictionary, setObject: string(value), forKey: string(key)];
        }
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, orderFrontStandardAboutPanelWithOptions: dictionary];
    }
}

#[cfg(not(target_os = "macos"))]
pub fn show_about() {}

/// Gives the window's title bar and other AppKit chrome the theme's mode. In System mode
/// the window follows macOS again.
#[cfg(target_os = "macos")]
pub fn sync_window(window: &gpui::Window, cx: &App) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let name = match Prefs::get(cx).theme.mode {
        ThemeMode::System => None,
        _ if Theme::global(cx).mode.is_dark() => Some(c"NSAppearanceNameDarkAqua"),
        _ => Some(c"NSAppearanceNameAqua"),
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return;
    };
    // SAFETY: the handle borrows a live NSView owned by this window; every call is an
    // AppKit getter or setter made on the main thread with objects AppKit owns.
    unsafe {
        let view: &AnyObject = appkit.ns_view.cast().as_ref();
        let ns_window: *mut AnyObject = msg_send![view, window];
        let Some(ns_window) = ns_window.as_ref() else {
            return;
        };
        let appearance: *mut AnyObject = match name {
            None => std::ptr::null_mut(),
            Some(name) => {
                let name: *mut AnyObject =
                    msg_send![class!(NSString), stringWithUTF8String: name.as_ptr()];
                msg_send![class!(NSAppearance), appearanceNamed: name]
            }
        };
        let current: *mut AnyObject = msg_send![ns_window, appearance];
        if current != appearance {
            let _: () = msg_send![ns_window, setAppearance: appearance];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn sync_window(_window: &gpui::Window, _cx: &App) {}
