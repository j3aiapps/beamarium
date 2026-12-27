//! The servers' status items, the first-download prompt, and the Servers section of Settings.

use beamarium_app::servers::{Button as ItemButton, SettingsRow};
use beamarium_servers::settings::SourceSetting;
use beamarium_servers::{Channel, ServerKind};
use gpui::{
    Context, Div, ElementId, ParentElement as _, PathPromptOptions, SharedString, Styled as _, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _};

use crate::Workspace;
use crate::settings_view::SettingsPage;

impl Workspace {
    /// Presses a status item, prompt, or Settings button, the same way for a click and for
    /// the automation socket.
    pub fn press(&mut self, kind: ServerKind, button: ItemButton, cx: &mut Context<Self>) {
        match button {
            ItemButton::UseMyOwn => {
                self.servers.press(kind, button);
                self.open_settings(Some(SettingsPage::Servers), cx);
            }
            ItemButton::ChooseBinary => {
                self.open_settings(Some(SettingsPage::Servers), cx);
                let answer = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(format!("Use as {}", kind.name()).into()),
                });
                let servers = self.servers.clone();
                cx.spawn(async move |_, _| {
                    if let Ok(Ok(Some(paths))) = answer.await
                        && let Some(path) = paths.into_iter().next()
                    {
                        servers.set_source(kind, SourceSetting::Path(Some(path)));
                    }
                })
                .detach();
            }
            ItemButton::Restart => self.restart_clients(kind),
            ItemButton::ViewLog => self.log_open = Some(kind),
            ItemButton::RestartToUpdate => {
                self.servers.press(kind, button);
                self.restart_clients(kind);
            }
            _ => self.servers.press(kind, button),
        }
        cx.notify();
    }

    pub fn prompt(&self) -> Option<(ServerKind, String)> {
        self.servers
            .items()
            .into_iter()
            .find_map(|item| Some((item.kind, item.prompt()?)))
    }
}

fn press_button(kind: ServerKind, button: ItemButton, cx: &mut Context<Workspace>) -> Button {
    Button::new(ElementId::Name(
        format!("{}-{}", kind.key(), button.key()).into(),
    ))
    .label(button.label())
    .xsmall()
    .on_click(cx.listener(move |ws, _, _, cx| ws.press(kind, button, cx)))
}

/// One status-bar item per server the workspace needs.
pub fn status_items(
    items: Vec<(ServerKind, String, &'static [ItemButton])>,
    cx: &mut Context<Workspace>,
) -> Vec<Div> {
    items
        .into_iter()
        .map(|(kind, text, buttons)| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .pl_2()
                .border_l_1()
                .border_color(cx.theme().border)
                .child(text)
                .children(buttons.iter().map(|b| press_button(kind, *b, cx).outline()))
        })
        .collect()
}

/// The stopped server's reason and log tail, in the editor area.
pub fn log_panel(kind: ServerKind, lines: Vec<String>, cx: &mut Context<Workspace>) -> Div {
    let theme = cx.theme();
    div()
        .size_full()
        .p_4()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child(format!("{} log", kind.name()))
                .child(
                    Button::new("log-close")
                        .label("Close")
                        .xsmall()
                        .outline()
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.log_open = None;
                            cx.notify();
                        })),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .text_color(theme.muted_foreground)
                .children(lines.into_iter().map(|line| div().child(line))),
        )
}

pub fn prompt_banner(kind: ServerKind, text: String, cx: &mut Context<Workspace>) -> Div {
    let theme = cx.theme();
    div()
        .m_2()
        .p_2()
        .flex()
        .flex_col()
        .gap_2()
        .border_1()
        .border_color(theme.border)
        .rounded_md()
        .bg(theme.secondary)
        .text_sm()
        .child(text)
        .child(
            div()
                .flex()
                .gap_2()
                .child(press_button(kind, ItemButton::Download, cx).primary())
                .child(press_button(kind, ItemButton::UseMyOwn, cx).outline()),
        )
}

/// The Language Servers page of Settings: one row per server.
pub fn server_rows(ws: &Workspace, cx: &mut Context<Workspace>) -> Vec<Div> {
    ws.servers
        .settings_rows()
        .into_iter()
        .map(|row| {
            let (region, choose) = match row.kind {
                ServerKind::Expert => ("settings_expert", "choose_expert"),
                ServerKind::Elp => ("settings_elp", "choose_elp"),
            };
            let controls = div()
                .w_full()
                .flex()
                .flex_col()
                .items_start()
                .gap_1p5()
                .child(source_buttons(&row, cx))
                .children(path_row(ws, choose, &row, cx))
                .children(channel_buttons(&row, cx))
                .child(press_button(row.kind, ItemButton::CheckNow, cx).outline());
            ws.region(region).child(crate::settings_view::hint_row(
                row.kind.name(),
                Some(row.in_use_text().into()),
                controls,
                cx,
            ))
        })
        .collect()
}

fn source_buttons(row: &SettingsRow, cx: &mut Context<Workspace>) -> Div {
    let kind = row.kind;
    let current = row.source.clone();
    let pinned = row.version().cloned().map(SourceSetting::Pinned);
    let path = match &current {
        Some(SourceSetting::Path(p)) => SourceSetting::Path(p.clone()),
        _ => SourceSetting::Path(None),
    };
    let choice = |label: &'static str, key: &str, target: Option<SourceSetting>, selected: bool| {
        Button::new(ElementId::Name(
            format!("{}-source-{key}", kind.key()).into(),
        ))
        .label(label)
        .xsmall()
        .outline()
        .selected(selected)
        .disabled(target.is_none())
        .on_click(cx.listener(move |ws, _, _, cx| {
            if let Some(target) = target.clone() {
                ws.servers.set_source(kind, target);
                cx.notify();
            }
        }))
    };
    div()
        .flex()
        .flex_wrap()
        .gap_1()
        .items_center()
        .child("Source")
        .child(choice(
            "Managed",
            "managed",
            Some(SourceSetting::Managed),
            current == Some(SourceSetting::Managed),
        ))
        .child(choice(
            "Pinned",
            "pinned",
            match &current {
                Some(pin @ SourceSetting::Pinned(_)) => Some(pin.clone()),
                _ => pinned,
            },
            matches!(current, Some(SourceSetting::Pinned(_))),
        ))
        .child(choice(
            "Path",
            "path",
            Some(path),
            matches!(current, Some(SourceSetting::Path(_))),
        ))
        .children(match &current {
            Some(SourceSetting::Pinned(v)) => Some(div().child(format!("at {v}"))),
            _ => None,
        })
}

/// The path picker, shown while the source is `path:`. A long path loses its middle, so the
/// button stays inside the card.
fn path_row(
    ws: &Workspace,
    choose: &'static str,
    row: &SettingsRow,
    cx: &mut Context<Workspace>,
) -> Option<Div> {
    let Some(SourceSetting::Path(path)) = &row.source else {
        return None;
    };
    let shown: SharedString = match path {
        Some(p) => p.display().to_string().into(),
        None => "No binary chosen".into(),
    };
    Some(
        div()
            .w_full()
            .flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .child(shown),
            )
            .child(
                ws.region(choose)
                    .flex_shrink_0()
                    .child(press_button(row.kind, ItemButton::ChooseBinary, cx).outline()),
            ),
    )
}

fn channel_buttons(row: &SettingsRow, cx: &mut Context<Workspace>) -> Option<Div> {
    if !row.kind.has_nightly() {
        return None;
    }
    let kind = row.kind;
    let button = |label: &'static str, channel: Channel| {
        Button::new(ElementId::Name(
            format!("{}-channel-{label}", kind.key()).into(),
        ))
        .label(label)
        .xsmall()
        .outline()
        .selected(row.channel == channel)
        .on_click(cx.listener(move |ws, _, _, cx| {
            ws.servers.set_channel(kind, channel);
            cx.notify();
        }))
    };
    Some(
        div()
            .flex()
            .gap_1()
            .items_center()
            .child("Channel")
            .child(button("Stable", Channel::Stable))
            .child(button("Nightly", Channel::Nightly)),
    )
}
