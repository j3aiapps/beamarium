//! Opening, making and closing a project. A Beamarium process has one project for its
//! whole life: its core, its file watcher and its window lock are all for that folder. So
//! going to another project, or to none, starts the app again on it and ends this one. The
//! new window takes the place the old one had.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TitlebarOptions,
    Window, WindowBounds, WindowOptions, div, px, size, svg,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Root};

use crate::new_project::{self, Template};
use crate::recent;

/// Goes to a project, or to none, and to a file in it. The workspace's own asks about
/// unsaved files first.
pub type Go = Rc<dyn Fn(Option<PathBuf>, Option<PathBuf>, &mut App)>;

/// How this process was started, to start the next one the same way.
pub struct Launch {
    pub flags: Vec<OsString>,
    pub data_dir: PathBuf,
    pub go: Go,
    /// The New Project window, while it is open.
    pub new_project: Option<AnyWindowHandle>,
}

impl Global for Launch {}

/// Starts the app again on `folder`, or on the Welcome window, once this process has
/// ended, and ends it. Waiting matters: this process holds the folder's lock and saves the
/// window's place as it quits.
pub fn relaunch(folder: Option<&Path>, open: Option<&Path>, cx: &mut App) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(r#"while kill -0 "$1" 2>/dev/null; do sleep 0.05; done; shift; exec "$@""#)
        .arg("sh")
        .arg(std::process::id().to_string())
        .arg(exe)
        .args(&cx.global::<Launch>().flags);
    if let Some(open) = open {
        command.arg("--open").arg(open);
    }
    if let Some(folder) = folder {
        command.arg(folder);
    }
    match command.stdin(std::process::Stdio::null()).spawn() {
        Ok(_) => cx.quit(),
        Err(e) => eprintln!("beamarium: cannot start the app again: {e}"),
    }
}

/// Goes to `folder` and shows `open` in it, the way this window does that.
pub fn go(folder: Option<PathBuf>, open: Option<PathBuf>, cx: &mut App) {
    let go = cx.global::<Launch>().go.clone();
    go(folder, open, cx);
}

/// Asks for a project's folder and goes to it.
pub fn open_project(cx: &mut App) {
    let answer = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Open Project".into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = answer.await
            && let Some(folder) = paths.into_iter().next()
        {
            cx.update(|cx| go(Some(folder), None, cx));
        }
    })
    .detach();
}

/// Opens the New Project window, or brings it forward.
pub fn new_project(cx: &mut App) {
    if let Some(open) = cx.global::<Launch>().new_project
        && open
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(520.), px(400.)),
            cx,
        ))),
        is_resizable: false,
        titlebar: Some(TitlebarOptions {
            title: Some("New Project".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let handle = cx.open_window(options, |window, cx| {
        crate::appearance::sync_window(window, cx);
        let view = cx.new(|cx| NewProject::new(window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });
    if let Ok(handle) = handle {
        cx.global_mut::<Launch>().new_project = Some(handle.into());
    }
}

/// The folder a new project goes in to begin with: beside the newest project, or home.
fn default_location(data_dir: &Path) -> PathBuf {
    recent::load(data_dir)
        .first()
        .and_then(|newest| newest.parent())
        .filter(|parent| parent.is_dir())
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub struct NewProject {
    pub template: Template,
    pub name: Entity<InputState>,
    pub location: PathBuf,
    /// Why the project was not made, and the name that was tried. It shows until the name
    /// changes.
    error: Option<(String, SharedString)>,
    _name: Subscription,
}

impl NewProject {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("my_app"));
        let _name =
            cx.subscribe_in(
                &name,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.create(window, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            );
        name.update(cx, |name, cx| name.focus(window, cx));
        NewProject {
            template: Template::ElixirApp,
            name,
            location: default_location(&cx.global::<Launch>().data_dir),
            error: None,
            _name,
        }
    }

    fn choose_location(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = answer.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.location = folder;
                    this.error = None;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Makes the project and goes to it, or says why it cannot be made.
    pub fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        match new_project::create(self.template, &name, &self.location) {
            Ok(folder) => {
                let open = folder.join(self.template.main_file(&name));
                window.remove_window();
                cx.defer(move |cx| go(Some(folder), Some(open), cx));
            }
            Err(error) => {
                self.error = Some((name, error.into()));
                cx.notify();
            }
        }
    }

    /// The error to show, which is one about the name as it is now.
    pub fn error(&self, cx: &App) -> Option<SharedString> {
        let name = self.name.read(cx).value().trim().to_string();
        self.error
            .as_ref()
            .filter(|(tried, _)| *tried == name)
            .map(|(_, error)| error.clone())
    }
}

impl Render for NewProject {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let label = |text: &'static str| {
            div()
                .w(px(84.))
                .flex_shrink_0()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let now = self.template;
        let templates = Template::ALL.into_iter().enumerate().map(|(ix, template)| {
            div()
                .id(("template", ix))
                .px_3()
                .py_1()
                .rounded(px(6.))
                .border_1()
                .cursor_pointer()
                .when(template == now, |d| {
                    d.border_color(theme.primary)
                        .bg(theme.primary)
                        .text_color(theme.primary_foreground)
                })
                .when(template != now, |d| {
                    d.border_color(theme.border)
                        .hover(|s| s.bg(theme.secondary))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.template = template;
                    cx.notify();
                }))
                .child(template.label())
        });
        let name = self.name.read(cx).value().trim().to_string();
        let folder = match name.is_empty() {
            true => recent::shown(&self.location),
            false => recent::shown(&self.location.join(&name)),
        };
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(label("Template"))
                    .child(div().flex().gap_2().children(templates)),
            )
            .child(
                div()
                    .pl(px(84.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(now.about()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(label("Name"))
                    .child(div().flex_1().child(Input::new(&self.name))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(label("Location"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(recent::shown(&self.location)),
                    )
                    .child(
                        Button::new("choose-location")
                            .label("Choose…")
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.choose_location(cx))),
                    ),
            )
            .child(
                div()
                    .pl(px(84.))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Makes {folder}")),
            )
            .child(
                div()
                    .pl(px(84.))
                    .min_h(px(18.))
                    .text_xs()
                    .text_color(theme.danger)
                    .children(self.error(cx)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-project")
                            .label("Cancel")
                            .outline()
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        Button::new("create-project")
                            .label("Create")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                    ),
            )
    }
}

/// What the app shows with no project open.
pub struct Welcome {
    pub recent: Vec<PathBuf>,
    pub notice: Option<SharedString>,
}

impl Welcome {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Welcome {
            recent: recent::load(&cx.global::<Launch>().data_dir),
            notice: None,
        }
    }

    /// Opens a project from the list. One whose folder is gone leaves the list.
    pub fn open_recent(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if folder.is_dir() {
            return go(Some(folder), None, cx);
        }
        let data_dir = cx.global::<Launch>().data_dir.clone();
        recent::forget(&data_dir, &folder);
        self.recent = recent::load(&data_dir);
        self.notice = Some(format!("{} is not there any more.", recent::shown(&folder)).into());
        cx.notify();
    }
}

impl Render for Welcome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let rows = self.recent.iter().enumerate().map(|(ix, folder)| {
            let name = folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| folder.display().to_string());
            let folder = folder.clone();
            div()
                .id(("recent", ix))
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(theme.secondary))
                .child(
                    svg()
                        .path("icons/folder.svg")
                        .size(px(14.))
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground),
                )
                .child(div().flex_shrink_0().child(name))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(recent::shown(&folder)),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.open_recent(folder.clone(), cx)))
        });
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_sm()
            .flex()
            .justify_center()
            .child(
                div()
                    .w(px(460.))
                    .pt(px(64.))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_3xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Beamarium"),
                    )
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("A live workbench for Elixir and Erlang on the BEAM."),
                    )
                    .child(
                        div()
                            .pt_3()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("welcome-open")
                                    .label("Open Project…")
                                    .primary()
                                    .on_click(|_, _, cx| open_project(cx)),
                            )
                            .child(
                                Button::new("welcome-new")
                                    .label("New Project…")
                                    .outline()
                                    .on_click(|_, _, cx| new_project(cx)),
                            ),
                    )
                    .children(
                        self.notice
                            .clone()
                            .map(|notice| div().text_xs().text_color(theme.danger).child(notice)),
                    )
                    .when(!self.recent.is_empty(), |d| {
                        d.child(
                            div()
                                .pt_4()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Recent"),
                        )
                        .child(div().flex().flex_col().children(rows))
                    }),
            )
    }
}
