//! The Docs panel: the language server's documentation for a name, kept on screen. With
//! Follow on, it shows the name the cursor rests on, so reading docs takes no key.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, div, px, svg,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::TextView;
use gpui_component::tooltip::Tooltip;

use crate::editor::{EditorPane, Place, hover};
use crate::shortcuts::ToggleDocsWindow;

/// How long the cursor rests on a name before Follow shows it.
const REST: Duration = Duration::from_millis(350);
/// The most topics Back remembers.
const HISTORY: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    /// The name the documentation is about.
    pub title: SharedString,
    pub markdown: SharedString,
    /// A page on the web with more about it.
    pub online: SharedString,
}

/// What the panel shows and where Back goes.
pub struct Model {
    pub topic: Option<Topic>,
    back: Vec<Topic>,
    pub follow: bool,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            topic: None,
            back: vec![],
            follow: true,
        }
    }
}

impl Model {
    /// Shows `topic`, remembering the one it replaces. The same topic again changes nothing.
    pub fn show(&mut self, topic: Topic) {
        if self.topic.as_ref() == Some(&topic) {
            return;
        }
        if let Some(was) = self.topic.replace(topic) {
            self.back.push(was);
            if self.back.len() > HISTORY {
                self.back.remove(0);
            }
        }
    }

    pub fn back(&mut self) {
        if let Some(topic) = self.back.pop() {
            self.topic = Some(topic);
        }
    }

    pub fn history(&self) -> usize {
        self.back.len()
    }
}

/// A cursor position: the file, its version and the offset.
type Spot = (std::path::PathBuf, i32, usize);

pub struct DocsPanel {
    pub model: Model,
    editor: WeakEntity<EditorPane>,
    /// Whether the panel is on screen. Follow asks the server only while it is.
    pub visible: bool,
    /// Whether the panel is in a window of its own.
    pub in_window: bool,
    /// Where the cursor was at the last tick, and where the last lookup was made.
    seen: Option<Spot>,
    asked: Option<Spot>,
    /// Why the last lookup the user asked for shows nothing.
    pub notice: Option<SharedString>,
    /// The macro expansion that an answer is due for.
    expanding: Option<u64>,
    lookup: Option<Task<()>>,
    _follow: Task<()>,
}

impl DocsPanel {
    pub fn new(editor: WeakEntity<EditorPane>, cx: &mut Context<Self>) -> Self {
        let _follow = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REST).await;
                if this.update(cx, |panel, cx| panel.tick(cx)).is_err() {
                    return;
                }
            }
        });
        DocsPanel {
            model: Model::default(),
            editor,
            visible: false,
            in_window: false,
            seen: None,
            asked: None,
            notice: None,
            expanding: None,
            lookup: None,
            _follow,
        }
    }

    fn place(&self, cx: &Context<Self>) -> Option<Place> {
        self.editor.upgrade()?.read(cx).cursor_place(cx)
    }

    /// Looks up the name under the cursor once the cursor has rested there for a tick.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if !(self.visible && self.model.follow) {
            self.seen = None;
            return;
        }
        let Some(place) = self.place(cx) else {
            return;
        };
        let spot = Some(place.spot());
        let rested = spot == self.seen;
        self.seen = spot;
        if rested && self.seen != self.asked {
            self.look_up(place, false, cx);
        }
    }

    /// A macro expansion was asked for as request `asked`, or could not be and why.
    pub fn expanding(&mut self, asked: Result<u64, &'static str>, cx: &mut Context<Self>) {
        (self.expanding, self.notice) = match asked {
            Ok(id) => (Some(id), Some("Expanding…".into())),
            Err(why) => (None, Some(why.into())),
        };
        cx.notify();
    }

    /// Shows what the Erlang macro call at `place` becomes, which the language server
    /// works out. A newer request, or a lookup, takes its place.
    pub fn expand_erlang(&mut self, place: Place, cx: &mut Context<Self>) {
        self.expanding = None;
        self.notice = Some("Expanding…".into());
        self.asked = Some(place.spot());
        let editor = self.editor.clone();
        self.lookup = Some(cx.spawn(async move |this, cx| {
            let found =
                crate::editor::expand::at(&editor, &place.path, &place.text, place.offset, cx)
                    .await;
            let _ = this.update(cx, |panel, cx| {
                // On no macro call the server answers with a name and no expansion.
                match found.filter(|found| !found.expansion.trim().is_empty()) {
                    Some(found) => {
                        panel.notice = None;
                        let text = found.expansion.trim();
                        panel
                            .model
                            .show(expansion("erlang", &found.name, text, text));
                    }
                    None => panel.notice = Some("No macro call at the cursor".into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The node answered macro expansion `id`. An answer nothing waits for is dropped.
    pub fn expanded(
        &mut self,
        id: u64,
        name: &str,
        once: &str,
        full: &str,
        error: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.expanding != Some(id) {
            return;
        }
        self.expanding = None;
        // Follow must not look the name up over this answer while the cursor stays.
        self.asked = self.place(cx).map(|place| place.spot());
        match error {
            Some(error) => self.notice = Some(error.to_string().into()),
            None => {
                self.notice = None;
                self.model.show(expansion("elixir", name, once, full));
            }
        }
        cx.notify();
    }

    /// Shows the documentation for the name under the cursor, saying so when there is none.
    pub fn show_at_cursor(&mut self, cx: &mut Context<Self>) {
        match self.place(cx) {
            Some(place) => self.look_up(place, true, cx),
            None => self.notice = Some("Open a file to look a name up.".into()),
        }
        cx.notify();
    }

    /// `asked` is whether the user asked for this lookup. A lookup Follow made that finds
    /// nothing leaves the panel as it is.
    fn look_up(&mut self, place: Place, asked: bool, cx: &mut Context<Self>) {
        self.asked = Some(place.spot());
        let editor = self.editor.clone();
        self.lookup = Some(cx.spawn(async move |this, cx| {
            let text = place.text.to_string();
            let found = hover::at(&editor, &place.path, &place.text, place.offset, cx).await;
            let _ = this.update(cx, |panel, cx| {
                let shown = found
                    .is_some_and(|found| panel.found(&place.path, &text, place.offset, &found));
                if asked && !shown {
                    let title = hover::word_at(&text, place.offset);
                    panel.notice = Some(match title.is_empty() {
                        true => "The cursor is not on a name.".into(),
                        false => format!("No documentation for {title}.").into(),
                    });
                }
                cx.notify();
            });
        }));
    }

    /// Whether the panel is in view and shows what the cursor or the pointer is on.
    pub fn follows(&self) -> bool {
        self.visible && self.model.follow
    }

    /// Shows the documentation the server gave for `offset` of `text` in `path`. False
    /// when it gave none.
    pub fn found(
        &mut self,
        path: &std::path::Path,
        text: &str,
        offset: usize,
        found: &beamarium_lsp::lsp_types::Hover,
    ) -> bool {
        let markdown = hover::markdown(found);
        if markdown.trim().is_empty() {
            return false;
        }
        let markdown = match crate::editor::languages::for_path(path) {
            "text" => markdown,
            language => hover::in_language(&markdown, language),
        };
        let title = hover::ranged(found, text).unwrap_or_else(|| hover::word_at(text, offset));
        self.notice = None;
        self.model.show(Topic {
            online: hover::online(&title, path).into(),
            title: title.into(),
            markdown: markdown.into(),
        });
        true
    }

    pub fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        self.model.follow = !self.model.follow;
        cx.notify();
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.model.back();
        self.notice = None;
        cx.notify();
    }
}

impl Render for DocsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let follow = self.model.follow;
        let history = self.model.history() > 0;
        let icon = |id: &'static str, path: &'static str, tip: &'static str, lit: bool| {
            div()
                .id(id)
                .size(px(22.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .when(lit, |d| d.bg(theme.primary))
                .when(!lit, |d| d.hover(|s| s.bg(theme.secondary)))
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(svg().path(path).size(px(14.)).text_color(match lit {
                    true => theme.primary_foreground,
                    false => theme.muted_foreground,
                }))
        };
        let (window_icon, window_tip) = match self.in_window {
            true => ("icons/dock.svg", "Move the panel back into the main window"),
            false => ("icons/float.svg", "Move the panel to its own window"),
        };
        let bar = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                icon(
                    "docs-back",
                    "icons/back.svg",
                    "Back to the topic before",
                    false,
                )
                .when(!history, |d| d.opacity(0.35).cursor_default())
                .on_click(cx.listener(|panel, _, _, cx| panel.back(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .font_family(theme.mono_font_family.clone())
                    .children(self.model.topic.as_ref().map(|t| t.title.clone())),
            )
            .children(
                self.model
                    .topic
                    .as_ref()
                    .filter(|t| !t.online.is_empty())
                    .map(|topic| {
                        let url = topic.online.clone();
                        icon(
                            "docs-online",
                            "icons/online.svg",
                            "Search the online docs for this name",
                            false,
                        )
                        .on_click(move |_, _, cx| cx.open_url(&url))
                    }),
            )
            .child(
                icon("docs-window", window_icon, window_tip, false).on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(ToggleDocsWindow), cx)
                }),
            )
            .child(
                icon(
                    "docs-follow",
                    "icons/follow.svg",
                    "Follow the cursor: show the name it rests on",
                    follow,
                )
                .on_click(cx.listener(|panel, _, _, cx| panel.toggle_follow(cx))),
            );
        let notice = self.notice.clone().map(|text| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        });
        let body = match &self.model.topic {
            Some(topic) => div()
                .child(TextView::markdown("docs-text", topic.markdown.clone()).selectable(true)),
            None => div()
                .text_color(theme.muted_foreground)
                .child(match follow {
                    true => "Rest the cursor on a name to see its documentation.",
                    false => "Press ⇧⌘D on a name to see its documentation.",
                }),
        };
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .px_2()
            .pb_2()
            .text_sm()
            .child(bar)
            .children(notice)
            .child(
                div()
                    .id("docs-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

/// The topic that shows what a macro call becomes. One code block when a single step
/// expands all of it.
fn expansion(language: &str, name: &str, once: &str, full: &str) -> Topic {
    let code = |text: &str| format!("```{language}\n{text}\n```");
    let markdown = match once == full {
        true => format!("What the call becomes.\n\n{}", code(once)),
        false => format!(
            "**Expanded once**\n\n{}\n\n**Expanded in full**\n\n{}",
            code(once),
            code(full)
        ),
    };
    Topic {
        title: format!("{name} expanded").into(),
        markdown: markdown.into(),
        online: "".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(n: usize) -> Topic {
        Topic {
            title: format!("f{n}").into(),
            markdown: format!("doc {n}").into(),
            online: "".into(),
        }
    }

    #[test]
    fn back_returns_to_the_topic_before_and_the_same_topic_twice_is_one_entry() {
        let mut m = Model::default();
        m.show(topic(1));
        m.show(topic(2));
        m.show(topic(2));
        assert_eq!(m.history(), 1);
        m.back();
        assert_eq!(m.topic, Some(topic(1)));
        assert_eq!(m.history(), 0);
        m.back();
        assert_eq!(m.topic, Some(topic(1)));
    }

    #[test]
    fn history_keeps_the_newest_topics() {
        let mut m = Model::default();
        for n in 0..HISTORY + 10 {
            m.show(topic(n));
        }
        assert_eq!(m.history(), HISTORY);
        m.back();
        assert_eq!(m.topic, Some(topic(HISTORY + 8)));
    }
}
