//! The process list: the top processes by the chosen key, each row clickable.

use beamarium_app::core_client::ProcSort;
use gpui::{
    Context, ElementId, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Selectable as _, Sizable as _};

use super::{RuntimePanel, bytes, region};

const SORTS: [(ProcSort, &str, &str); 3] = [
    (ProcSort::Memory, "memory", "Memory"),
    (ProcSort::Mailbox, "mailbox", "Mailbox"),
    (ProcSort::Reductions, "reductions", "Reductions"),
];

pub fn sort_key(sort: ProcSort) -> &'static str {
    SORTS.iter().find(|(s, ..)| *s == sort).map_or("", |s| s.1)
}

pub fn list(panel: &RuntimePanel, cx: &mut Context<RuntimePanel>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let model = &panel.model;
    let sorts = SORTS.map(|(sort, key, label)| {
        region(&panel.regions, format!("runtime_sort_{key}")).child(
            Button::new(ElementId::Name(format!("runtime-sort-{key}").into()))
                .label(label)
                .xsmall()
                .ghost()
                .selected(model.sort == sort)
                .on_click(cx.listener(move |panel, _, _, cx| panel.set_sort(sort, cx))),
        )
    });
    let heading = match &model.list {
        None => "Loading processes".to_string(),
        Some(list) if list.error.is_some() => "Processes unavailable".to_string(),
        Some(list) => format!(
            "Top {} of {} processes by {}",
            list.rows.len(),
            list.total,
            sort_key(list.sort)
        ),
    };
    let error = model
        .list
        .as_ref()
        .and_then(|l| l.error.clone())
        .map(|e| div().text_xs().text_color(theme.danger).child(e));
    let sort = model.sort;
    let rows = model.list.iter().flat_map(|l| l.rows.iter()).map(|row| {
        let value = match sort {
            ProcSort::Memory => bytes(row.memory),
            ProcSort::Mailbox => row.mailbox.to_string(),
            ProcSort::Reductions => row.reductions.to_string(),
        };
        let selected = model.selected.as_ref() == Some(&row.pid);
        let pid = row.pid.clone();
        region(&panel.regions, format!("runtime_row_{}", row.pid)).child(
            div()
                .id(ElementId::Name(format!("proc-{}", row.pid).into()))
                .flex()
                .gap_2()
                .px_1()
                .rounded_sm()
                .when_selected(selected, theme.list_active)
                .hover(|d| d.bg(theme.list_hover))
                .child(div().flex_1().min_w_0().truncate().child(row.name.clone()))
                .child(div().text_color(theme.muted_foreground).child(value))
                .on_click(cx.listener(move |panel, _, _, cx| panel.select(pid.clone(), cx))),
        )
    });

    // About five rows stay in view however tall the detail below is.
    div()
        .flex_1()
        .min_h(px(150.))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    region(&panel.regions, "runtime_list_heading".into())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(heading),
                )
                .child(
                    region(&panel.regions, "runtime_refresh".into()).child(
                        Button::new("runtime-refresh")
                            .label("Refresh")
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(|panel, _, _, cx| panel.refresh(cx))),
                    ),
                ),
        )
        .child(div().flex().children(sorts))
        .children(error)
        .child(
            div()
                .id("runtime-procs")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .text_xs()
                .children(rows),
        )
}

trait WhenSelected {
    fn when_selected(self, selected: bool, color: gpui::Hsla) -> Self;
}

impl WhenSelected for gpui::Stateful<gpui::Div> {
    fn when_selected(self, selected: bool, color: gpui::Hsla) -> Self {
        if selected { self.bg(color) } else { self }
    }
}
