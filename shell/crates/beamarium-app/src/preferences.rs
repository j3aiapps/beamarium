//! The user's look-and-feel choices: theme, fonts, editor options, and vim mode.
//!
//! They live in `settings.json` beside the server choices, one top-level key per section:
//!
//! ```json
//! {
//!   "theme":  { "mode": "system", "light": "Default Light", "dark": "Default Dark" },
//!   "ui":     { "font_family": ".AppleSystemUIFont", "font_size": 16 },
//!   "editor": { "font_family": "Menlo", "font_size": 13, "tab_size": 2,
//!               "insert_spaces": true,
//!               "soft_wrap": false, "line_numbers": true, "show_whitespace": false },
//!   "vim":    { "enabled": false, "system_clipboard": true },
//!   "assistant": { "engine": "claude", "claude_model": "default", "codex_model": "default" }
//! }
//! ```
//!
//! Reading is lenient: a missing key takes its default, and a wrong one takes its default
//! with a warning naming it, so one typo never resets the rest of the file.

use std::path::Path;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Light or dark, following macOS.
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThemePrefs {
    pub mode: ThemeMode,
    /// The theme used in light mode, by name.
    pub light: String,
    /// The theme used in dark mode, by name.
    pub dark: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UiPrefs {
    pub font_family: String,
    pub font_size: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditorPrefs {
    pub font_family: String,
    pub font_size: f32,
    pub tab_size: usize,
    /// Tab and indenting insert `tab_size` spaces; off, a tab character.
    pub insert_spaces: bool,
    pub soft_wrap: bool,
    pub line_numbers: bool,
    pub show_whitespace: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VimPrefs {
    pub enabled: bool,
    /// Yanks and puts go through the macOS clipboard.
    pub system_clipboard: bool,
}

/// The program that runs the assistant.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    #[default]
    Claude,
    Codex,
    Local,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Claude => "Claude Code",
            Engine::Codex => "Codex",
            Engine::Local => "Local AI",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AssistantPrefs {
    pub engine: Engine,
    /// The models by the ids the engines have for them, or `DEFAULT_MODEL`.
    pub claude_model: String,
    pub codex_model: String,
    pub local_model: String,
    /// Where the local AI server is. Empty to look for one on this Mac.
    pub local_address: String,
}

/// The model that the engine or the account chooses.
pub const DEFAULT_MODEL: &str = "default";

impl AssistantPrefs {
    pub fn model(&self, engine: Engine) -> &str {
        match engine {
            Engine::Claude => &self.claude_model,
            Engine::Codex => &self.codex_model,
            Engine::Local => &self.local_model,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preferences {
    pub theme: ThemePrefs,
    pub ui: UiPrefs,
    pub editor: EditorPrefs,
    pub vim: VimPrefs,
    pub assistant: AssistantPrefs,
}

pub const DEFAULT_LIGHT_THEME: &str = "Default Light";
pub const DEFAULT_DARK_THEME: &str = "Default Dark";
pub const DEFAULT_UI_FONT: &str = ".AppleSystemUIFont";
pub const DEFAULT_EDITOR_FONT: &str = "Menlo";
pub const UI_FONT_SIZES: std::ops::RangeInclusive<f32> = 10.0..=24.0;
pub const EDITOR_FONT_SIZES: std::ops::RangeInclusive<f32> = 8.0..=36.0;
pub const TAB_SIZES: std::ops::RangeInclusive<usize> = 1..=8;

impl Default for Preferences {
    fn default() -> Self {
        Preferences {
            theme: ThemePrefs {
                mode: ThemeMode::System,
                light: DEFAULT_LIGHT_THEME.into(),
                dark: DEFAULT_DARK_THEME.into(),
            },
            ui: UiPrefs {
                font_family: DEFAULT_UI_FONT.into(),
                font_size: 16.0,
            },
            editor: EditorPrefs {
                font_family: DEFAULT_EDITOR_FONT.into(),
                font_size: 13.0,
                tab_size: 2,
                insert_spaces: true,
                soft_wrap: false,
                line_numbers: true,
                show_whitespace: false,
            },
            vim: VimPrefs {
                enabled: false,
                system_clipboard: true,
            },
            assistant: AssistantPrefs {
                engine: Engine::Claude,
                claude_model: DEFAULT_MODEL.into(),
                codex_model: DEFAULT_MODEL.into(),
                local_model: DEFAULT_MODEL.into(),
                local_address: String::new(),
            },
        }
    }
}

/// Preferences read from a file, and what was wrong with it.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub prefs: Preferences,
    pub warnings: Vec<String>,
}

impl Preferences {
    /// Reads the preferences from the settings file. A missing file is all defaults.
    pub fn load(path: &Path) -> Loaded {
        match std::fs::read(path) {
            Ok(bytes) if bytes.iter().all(u8::is_ascii_whitespace) => Loaded::defaults(),
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(root) => Preferences::parse(&root),
                Err(e) => Loaded {
                    prefs: Preferences::default(),
                    warnings: vec![format!("settings.json is not valid JSON: {e}")],
                },
            },
            Err(_) => Loaded::defaults(),
        }
    }

    pub fn parse(root: &Value) -> Loaded {
        let d = Preferences::default();
        let mut r = Reader {
            root: root.as_object(),
            warnings: Vec::new(),
        };
        let prefs = Preferences {
            theme: ThemePrefs {
                mode: r.get("theme", "mode", d.theme.mode),
                light: r.get("theme", "light", d.theme.light),
                dark: r.get("theme", "dark", d.theme.dark),
            },
            ui: UiPrefs {
                font_family: r.family("ui", d.ui.font_family),
                font_size: r.within("ui", "font_size", d.ui.font_size, UI_FONT_SIZES),
            },
            editor: EditorPrefs {
                font_family: r.family("editor", d.editor.font_family),
                font_size: r.within("editor", "font_size", d.editor.font_size, EDITOR_FONT_SIZES),
                tab_size: r.within("editor", "tab_size", d.editor.tab_size, TAB_SIZES),
                insert_spaces: r.get("editor", "insert_spaces", d.editor.insert_spaces),
                soft_wrap: r.get("editor", "soft_wrap", d.editor.soft_wrap),
                line_numbers: r.get("editor", "line_numbers", d.editor.line_numbers),
                show_whitespace: r.get("editor", "show_whitespace", d.editor.show_whitespace),
            },
            vim: VimPrefs {
                enabled: r.get("vim", "enabled", d.vim.enabled),
                system_clipboard: r.get("vim", "system_clipboard", d.vim.system_clipboard),
            },
            assistant: AssistantPrefs {
                engine: r.get("assistant", "engine", d.assistant.engine),
                claude_model: r.get("assistant", "claude_model", d.assistant.claude_model),
                codex_model: r.get("assistant", "codex_model", d.assistant.codex_model),
                local_model: r.get("assistant", "local_model", d.assistant.local_model),
                local_address: r.get("assistant", "local_address", d.assistant.local_address),
            },
        };
        Loaded {
            prefs,
            warnings: r.warnings,
        }
    }

    /// The file's sections for these preferences, every key written out so the file
    /// documents what can be set.
    pub fn sections(&self) -> Vec<(String, Value)> {
        vec![
            (
                "theme".into(),
                json!({ "mode": self.theme.mode, "light": self.theme.light, "dark": self.theme.dark }),
            ),
            (
                "ui".into(),
                json!({ "font_family": self.ui.font_family, "font_size": self.ui.font_size }),
            ),
            (
                "editor".into(),
                json!({
                    "font_family": self.editor.font_family,
                    "font_size": self.editor.font_size,
                    "tab_size": self.editor.tab_size,
                    "insert_spaces": self.editor.insert_spaces,
                    "soft_wrap": self.editor.soft_wrap,
                    "line_numbers": self.editor.line_numbers,
                    "show_whitespace": self.editor.show_whitespace,
                }),
            ),
            (
                "vim".into(),
                json!({ "enabled": self.vim.enabled, "system_clipboard": self.vim.system_clipboard }),
            ),
            (
                "assistant".into(),
                json!({
                    "engine": self.assistant.engine,
                    "claude_model": self.assistant.claude_model,
                    "codex_model": self.assistant.codex_model,
                    "local_model": self.assistant.local_model,
                    "local_address": self.assistant.local_address,
                }),
            ),
        ]
    }

    /// Sets one preference from its `section.key` name and a JSON value, the way the
    /// settings file would, for the Settings view and the automation socket.
    pub fn set(&mut self, name: &str, value: Value) -> Result<(), String> {
        let (section, key) = name
            .split_once('.')
            .ok_or_else(|| format!("not a preference: {name}"))?;
        let mut root = Map::new();
        for (s, v) in self.sections() {
            root.insert(s, v);
        }
        let entry = root
            .get_mut(section)
            .and_then(Value::as_object_mut)
            .filter(|s| s.contains_key(key))
            .ok_or_else(|| format!("not a preference: {name}"))?;
        entry.insert(key.into(), value);
        let loaded = Preferences::parse(&Value::Object(root));
        if let Some(w) = loaded.warnings.into_iter().next() {
            return Err(w);
        }
        *self = loaded.prefs;
        Ok(())
    }
}

impl Loaded {
    fn defaults() -> Loaded {
        Loaded {
            prefs: Preferences::default(),
            warnings: Vec::new(),
        }
    }
}

/// The family name to hand the text system. gpui-component scans every installed font
/// (about 290 ms on macOS) when the theme names its own defaults, `Menlo` or
/// `.SystemUIFont`; these spellings load the same faces without the scan.
pub fn platform_family(family: &str) -> &str {
    if cfg!(target_os = "macos") {
        match family {
            "Menlo" => return "menlo",
            ".SystemUIFont" | "System" => return DEFAULT_UI_FONT,
            _ => {}
        }
    }
    family
}

struct Reader<'a> {
    root: Option<&'a Map<String, Value>>,
    warnings: Vec<String>,
}

impl Reader<'_> {
    fn get<T: DeserializeOwned>(&mut self, section: &str, key: &str, default: T) -> T {
        let Some(value) = self
            .root
            .and_then(|r| r.get(section))
            .and_then(Value::as_object)
            .and_then(|s| s.get(key))
        else {
            return default;
        };
        match serde_json::from_value(value.clone()) {
            Ok(v) => v,
            Err(e) => {
                self.warnings.push(format!("{section}.{key}: {e}"));
                default
            }
        }
    }

    fn within<T>(
        &mut self,
        section: &str,
        key: &str,
        default: T,
        range: std::ops::RangeInclusive<T>,
    ) -> T
    where
        T: DeserializeOwned + PartialOrd + Copy + std::fmt::Display,
    {
        let v = self.get(section, key, default);
        if range.contains(&v) {
            v
        } else {
            self.warnings.push(format!(
                "{section}.{key}: {v} is outside {}..{}",
                range.start(),
                range.end()
            ));
            default
        }
    }

    fn family(&mut self, section: &str, default: String) -> String {
        let v: String = self.get(section, "font_family", default.clone());
        if v.trim().is_empty() {
            self.warnings
                .push(format!("{section}.font_family: empty font name"));
            default
        } else {
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_all_defaults() {
        let loaded = Preferences::parse(&json!({}));
        assert_eq!(loaded.prefs, Preferences::default());
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn one_bad_value_keeps_the_others() {
        let loaded = Preferences::parse(&json!({
            "theme": { "mode": "dark", "dark": "Nord" },
            "editor": { "font_size": "huge", "tab_size": 4, "font_family": "Fira Code" },
            "vim": { "enabled": true },
        }));
        let p = loaded.prefs;
        assert_eq!(p.theme.mode, ThemeMode::Dark);
        assert_eq!(p.theme.dark, "Nord");
        assert_eq!(p.editor.font_size, 13.0, "a bad size takes the default");
        assert_eq!(p.editor.tab_size, 4);
        assert!(p.editor.insert_spaces, "spaces by default");
        assert_eq!(p.editor.font_family, "Fira Code");
        assert!(p.vim.enabled);
        assert_eq!(loaded.warnings.len(), 1);
        assert!(
            loaded.warnings[0].starts_with("editor.font_size"),
            "{:?}",
            loaded.warnings
        );
    }

    #[test]
    fn sizes_outside_their_range_are_refused() {
        let loaded = Preferences::parse(&json!({
            "ui": { "font_size": 3 },
            "editor": { "font_size": 200, "tab_size": 0 },
        }));
        assert_eq!(loaded.prefs.ui.font_size, 16.0);
        assert_eq!(loaded.prefs.editor.font_size, 13.0);
        assert_eq!(loaded.prefs.editor.tab_size, 2);
        assert_eq!(loaded.warnings.len(), 3);
    }

    #[test]
    fn unknown_mode_is_a_warning() {
        let loaded = Preferences::parse(&json!({ "theme": { "mode": "sepia" } }));
        assert_eq!(loaded.prefs.theme.mode, ThemeMode::System);
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn sections_read_back_the_same() {
        let mut p = Preferences::default();
        p.theme.mode = ThemeMode::Light;
        p.theme.light = "Solarized Light".into();
        p.editor.font_size = 15.5;
        p.editor.soft_wrap = true;
        p.vim.enabled = true;
        p.assistant.engine = Engine::Codex;
        p.assistant.codex_model = "gpt-x".into();
        p.assistant.local_model = "qwen".into();
        p.assistant.local_address = "localhost:1".into();
        let root = Value::Object(p.sections().into_iter().collect());
        let loaded = Preferences::parse(&root);
        assert_eq!(loaded.prefs, p);
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn set_takes_a_dotted_name() {
        let mut p = Preferences::default();
        p.set("editor.font_size", json!(18)).unwrap();
        p.set("theme.mode", json!("dark")).unwrap();
        p.set("vim.enabled", json!(true)).unwrap();
        assert_eq!(p.editor.font_size, 18.0);
        assert_eq!(p.theme.mode, ThemeMode::Dark);
        assert!(p.vim.enabled);
        assert!(p.set("editor.font_size", json!(1000)).is_err());
        assert!(p.set("editor.nope", json!(1)).is_err());
        assert!(p.set("nope", json!(1)).is_err());
        assert_eq!(p.editor.font_size, 18.0, "a refused value changes nothing");
    }

    #[test]
    fn invalid_json_is_a_warning_not_a_reset_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ nope").unwrap();
        let loaded = Preferences::load(&path);
        assert_eq!(loaded.prefs, Preferences::default());
        assert_eq!(loaded.warnings.len(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ nope");
    }
}
