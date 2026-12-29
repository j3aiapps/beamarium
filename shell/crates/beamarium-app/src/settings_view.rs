//! Settings: a dialog over the window with a page list on the left, one page of rows on
//! the right, and Done. Every control writes `settings.json` through [`Prefs::set`], so the
//! file and the window always agree.

use beamarium_app::preferences::{
    EDITOR_FONT_SIZES, Engine, Preferences, ThemeMode, UI_FONT_SIZES, platform_family,
};
use gpui::{
    AnyElement, App, Context, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px, relative,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme as _, Selectable as _, Sizable as _};
use serde_json::json;

use crate::Workspace;
use crate::appearance::Prefs;
use crate::assistant::{Assistant, SignIn, chatgpt, install_page, installed};

/// Editor fonts offered first when installed, ZParen's list. Fonts with ligatures come
/// with their Nerd Font builds, which install under other family names. Any installed
/// family whose name says it is monospaced is offered with them.
const MONO_FONTS: &[&str] = &[
    "SF Mono",
    "Menlo",
    "Monaco",
    "Courier New",
    "PT Mono",
    "Andale Mono",
    "JetBrains Mono",
    "JetBrainsMono Nerd Font",
    "JetBrainsMono Nerd Font Mono",
    "Fira Code",
    "FiraCode Nerd Font",
    "FiraCode Nerd Font Mono",
    "Fira Mono",
    "Source Code Pro",
    "IBM Plex Mono",
    "Cascadia Code",
    "CaskaydiaCove Nerd Font",
    "CaskaydiaCove Nerd Font Mono",
    "Hack",
    "Iosevka",
    "Iosevka Term",
    "Iosevka Nerd Font",
    "IosevkaTerm Nerd Font",
    "Inconsolata",
    "Ubuntu Mono",
    "Roboto Mono",
    "Victor Mono",
    "VictorMono Nerd Font",
    "VictorMono Nerd Font Mono",
    "Geist Mono",
    "Commit Mono",
    "Monaspace Neon",
    "Monaspace Argon",
    "MonaspiceNe Nerd Font",
    "Maple Mono",
    "Maple Mono NF",
    "Lilex",
    "Lilex Nerd Font",
    "0xProto",
    "0xProto Nerd Font",
    "Berkeley Mono",
    "Input Mono",
    "Operator Mono",
    "Hasklig",
    "Hasklug Nerd Font",
    "Hasklug Nerd Font Mono",
    "DejaVu Sans Mono",
];

const UI_FONTS: &[&str] = &[
    "Helvetica Neue",
    "Helvetica",
    "Avenir Next",
    "Avenir",
    "Lucida Grande",
    "Gill Sans",
    "Futura",
    "Optima",
    "Verdana",
    "Inter",
    "IBM Plex Sans",
    "Source Sans 3",
    "Roboto",
    "Open Sans",
    "Geist",
    "Noto Sans",
];

const EDITOR_SAMPLE: &str = "def hi(n), do: \"Hi #{n}!\" # 0O 1lI";
const UI_SAMPLE: &str = "Compiled toy_mix in 0.4s: 0 warnings";

/// The UI font's System choice, shown by this name.
const SYSTEM_UI_FONT: &str = "System";

/// The page Settings shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsPage {
    #[default]
    General,
    Editor,
    Vim,
    Servers,
    Assistant,
    Shortcuts,
}

impl SettingsPage {
    pub const ALL: [Self; 6] = [
        Self::General,
        Self::Editor,
        Self::Vim,
        Self::Servers,
        Self::Assistant,
        Self::Shortcuts,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Editor => "Editor",
            Self::Vim => "Vim",
            Self::Servers => "Language Servers",
            Self::Assistant => "Assistant",
            Self::Shortcuts => "Keyboard Shortcuts",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Editor => "editor",
            Self::Vim => "vim",
            Self::Servers => "servers",
            Self::Assistant => "assistant",
            Self::Shortcuts => "shortcuts",
        }
    }

    /// The automation region of the page's button in the list.
    fn region(self) -> &'static str {
        match self {
            Self::General => "settings_page_general",
            Self::Editor => "settings_page_editor",
            Self::Vim => "settings_page_vim",
            Self::Servers => "settings_page_servers",
            Self::Assistant => "settings_page_assistant",
            Self::Shortcuts => "settings_page_shortcuts",
        }
    }
}

impl Workspace {
    pub fn open_settings(&mut self, page: Option<SettingsPage>, cx: &mut Context<Self>) {
        if !self.settings_open {
            self.settings_open = true;
            self.settings_focus_pending = true;
        }
        if let Some(page) = page {
            self.settings_page = page;
        }
        cx.notify();
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.settings_focus_pending = false;
        if let Some(previous) = self.settings_previous.take() {
            window.focus(&previous, cx);
        }
        cx.notify();
    }

    fn show_settings_page(
        &mut self,
        page: SettingsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_page = page;
        match (page, self.settings_shortcuts.clone()) {
            (SettingsPage::Shortcuts, Some(list)) => list.update(cx, |l, cx| l.focus(window, cx)),
            _ => window.focus(&self.settings_focus, cx),
        }
        cx.notify();
    }
}

/// The dialog, drawn over the whole window while Settings is open.
pub fn dialog(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    if ws.settings_focus_pending {
        ws.settings_focus_pending = false;
        ws.settings_previous = window.focused(cx);
        window.focus(&ws.settings_focus, cx);
    }
    let page = ws.settings_page;
    let rows = match page {
        SettingsPage::General => general_rows(ws, cx),
        SettingsPage::Editor => editor_rows(ws, cx),
        SettingsPage::Vim => vim_rows(ws, cx),
        SettingsPage::Servers => crate::servers_view::server_rows(ws, cx),
        SettingsPage::Assistant => assistant_rows(ws, cx),
        SettingsPage::Shortcuts => Vec::new(),
    };
    let warnings = warnings(ws, cx);
    let content = if page == SettingsPage::Shortcuts {
        div()
            .flex_1()
            .min_h_0()
            .children(ws.settings_shortcuts.clone())
            .into_any_element()
    } else {
        div()
            .id("settings-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .children(warnings)
            .child(div().flex().flex_col().children(rows))
            .into_any_element()
    };
    let mut nav = Vec::new();
    for page in SettingsPage::ALL {
        nav.push(nav_button(ws, page, cx));
    }
    let theme = cx.theme().clone();
    ws.region("settings")
        .id("settings-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(48.))
        .bg(theme.overlay)
        .capture_key_down(cx.listener(|ws, event: &gpui::KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                ws.close_settings(window, cx);
            }
        }))
        .on_click(cx.listener(|ws, _, window, cx| ws.close_settings(window, cx)))
        .child(
            div()
                .id("settings-dialog")
                .track_focus(&ws.settings_focus)
                .w(px(780.))
                .h(relative(0.82))
                .flex()
                .overflow_hidden()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_color(theme.foreground)
                .text_sm()
                .shadow_lg()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(190.))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .px_2()
                        .py_3()
                        .bg(theme.sidebar)
                        .border_r_1()
                        .border_color(theme.border)
                        .children(nav),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px_5()
                        .pt_3()
                        .pb_4()
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(page.title()),
                                )
                                .child(
                                    ws.region("settings_done").child(
                                        Button::new("settings-done")
                                            .label("Done")
                                            .small()
                                            .primary()
                                            .on_click(cx.listener(|ws, _, window, cx| {
                                                ws.close_settings(window, cx)
                                            })),
                                    ),
                                ),
                        )
                        .child(content),
                ),
        )
        .into_any_element()
}

fn nav_button(ws: &Workspace, page: SettingsPage, cx: &mut Context<Workspace>) -> AnyElement {
    let theme = cx.theme();
    let active = ws.settings_page == page;
    let hover = theme.sidebar_accent.opacity(0.5);
    let button = ws
        .region(page.region())
        .id(page.region())
        .h_7()
        .px_2p5()
        .flex()
        .items_center()
        .rounded_md()
        .cursor_pointer();
    let button = if active {
        button
            .bg(theme.sidebar_accent)
            .text_color(theme.sidebar_accent_foreground)
            .font_weight(FontWeight::MEDIUM)
    } else {
        button
            .text_color(theme.sidebar_foreground)
            .hover(move |s| s.bg(hover))
    };
    button
        .child(page.title())
        .on_click(cx.listener(move |ws, _, window, cx| ws.show_settings_page(page, window, cx)))
        .into_any_element()
}

/// Problems reading or writing settings.json, shown on every page.
fn warnings(ws: &Workspace, cx: &App) -> Option<Div> {
    let warnings = cx.global::<Prefs>().warnings.clone();
    if warnings.is_empty() {
        return None;
    }
    let theme = cx.theme();
    Some(
        ws.region("settings_warnings")
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme.warning.opacity(0.15))
            .border_1()
            .border_color(theme.warning)
            .children(warnings.into_iter().map(|w| div().child(w))),
    )
}

fn general_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    Prefs::request_fonts(cx);
    let prefs = Prefs::get(cx).clone();
    let fonts = cx.global::<Prefs>().fonts.clone();
    vec![
        ws.region("settings_theme").child(row(
            "Theme",
            Some("System follows macOS between light and dark."),
            mode_buttons(&prefs),
            cx,
        )),
        row(
            "Light theme",
            None,
            theme_menu("theme-light", "theme.light", &prefs.theme.light, false, cx),
            cx,
        ),
        row(
            "Dark theme",
            None,
            theme_menu("theme-dark", "theme.dark", &prefs.theme.dark, true, cx),
            cx,
        ),
        font_row(
            "Interface font",
            "Menus, panels, tabs and messages.",
            font_menu(
                "ui-font",
                "ui.font_family",
                &ui_font_label(&prefs.ui.font_family),
                ui_font_choices(fonts.as_deref()),
            ),
            &prefs.ui.font_family,
            UI_SAMPLE,
            cx,
        ),
        row(
            "Interface size",
            None,
            stepper("ui-size", "ui.font_size", prefs.ui.font_size, UI_FONT_SIZES),
            cx,
        ),
        row(
            "Settings file",
            Some("Settings this window doesn't show, and your own themes, go in settings.json."),
            open_file_button(),
            cx,
        ),
    ]
}

fn editor_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    Prefs::request_fonts(cx);
    let prefs = Prefs::get(cx).clone();
    let fonts = cx.global::<Prefs>().fonts.clone();
    vec![
        ws.region("settings_editor_font").child(font_row(
            "Font",
            "Code in the editor.",
            font_menu(
                "editor-font",
                "editor.font_family",
                &prefs.editor.font_family,
                mono_font_choices(fonts.as_deref(), &prefs.editor.font_family),
            ),
            &prefs.editor.font_family,
            EDITOR_SAMPLE,
            cx,
        )),
        row(
            "Font size",
            None,
            stepper(
                "editor-size",
                "editor.font_size",
                prefs.editor.font_size,
                EDITOR_FONT_SIZES,
            ),
            cx,
        ),
        row("Tab size", None, tab_buttons(&prefs), cx),
        ws.region("settings_insert_spaces").child(row(
            "Tab key",
            Some("Off, Tab and indenting insert a tab character, shown Tab size wide."),
            switch(
                "insert-spaces",
                "editor.insert_spaces",
                "Insert spaces",
                prefs.editor.insert_spaces,
            ),
            cx,
        )),
        row(
            "Wrapping",
            None,
            switch(
                "soft-wrap",
                "editor.soft_wrap",
                "Wrap long lines",
                prefs.editor.soft_wrap,
            ),
            cx,
        ),
        row(
            "Line numbers",
            None,
            switch(
                "line-numbers",
                "editor.line_numbers",
                "Show line numbers",
                prefs.editor.line_numbers,
            ),
            cx,
        ),
        row(
            "Whitespace",
            None,
            switch(
                "show-whitespace",
                "editor.show_whitespace",
                "Show spaces and tabs",
                prefs.editor.show_whitespace,
            ),
            cx,
        ),
    ]
}

fn vim_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    let prefs = Prefs::get(cx).clone();
    vec![
        ws.region("settings_vim").child(row(
            "Keys",
            Some("Esc goes to Normal mode. Keyboard Shortcuts lists every vim key."),
            switch(
                "vim-enabled",
                "vim.enabled",
                "Vim keys in the editor",
                prefs.vim.enabled,
            ),
            cx,
        )),
        row(
            "Clipboard",
            Some(
                "When off, yank and put keep to vim's registers, and \"+ still reaches the clipboard.",
            ),
            switch(
                "vim-clipboard",
                "vim.system_clipboard",
                "Yank and put use the macOS clipboard",
                prefs.vim.system_clipboard,
            ),
            cx,
        ),
    ]
}

fn assistant_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    let chosen = Prefs::get(cx).assistant.engine;
    let choice = |id: &'static str, engine: Engine| {
        Button::new(id)
            .label(engine.name())
            .xsmall()
            .outline()
            .selected(chosen == engine)
            .on_click(move |_, _, cx| set("assistant.engine", json!(engine), cx))
    };
    let engines = div()
        .flex()
        .gap_1()
        .child(choice("engine-claude", Engine::Claude))
        .child(choice("engine-codex", Engine::Codex))
        .child(choice("engine-local", Engine::Local));
    let install = |id: &'static str, engine: Engine| {
        Button::new(id)
            .label("How to install it")
            .xsmall()
            .outline()
            .on_click(move |_, _, cx| cx.open_url(install_page(engine)))
    };
    let mut rows = vec![ws.region("settings_engine").child(row(
        "Runs on",
        Some("What works behind the assistant. A chat keeps the one it began with."),
        engines,
        cx,
    ))];
    if chosen == Engine::Local {
        rows.extend(local_rows(ws, cx));
        return rows;
    }
    rows.push(match (chosen, installed(chosen)) {
        (engine, false) => row(
            engine.name(),
            Some("It is not on this Mac yet."),
            install("engine-install", engine),
            cx,
        ),
        (Engine::Claude, true) => row(
            "Claude account",
            Some("Uses the account that Claude Code is signed in to. To change it, run claude in a terminal."),
            div(),
            cx,
        ),
        (Engine::Local, true) => unreachable!("it has its own rows"),
        (Engine::Codex, true) => {
            let assistant = ws.assistant.clone();
            let button = |id: &'static str, label: &'static str| {
                Button::new(id).label(label).xsmall().outline()
            };
            let act = |button: Button, act: fn(&mut Assistant, &mut Context<Assistant>)| {
                let assistant = assistant.clone();
                button.on_click(move |_, _, cx| assistant.update(cx, act))
            };
            let continues = || {
                act(button("chatgpt-in", "Continue with ChatGPT"), |a, cx| {
                    a.sign_in(false, cx)
                })
            };
            let (saved, sign_in) = assistant.read(cx).chatgpt();
            let mut buttons = Vec::new();
            let about = match sign_in {
                SignIn::Waiting => {
                    buttons.push(act(button("chatgpt-cancel", "Cancel"), |a, cx| {
                        a.cancel_sign_in(cx)
                    }));
                    "Sign in on the page that opened in your browser.".to_string()
                }
                SignIn::Leaving => "Signing out…".into(),
                said if saved.signed_in => {
                    buttons.push(
                        button("chatgpt-usage", "Manage usage")
                            .on_click(|_, _, cx| cx.open_url(chatgpt::USAGE)),
                    );
                    buttons.push(act(button("chatgpt-out", "Sign out"), |a, cx| a.sign_out(cx)));
                    match (said, &saved.email) {
                        (SignIn::Said(why), _) => why.clone(),
                        (_, Some(email)) => format!("Using the ChatGPT plan of {email}."),
                        (_, None) => "Using your ChatGPT plan.".into(),
                    }
                }
                said => {
                    buttons.push(continues());
                    if saved.known {
                        buttons.push(act(
                            button("chatgpt-another", "Use another account"),
                            |a, cx| a.sign_in(true, cx),
                        ));
                    }
                    match said {
                        SignIn::Said(why) => why.clone(),
                        _ => "Codex works here with your ChatGPT plan, so you need no API key. You \
                              can see and limit what it uses in ChatGPT's settings."
                            .into(),
                    }
                }
            };
            ws.region("settings_codex_account").child(hint_row(
                "ChatGPT plan",
                Some(about.into()),
                div().flex().gap_1().children(buttons),
                cx,
            ))
        }
    });
    rows
}

fn local_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    let assistant = ws.assistant.clone();
    let panel = assistant.read(cx);
    let about = match panel.local_models() {
        None => "Looking for a server…".to_string(),
        Some([]) => "No server with a model was found. Start Ollama, LM Studio's server or \
                     llama-server, then look again."
            .into(),
        Some([one]) => format!("Found {}.", one.name),
        Some(models) => format!(
            "Found {} models. The menu under the message box chooses one.",
            models.len()
        ),
    };
    let address = Input::new(&panel.address).small();
    vec![
        ws.region("settings_local_address").child(row(
            "Server address",
            Some(
                "Leave it empty to find Ollama, LM Studio, llama.cpp, vLLM or Jan on this Mac. \
                 Another server needs OpenAI's chat API, such as http://localhost:1234.",
            ),
            div().w(px(260.)).child(address),
            cx,
        )),
        ws.region("settings_local_models").child(hint_row(
            "Models",
            Some(about.into()),
            div()
                .flex()
                .gap_1()
                .child(
                    Button::new("local-again")
                        .label("Look again")
                        .xsmall()
                        .outline()
                        .on_click(move |_, _, cx| assistant.update(cx, |a, cx| a.look_again(cx))),
                )
                .child(
                    Button::new("local-install")
                        .label("How to get one")
                        .xsmall()
                        .outline()
                        .on_click(|_, _, cx| cx.open_url(install_page(Engine::Local))),
                ),
            cx,
        )),
    ]
}

/// "Open settings.json" for the keys the view does not show and for user themes.
fn open_file_button() -> Button {
    Button::new("settings-open-file")
        .label("Open settings.json")
        .xsmall()
        .outline()
        .on_click(|_, _, cx| {
            let path = cx.global::<Prefs>().path.clone();
            if !path.exists() {
                let prefs = Prefs::get(cx).clone();
                let _ = beamarium_servers::settings::write_sections(&path, prefs.sections());
            }
            cx.open_with_system(&path);
        })
}

pub fn set(name: &'static str, value: serde_json::Value, cx: &mut App) {
    if let Err(e) = Prefs::set(name, value, cx) {
        eprintln!("beamarium: settings: {e}");
        cx.global_mut::<Prefs>().warnings.push(e);
        cx.refresh_windows();
    }
}

/// One setting: its name on the left, the control on the right with a hint under it.
pub fn row(
    label: &'static str,
    hint: Option<&'static str>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    hint_row(label, hint.map(SharedString::from), control, cx)
}

pub fn hint_row(
    label: &'static str,
    hint: Option<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .gap_4()
        .py_2p5()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .w(px(130.))
                .flex_shrink_0()
                .pt_0p5()
                .text_right()
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .gap_1p5()
                .child(control)
                .children(hint.map(|hint| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hint)
                })),
        )
}

fn mode_buttons(prefs: &Preferences) -> Div {
    let choice = |id: &'static str, label: &'static str, mode: ThemeMode| {
        Button::new(id)
            .label(label)
            .xsmall()
            .outline()
            .selected(prefs.theme.mode == mode)
            .on_click(move |_, _, cx| set("theme.mode", json!(mode), cx))
    };
    div()
        .flex()
        .gap_1()
        .child(choice("theme-system", "System", ThemeMode::System))
        .child(choice("theme-light-mode", "Light", ThemeMode::Light))
        .child(choice("theme-dark-mode", "Dark", ThemeMode::Dark))
}

fn tab_buttons(prefs: &Preferences) -> Div {
    div().flex().gap_1().children([2usize, 4, 8].map(|n| {
        Button::new(ElementId::Name(format!("tab-size-{n}").into()))
            .label(n.to_string())
            .xsmall()
            .outline()
            .selected(prefs.editor.tab_size == n)
            .on_click(move |_, _, cx| set("editor.tab_size", json!(n), cx))
    }))
}

fn theme_menu(
    id: &'static str,
    name: &'static str,
    current: &str,
    dark: bool,
    cx: &App,
) -> impl IntoElement {
    let names = Prefs::theme_names(dark, cx);
    let current = SharedString::from(current.to_owned());
    menu_button(id, current.clone(), move |menu| {
        names.iter().fold(menu, |menu, theme| {
            let value = theme.to_string();
            menu.item(
                PopupMenuItem::new(theme.clone())
                    .checked(*theme == current)
                    .on_click(move |_, _, cx| set(name, json!(value), cx)),
            )
        })
    })
}

/// A font menu's entries: the common families this Mac has as (label, value) pairs, then
/// every other installed family.
struct FontChoices {
    common: Vec<(String, String)>,
    other: Vec<String>,
}

fn font_menu(
    id: &'static str,
    name: &'static str,
    current: &str,
    choices: FontChoices,
) -> impl IntoElement {
    let current = SharedString::from(current.to_owned());
    menu_button(id, current.clone(), move |menu| {
        let item = |label: &String, value: &String| {
            let value = value.clone();
            PopupMenuItem::new(label.clone())
                .checked(label.as_str() == current.as_ref())
                .on_click(move |_, _, cx| set(name, json!(value), cx))
        };
        let mut menu = choices
            .common
            .iter()
            .fold(menu, |menu, (label, value)| menu.item(item(label, value)));
        if !choices.other.is_empty() {
            menu = menu.separator().label("Other installed fonts");
        }
        choices
            .other
            .iter()
            .fold(menu, |menu, family| menu.item(item(family, family)))
    })
}

/// A font setting: the menu and a sample line set in the font.
fn font_row(
    label: &'static str,
    hint: &'static str,
    menu: impl IntoElement,
    family: &str,
    sample: &'static str,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let shown = platform_family(family).to_owned();
    let control = div()
        .w_full()
        .flex()
        .flex_col()
        .items_start()
        .gap_1p5()
        .child(menu)
        .child(
            div()
                .max_w_full()
                .px_2()
                .py_1()
                .rounded_sm()
                .bg(theme.secondary)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(shown)
                .child(sample),
        );
    row(label, Some(hint), control, cx)
}

fn menu_button(
    id: &'static str,
    label: SharedString,
    items: impl Fn(gpui_component::menu::PopupMenu) -> gpui_component::menu::PopupMenu + 'static,
) -> impl IntoElement {
    Button::new(id)
        .label(label)
        .xsmall()
        .outline()
        .dropdown_menu(move |menu, _: &mut Window, _| {
            items(menu.scrollable(true).max_h(gpui::px(320.)))
        })
}

fn stepper(
    id: &'static str,
    name: &'static str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
) -> Div {
    let down = (value - 1.0).max(*range.start());
    let up = (value + 1.0).min(*range.end());
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            Button::new(ElementId::Name(format!("{id}-down").into()))
                .label("−")
                .xsmall()
                .outline()
                .on_click(move |_, _, cx| set(name, json!(down), cx)),
        )
        .child(div().w_10().text_center().child(format!("{value}")))
        .child(
            Button::new(ElementId::Name(format!("{id}-up").into()))
                .label("+")
                .xsmall()
                .outline()
                .on_click(move |_, _, cx| set(name, json!(up), cx)),
        )
}

fn switch(id: &'static str, name: &'static str, label: &'static str, on: bool) -> Switch {
    Switch::new(id)
        .checked(on)
        .label(label)
        .small()
        .on_click(move |checked, _, cx| set(name, json!(*checked), cx))
}

fn ui_font_label(family: &str) -> String {
    if platform_family(family) == platform_family(".SystemUIFont") {
        SYSTEM_UI_FONT.into()
    } else {
        family.into()
    }
}

/// The interface font menu: System, the common families, then the rest.
fn ui_font_choices(installed: Option<&Vec<String>>) -> FontChoices {
    let mut common = vec![(SYSTEM_UI_FONT.to_owned(), ".AppleSystemUIFont".to_owned())];
    let Some(installed) = installed else {
        return FontChoices {
            common,
            other: Vec::new(),
        };
    };
    common.extend(
        UI_FONTS
            .iter()
            .filter(|f| installed.iter().any(|i| i == *f))
            .map(|f| (f.to_string(), f.to_string())),
    );
    let other = others(installed, |f| UI_FONTS.contains(&f));
    FontChoices { common, other }
}

/// The editor font menu: the known monospaced families that are installed, any other
/// installed family named as monospaced, the current one, then every other family.
fn mono_font_choices(installed: Option<&Vec<String>>, current: &str) -> FontChoices {
    let mut names: Vec<String> = match installed {
        Some(installed) => {
            let mut names: Vec<String> = MONO_FONTS
                .iter()
                .filter(|f| installed.iter().any(|i| i == *f))
                .map(|f| f.to_string())
                .collect();
            for family in installed {
                if named_mono(family) && !family.starts_with('.') && !names.contains(family) {
                    names.push(family.clone());
                }
            }
            names
        }
        None => vec!["Menlo".into()],
    };
    if !names.iter().any(|n| n == current) {
        names.insert(0, current.to_owned());
    }
    let other = installed
        .map(|installed| others(installed, |f| f == current || names.iter().any(|n| n == f)))
        .unwrap_or_default();
    FontChoices {
        common: names.into_iter().map(|n| (n.clone(), n)).collect(),
        other,
    }
}

fn named_mono(family: &str) -> bool {
    let lower = family.to_lowercase();
    lower.contains("mono") || lower.contains(" code") || lower.contains("nerd font")
}

/// Installed families, sorted, without the hidden system ones and those `listed` names.
fn others(installed: &[String], listed: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = installed
        .iter()
        .filter(|f| !f.starts_with('.') && !listed(f))
        .cloned()
        .collect();
    out.sort_by_key(|f| f.to_lowercase());
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> Vec<String> {
        [
            "Zapfino",
            ".SF NS",
            "Menlo",
            "Avenir",
            "Hack Nerd Font",
            "Arial",
            "Fira Code",
        ]
        .map(String::from)
        .to_vec()
    }

    #[test]
    fn editor_menu_lists_code_fonts_then_every_other_family() {
        let choices = mono_font_choices(Some(&installed()), "Menlo");
        let common: Vec<_> = choices.common.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(common, ["Menlo", "Fira Code", "Hack Nerd Font"]);
        assert_eq!(choices.other, ["Arial", "Avenir", "Zapfino"]);
    }

    #[test]
    fn editor_menu_keeps_a_font_set_in_the_file() {
        let choices = mono_font_choices(Some(&installed()), "Arial");
        assert_eq!(choices.common[0].0, "Arial");
        assert!(!choices.other.contains(&"Arial".to_string()));
    }

    #[test]
    fn interface_menu_starts_with_system() {
        let choices = ui_font_choices(Some(&installed()));
        let common: Vec<_> = choices.common.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(common, ["System", "Avenir"]);
        assert_eq!(
            choices.other,
            ["Arial", "Fira Code", "Hack Nerd Font", "Menlo", "Zapfino"]
        );
    }
}
