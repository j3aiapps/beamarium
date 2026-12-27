//! One process in detail: what can be done to it, its counters, links, and rendered state.

use beamarium_protocol::ProcAction;
use gpui::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _};

use super::{Detail, Regions, Runtime, RuntimePanel, bytes, region};

pub fn key(action: ProcAction) -> &'static str {
    match action {
        ProcAction::Kill => "kill",
        ProcAction::Gc => "gc",
        ProcAction::Suspend => "suspend",
        ProcAction::Resume => "resume",
        ProcAction::Restart => "restart",
    }
}

fn label(action: ProcAction) -> &'static str {
    match action {
        ProcAction::Kill => "Kill",
        ProcAction::Gc => "Collect garbage",
        ProcAction::Suspend => "Suspend",
        ProcAction::Resume => "Resume",
        ProcAction::Restart => "Restart",
    }
}

fn tip(action: ProcAction) -> &'static str {
    match action {
        ProcAction::Kill => "End the process with an untrappable kill signal",
        ProcAction::Gc => "Run a garbage collection in the process now",
        ProcAction::Suspend => "Stop the process handling calls and messages until resumed",
        ProcAction::Resume => "Let the process handle calls and messages again",
        ProcAction::Restart => "Ask its supervisor to stop it and start it again",
    }
}

/// The action buttons, the kill confirmation, and what the last action did.
fn actions(
    model: &Runtime,
    regions: &Regions,
    cx: &mut Context<RuntimePanel>,
) -> Option<gpui::Div> {
    let info = model.detail.as_ref()?.info.as_ref()?;
    let theme = cx.theme();
    let (danger, muted) = (theme.danger, theme.muted_foreground);
    let busy = model.acting.is_some();
    let buttons: Vec<_> = info
        .actions
        .iter()
        .map(|&action| {
            region(regions, format!("runtime_act_{}", key(action))).child(
                Button::new(ElementId::Name(
                    format!("runtime-act-{}", key(action)).into(),
                ))
                .label(label(action))
                .tooltip(tip(action))
                .xsmall()
                .outline()
                .disabled(busy)
                .on_click(cx.listener(move |panel, _, _, cx| panel.act(action, cx))),
            )
        })
        .collect();
    let armed = model.arming.as_ref() == Some(&info.pid);
    let confirm = info.confirm.clone().filter(|_| armed).map(|text| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .text_color(danger)
            .child(text)
            .child(
                region(regions, "runtime_act_confirm".into()).child(
                    Button::new("runtime-act-confirm")
                        .label("Kill it")
                        .xsmall()
                        .danger()
                        .on_click(cx.listener(|panel, _, _, cx| panel.act(ProcAction::Kill, cx))),
                ),
            )
            .child(
                Button::new("runtime-act-cancel")
                    .label("Cancel")
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.model.disarm();
                        cx.notify();
                    })),
            )
    });
    let working = model
        .acting
        .as_ref()
        .filter(|(pid, _)| *pid == info.pid)
        .map(|(_, action)| {
            div()
                .text_color(muted)
                .child(format!("{}…", label(*action)))
        });
    Some(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .pb_1()
            .child(div().flex().flex_wrap().gap_1().children(buttons))
            .children(confirm)
            .children(working),
    )
}

/// What the last action on the shown process did, kept after a kill ends it.
fn outcome(detail: &Detail, model: &Runtime, cx: &Context<RuntimePanel>) -> Option<gpui::Div> {
    let theme = cx.theme();
    let o = model.outcome.as_ref().filter(|o| o.pid == detail.pid)?;
    Some(
        div()
            .pb_1()
            .text_color(if o.failed {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .child(o.text.clone()),
    )
}

pub fn view(
    detail: &Detail,
    model: &Runtime,
    regions: &Regions,
    cx: &mut Context<RuntimePanel>,
) -> impl IntoElement + use<> {
    let actions = actions(model, regions, cx);
    let outcome = outcome(detail, model, cx);
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let line = |label: &str, value: String| {
        div()
            .flex()
            .gap_2()
            .child(
                div()
                    .w_20()
                    .flex_shrink_0()
                    .text_color(muted)
                    .child(label.to_string()),
            )
            .child(div().min_w_0().truncate().child(value))
    };
    let body = match &detail.info {
        None => div().text_color(theme.danger).child(
            detail
                .error
                .clone()
                .unwrap_or_else(|| "No detail for this process".into()),
        ),
        Some(info) => div()
            .flex()
            .flex_col()
            .child(div().text_sm().child(format!("{} {}", info.name, info.pid)))
            .children(actions)
            .children(outcome)
            .child(line("Status", info.status.clone()))
            .child(line("Mailbox", info.mailbox.to_string()))
            .child(line("Memory", bytes(info.memory)))
            .child(line("Reductions", info.reductions.to_string()))
            .child(line("Current", info.current.clone()))
            .child(line("Started as", info.initial_call.clone()))
            .child(line("Links", info.links.join(" ")))
            .child(div().pt_1().text_color(muted).child("State"))
            .child(
                div()
                    .p_1()
                    .rounded_sm()
                    .bg(theme.muted)
                    .font_family(theme.mono_font_family.clone())
                    .children(info.state.clone().map(|s| div().child(s)))
                    .children(
                        info.state_note
                            .clone()
                            .map(|n| div().text_color(muted).child(n)),
                    ),
            ),
    };
    div()
        .id("runtime-detail")
        // A fixed share, so the list above keeps its height as the detail changes. In a
        // short pane the detail gives way, and scrolls, before the list does.
        .h_1_2()
        .min_h_0()
        .overflow_y_scroll()
        .border_t_1()
        .border_color(theme.border)
        .pt_1()
        .text_xs()
        .child(body)
}
