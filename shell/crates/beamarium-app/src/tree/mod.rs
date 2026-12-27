//! The file tree: the workspace folder, grouped by project and app.
//!
//! The folder is walked off the UI thread into a [`Node`] tree. Once the core reports the
//! projects, [`group`] labels each project folder and lifts an umbrella's or a rebar3
//! repository's apps directly under their project. [`rows`] flattens what is expanded into
//! the rows a virtual list draws.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use beamarium_protocol::{Project, ProjectKind};
use gpui::{
    App, AppContext as _, Bounds, ClipboardItem, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, UniformListScrollHandle, Window, canvas, div, px, svg, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Sizable as _};

use crate::editor::{OpenFocus, watch};

pub mod git;
pub mod ops;
pub use ops::NewKind;

use git::GitState;

/// The walk stops after this many entries, so a huge folder costs bounded time and memory.
pub const MAX_ENTRIES: usize = 20_000;
pub const ROW_HEIGHT: f32 = 24.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Project(ProjectKind),
    App,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    pub name: SharedString,
    pub kind: Kind,
    pub children: Vec<Node>,
}

/// Walks `root`, folders first and then files, each sorted by name. Build output and tool
/// folders are skipped, and symlinked folders are listed but not followed. Blocks on the file
/// system. The bool is whether the walk stopped at `limit`.
pub fn walk(root: &Path, limit: usize) -> (Node, bool) {
    let mut budget = limit;
    let mut node = Node {
        path: root.to_path_buf(),
        name: name_of(root),
        kind: Kind::Dir,
        children: Vec::new(),
    };
    fill(root, &mut node, &mut budget);
    (node, budget == 0)
}

fn fill(root: &Path, node: &mut Node, budget: &mut usize) {
    let Ok(entries) = std::fs::read_dir(&node.path) else {
        return;
    };
    let mut entries: Vec<(bool, PathBuf)> = entries
        .flatten()
        .filter(|e| !watch::ignored(root, &e.path()))
        .map(|e| {
            let path = e.path();
            // A symlinked folder shows as a folder; `fill` does not follow it.
            let is_dir = match e.file_type() {
                Ok(t) if t.is_symlink() => std::fs::metadata(&path).is_ok_and(|m| m.is_dir()),
                Ok(t) => t.is_dir(),
                Err(_) => false,
            };
            (is_dir, path)
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (is_dir, path) in entries {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let mut child = Node {
            name: name_of(&path),
            path,
            kind: if is_dir { Kind::Dir } else { Kind::File },
            children: Vec::new(),
        };
        if is_dir && !std::fs::symlink_metadata(&child.path).is_ok_and(|m| m.is_symlink()) {
            fill(root, &mut child, budget);
        }
        node.children.push(child);
    }
}

fn name_of(path: &Path) -> SharedString {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
        .into()
}

/// Labels project and app folders and lifts each project's apps to sit directly under it,
/// so the tree reads project, then app, then the app's files.
pub fn group(mut root: Node, projects: &[Project]) -> Node {
    for project in projects {
        let mut apps = Vec::new();
        for app in &project.apps {
            if let Some(mut node) = take(&mut root, app) {
                node.kind = Kind::App;
                apps.push(node);
                drop_emptied(&mut root, app, &project.path);
            }
        }
        if let Some(node) = find_mut(&mut root, &project.path) {
            node.kind = Kind::Project(project.kind);
            let rest = std::mem::take(&mut node.children);
            node.children = apps;
            node.children.extend(rest);
        }
    }
    root
}

fn find_mut<'a>(node: &'a mut Node, path: &Path) -> Option<&'a mut Node> {
    if node.path == path {
        return Some(node);
    }
    if !path.starts_with(&node.path) {
        return None;
    }
    node.children.iter_mut().find_map(|c| find_mut(c, path))
}

fn take(node: &mut Node, path: &Path) -> Option<Node> {
    if let Some(i) = node.children.iter().position(|c| c.path == path) {
        return Some(node.children.remove(i));
    }
    node.children
        .iter_mut()
        .filter(|c| path.starts_with(&c.path))
        .find_map(|c| take(c, path))
}

/// Drops the folders between `project` and a moved `app` that held nothing else, such as
/// an umbrella's `apps/`.
fn drop_emptied(root: &mut Node, app: &Path, project: &Path) {
    let mut dir = app.parent();
    while let Some(path) = dir.filter(|d| d.starts_with(project) && *d != project) {
        let emptied = find_mut(root, path).is_some_and(|n| n.children.is_empty());
        if !emptied {
            return;
        }
        take(root, path);
        dir = path.parent();
    }
}

/// Whether a node starts expanded: the root, projects, apps, and their `lib` and `src`.
fn open_by_default(node: &Node, parent: Option<&Node>) -> bool {
    match node.kind {
        Kind::Project(_) | Kind::App => true,
        Kind::File => false,
        Kind::Dir => match parent {
            None => true,
            Some(parent) => {
                matches!(parent.kind, Kind::Project(_) | Kind::App)
                    && matches!(node.name.as_ref(), "lib" | "src")
            }
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: PathBuf,
    pub name: SharedString,
    pub kind: Kind,
    pub depth: usize,
    pub expanded: bool,
}

/// The user's expand and collapse choices, over the defaults.
#[derive(Debug, Default)]
pub struct Expansion {
    opened: BTreeSet<PathBuf>,
    closed: BTreeSet<PathBuf>,
}

impl Expansion {
    fn is_open(&self, node: &Node, parent: Option<&Node>) -> bool {
        self.opened.contains(&node.path)
            || (open_by_default(node, parent) && !self.closed.contains(&node.path))
    }

    /// Acts on a click on `row` as it was painted, and returns the file to open. The rows may
    /// have been rebuilt since the paint, when the core's project list arrives say, so the
    /// row's index or its current expanded state could name something the user never saw.
    pub fn click(&mut self, row: &Row) -> Option<PathBuf> {
        if row.kind == Kind::File {
            return Some(row.path.clone());
        }
        self.toggle(&row.path, !row.expanded);
        None
    }

    pub fn toggle(&mut self, path: &Path, open: bool) {
        if open {
            self.closed.remove(path);
            self.opened.insert(path.to_path_buf());
        } else {
            self.opened.remove(path);
            self.closed.insert(path.to_path_buf());
        }
    }
}

pub fn rows(root: &Node, expansion: &Expansion) -> Vec<Row> {
    fn push(node: &Node, parent: Option<&Node>, depth: usize, ex: &Expansion, out: &mut Vec<Row>) {
        let expanded = node.kind != Kind::File && ex.is_open(node, parent);
        out.push(Row {
            path: node.path.clone(),
            name: node.name.clone(),
            kind: node.kind,
            depth,
            expanded,
        });
        if expanded {
            for child in &node.children {
                push(child, Some(node), depth + 1, ex, out);
            }
        }
    }
    let mut out = Vec::new();
    push(root, None, 0, expansion, &mut out);
    out
}

/// One arrow-key press in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    Left,
    Right,
}

/// What an arrow key does, worked out from the rows on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Select(PathBuf),
    Toggle(PathBuf, bool),
    Stay,
}

/// Up and Down walk the rows. Right opens a folder, then steps into it. Left closes a
/// folder, then steps out to its parent.
pub fn step(rows: &[Row], selected: Option<&Path>, mv: Move) -> Step {
    let Some(ix) = selected.and_then(|s| rows.iter().position(|r| r.path == s)) else {
        return match rows.first() {
            Some(first) => Step::Select(first.path.clone()),
            None => Step::Stay,
        };
    };
    let row = &rows[ix];
    let select = |ix: Option<usize>| match ix.and_then(|ix| rows.get(ix)) {
        Some(row) => Step::Select(row.path.clone()),
        None => Step::Stay,
    };
    match mv {
        Move::Up => select(ix.checked_sub(1)),
        Move::Down => select(Some(ix + 1)),
        Move::Right if row.kind == Kind::File => Step::Stay,
        Move::Right if !row.expanded => Step::Toggle(row.path.clone(), true),
        Move::Right => select(
            rows.get(ix + 1)
                .filter(|next| next.depth > row.depth)
                .map(|_| ix + 1),
        ),
        Move::Left if row.expanded => Step::Toggle(row.path.clone(), false),
        Move::Left => select(rows[..ix].iter().rposition(|r| r.depth < row.depth)),
    }
}

impl Expansion {
    /// Opens every folder between `root` and `path`, so `path` has a row.
    pub fn reveal(&mut self, root: &Path, path: &Path) {
        for folder in path.ancestors().skip(1) {
            if !folder.starts_with(root) {
                break;
            }
            self.toggle(folder, true);
        }
    }

    /// Closes every folder but the top one.
    pub fn collapse_all(&mut self, root: &Node) {
        fn close(node: &Node, closed: &mut BTreeSet<PathBuf>) {
            for child in node.children.iter().filter(|c| c.kind != Kind::File) {
                closed.insert(child.path.clone());
                close(child, closed);
            }
        }
        self.opened.clear();
        self.closed.clear();
        close(root, &mut self.closed);
    }
}

pub type OpenFile = Rc<dyn Fn(PathBuf, OpenFocus, &mut Window, &mut App)>;

/// An open file at or under the path that has unsaved edits, if any.
pub type UnsavedUnder = Rc<dyn Fn(&Path, &App) -> Option<PathBuf>>;
/// The path was renamed to the second path, or moved to the Trash when there is none.
pub type Moved = Rc<dyn Fn(&Path, Option<&Path>, &mut Window, &mut App)>;

/// How the tree reaches the editor.
pub struct Hooks {
    pub open: OpenFile,
    pub unsaved_under: UnsavedUnder,
    pub moved: Moved,
}

enum Editing {
    New { dir: PathBuf, kind: NewKind },
    Rename { path: PathBuf },
}

/// The name being typed for a new entry or a rename.
struct Edit {
    what: Editing,
    /// The part of the first value to select once the box has the keyboard.
    select: Range<usize>,
    input: Entity<InputState>,
    _events: Subscription,
}

pub struct FileTree {
    root: PathBuf,
    walked: Option<Node>,
    grouped: Option<Node>,
    projects: Vec<Project>,
    expansion: Expansion,
    pub rows: Vec<Row>,
    pub truncated: bool,
    git: git::Status,
    hooks: Hooks,
    /// The row the keyboard and the menus act on, drawn highlighted.
    pub selected: Option<PathBuf>,
    /// The editor's active file as last seen, so the tree follows it once per change.
    followed: Option<PathBuf>,
    edit: Option<Edit>,
    edit_needs_focus: bool,
    /// Why the last change to the disk did not happen, shown under the rows.
    pub error: Option<SharedString>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    walking: Option<Task<()>>,
    walk_again: bool,
    /// Painted bounds of each visible row, for automation to click.
    pub row_bounds: Rc<RefCell<BTreeMap<PathBuf, Bounds<Pixels>>>>,
}

impl FileTree {
    pub fn new(root: PathBuf, hooks: Hooks, cx: &mut Context<Self>) -> FileTree {
        let mut tree = FileTree {
            root,
            walked: None,
            grouped: None,
            projects: Vec::new(),
            expansion: Expansion::default(),
            rows: Vec::new(),
            truncated: false,
            git: git::Status::default(),
            hooks,
            selected: None,
            followed: None,
            edit: None,
            edit_needs_focus: false,
            error: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            walking: None,
            walk_again: false,
            row_bounds: Rc::default(),
        };
        tree.rewalk(cx);
        tree
    }

    pub fn set_projects(&mut self, projects: Vec<Project>, cx: &mut Context<Self>) {
        self.projects = projects;
        self.regroup(cx);
    }

    /// Every file the walk found, in tree order.
    pub fn files(&self) -> Vec<PathBuf> {
        fn collect(node: &Node, into: &mut Vec<PathBuf>) {
            match node.kind {
                Kind::File => into.push(node.path.clone()),
                _ => node.children.iter().for_each(|c| collect(c, into)),
            }
        }
        let mut files = vec![];
        if let Some(root) = &self.walked {
            collect(root, &mut files);
        }
        files
    }

    /// Walks the folder again off the UI thread. A call during a walk runs one more after.
    pub fn rewalk(&mut self, cx: &mut Context<Self>) {
        if self.walking.is_some() {
            self.walk_again = true;
            return;
        }
        let root = self.root.clone();
        let walk = cx
            .background_executor()
            .spawn(async move { (walk(&root, MAX_ENTRIES), git::status(&root)) });
        self.walking = Some(cx.spawn(async move |this, cx| {
            let (walked, git) = walk.await;
            let _ = this.update(cx, |tree, cx| {
                tree.walking = None;
                tree.git = git;
                (tree.walked, tree.truncated) = (Some(walked.0), walked.1);
                tree.regroup(cx);
                if std::mem::take(&mut tree.walk_again) {
                    tree.rewalk(cx);
                }
            });
        }));
    }

    fn regroup(&mut self, cx: &mut Context<Self>) {
        self.grouped = self.walked.clone().map(|w| group(w, &self.projects));
        self.rebuild(cx);
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        if let Some(grouped) = &self.grouped {
            self.rows = rows(grouped, &self.expansion);
        }
        cx.notify();
    }

    /// Whether a name is being typed, and for what, for automation.
    pub fn editing(&self) -> Option<&'static str> {
        self.edit.as_ref().map(|e| match e.what {
            Editing::New {
                kind: NewKind::File,
                ..
            } => "new file",
            Editing::New {
                kind: NewKind::Folder,
                ..
            } => "new folder",
            Editing::Rename { .. } => "rename",
        })
    }

    /// Selects `path`, opens the folders above it and scrolls its row into view.
    fn show(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.selected = Some(path.to_path_buf());
        self.expansion.reveal(&self.root, path);
        self.rebuild(cx);
        if let Some(ix) = self.rows.iter().position(|r| r.path == path) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
        }
    }

    /// Follows the editor: when its active file changes, that file's row is selected.
    pub fn follow(&mut self, active: Option<&Path>, cx: &mut Context<Self>) {
        if self.followed.as_deref() == active {
            return;
        }
        self.followed = active.map(Path::to_path_buf);
        if let Some(path) = active.filter(|p| p.starts_with(&self.root)) {
            self.show(path, cx);
        }
    }

    /// Selects the row and opens it. A mouse click leaves the keyboard in the tree, so F2 and
    /// the arrows work on the row just clicked; Enter sends it to the file.
    fn click(&mut self, row: &Row, focus: OpenFocus, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_edit();
        self.error = None;
        self.selected = Some(row.path.clone());
        window.focus(&self.focus, cx);
        match self.expansion.click(row) {
            Some(file) => {
                cx.notify();
                (self.hooks.open)(file, focus, window, cx);
            }
            None => self.rebuild(cx),
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit.is_some() {
            return;
        }
        let key = &event.keystroke;
        let plain = !key.modifiers.modified();
        let mv = match key.key.as_str() {
            "up" | "k" if plain => Move::Up,
            "down" | "j" if plain => Move::Down,
            "left" | "h" if plain => Move::Left,
            "right" | "l" if plain => Move::Right,
            "enter" | "o" if plain => {
                let row = self.selected_row().cloned();
                if let Some(row) = row {
                    self.click(&row, OpenFocus::Editor, window, cx);
                }
                return cx.stop_propagation();
            }
            "f2" if plain => {
                self.start_rename(None, window, cx);
                return cx.stop_propagation();
            }
            "backspace" | "delete" if key.modifiers.platform => {
                self.move_to_trash(None, window, cx);
                return cx.stop_propagation();
            }
            _ => return,
        };
        cx.stop_propagation();
        self.error = None;
        match step(&self.rows, self.selected.as_deref(), mv) {
            Step::Select(path) => {
                if let Some(ix) = self.rows.iter().position(|r| r.path == path) {
                    self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
                }
                self.selected = Some(path);
                cx.notify();
            }
            Step::Toggle(path, open) => {
                self.expansion.toggle(&path, open);
                self.rebuild(cx);
            }
            Step::Stay => {}
        }
    }

    fn selected_row(&self) -> Option<&Row> {
        let selected = self.selected.as_ref()?;
        self.rows.iter().find(|r| &r.path == selected)
    }

    /// The folder a new entry goes in: `at` when it is a folder, else the folder holding it.
    fn folder_for(&self, at: Option<&Path>) -> PathBuf {
        let at = at.or(self.selected.as_deref());
        let row = at.and_then(|at| self.rows.iter().find(|r| r.path == at));
        match row {
            Some(row) if row.kind != Kind::File => row.path.clone(),
            Some(row) => row.path.parent().unwrap_or(&self.root).to_path_buf(),
            None => self.root.clone(),
        }
    }

    fn start_edit(
        &mut self,
        what: Editing,
        value: &str,
        select: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = match &what {
            Editing::New {
                kind: NewKind::File,
                ..
            } => "File name",
            Editing::New { .. } => "Folder name",
            Editing::Rename { .. } => "New name",
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(value.to_owned())
        });
        let _events = cx.subscribe_in(
            &input,
            window,
            |tree, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => tree.commit_edit(window, cx),
                // Clicking away drops the name, unless a newer box already took its place.
                InputEvent::Blur if tree.edit.as_ref().is_some_and(|e| e.input == *input) => {
                    tree.cancel_edit();
                    tree.error = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        self.error = None;
        self.edit = Some(Edit {
            what,
            select,
            input,
            _events,
        });
        self.edit_needs_focus = true;
        cx.notify();
    }

    /// Starts typing a name for a new file or folder in `at`, or in the selected row's folder.
    pub fn start_new(
        &mut self,
        kind: NewKind,
        at: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = self.folder_for(at);
        self.expansion.toggle(&dir, true);
        self.rebuild(cx);
        if let Some(ix) = self.rows.iter().position(|r| r.path == dir) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
        }
        // A new file starts as its extension with the cursor before it.
        let value = match kind {
            NewKind::File => extension_for(&self.root, &dir),
            NewKind::Folder => "",
        };
        self.start_edit(Editing::New { dir, kind }, value, 0..0, window, cx);
    }

    /// Starts renaming `at`, or the selected row. The top folder keeps its name.
    pub fn start_rename(&mut self, at: Option<&Path>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = at.or(self.selected.as_deref()).map(Path::to_path_buf) else {
            return;
        };
        if path == self.root {
            return;
        }
        let name = name_of(&path);
        self.selected = Some(path.clone());
        // Typing replaces the name and keeps the extension.
        let stem = match name.rfind('.') {
            Some(dot) if dot > 0 => dot,
            _ => name.len(),
        };
        self.start_edit(Editing::Rename { path }, &name, 0..stem, window, cx);
    }

    fn cancel_edit(&mut self) {
        self.edit = None;
        self.edit_needs_focus = false;
    }

    /// An error when an open file at or under `path` has unsaved edits a change would lose.
    fn unsaved(&self, path: &Path, cx: &App) -> Result<(), String> {
        match (self.hooks.unsaved_under)(path, cx) {
            Some(open) => Err(format!("Save or close {} first.", name_of(&open))),
            None => Ok(()),
        }
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edit.take() else {
            return;
        };
        let name = edit.input.read(cx).value().to_string();
        let done = match &edit.what {
            Editing::New { dir, kind } => ops::create(dir, &name, *kind),
            Editing::Rename { path } => self
                .unsaved(path, cx)
                .and_then(|()| ops::rename(path, &name)),
        };
        let made = match done {
            Ok(made) => made,
            Err(error) => {
                // The name stays in the box to be fixed.
                self.error = Some(error.into());
                self.edit = Some(edit);
                return cx.notify();
            }
        };
        self.cancel_edit();
        self.error = None;
        window.focus(&self.focus, cx);
        match &edit.what {
            Editing::New {
                kind: NewKind::File,
                ..
            } => (self.hooks.open)(made.clone(), OpenFocus::Editor, window, cx),
            Editing::New { .. } => self.expansion.toggle(&made, true),
            Editing::Rename { path } if *path != made => {
                (self.hooks.moved)(path, Some(&made), window, cx)
            }
            Editing::Rename { .. } => {}
        }
        self.show(&made, cx);
        self.rewalk(cx);
    }

    /// Moves `at`, or the selected row, to the Trash. The top folder stays.
    pub fn move_to_trash(
        &mut self,
        at: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = at.or(self.selected.as_deref()).map(Path::to_path_buf) else {
            return;
        };
        if path == self.root {
            return;
        }
        self.cancel_edit();
        match self.unsaved(&path, cx).and_then(|()| ops::trash(&path)) {
            Ok(()) => {
                self.error = None;
                (self.hooks.moved)(&path, None, window, cx);
                self.selected = path.parent().map(Path::to_path_buf);
                self.rewalk(cx);
            }
            Err(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        if let Some(grouped) = &self.grouped {
            self.expansion.collapse_all(grouped);
        }
        self.rebuild(cx);
    }

    /// The menu for a row, or for the empty space under the rows when there is none.
    fn menu(&self, row: Option<&Row>, menu: PopupMenu, cx: &mut Context<Self>) -> PopupMenu {
        let tree = cx.entity().downgrade();
        let path = row.map_or(&self.root, |row| &row.path).clone();
        let item =
            |label: &'static str,
             act: fn(&mut FileTree, &Path, &mut Window, &mut Context<FileTree>)| {
                let (tree, path) = (tree.clone(), path.clone());
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let _ = tree.update(cx, |tree, cx| act(tree, &path, window, cx));
                })
            };
        let menu = menu
            .item(item("New File…", |t, p, w, cx| {
                t.start_new(NewKind::File, Some(p), w, cx)
            }))
            .item(item("New Folder…", |t, p, w, cx| {
                t.start_new(NewKind::Folder, Some(p), w, cx)
            }))
            .separator();
        if row.is_none() {
            return menu.item(item("Collapse All", |t, _, _, cx| t.collapse_all(cx)));
        }
        let top = path == self.root;
        let relative = path.strip_prefix(&self.root).unwrap_or(&path).to_path_buf();
        menu.item(item("Rename…", |t, p, w, cx| t.start_rename(Some(p), w, cx)).disabled(top))
            .item(item("Reveal in Finder", |_, p, _, cx| cx.reveal_path(p)))
            .item(item("Copy Path", |_, p, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(p.display().to_string()))
            }))
            .item(
                PopupMenuItem::new("Copy Relative Path").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(relative.display().to_string()))
                }),
            )
            .separator()
            .item(
                item("Move to Trash", |t, p, w, cx| {
                    t.move_to_trash(Some(p), w, cx)
                })
                .disabled(top),
            )
    }

    /// The row where a new entry's name is typed, drawn under the folder it goes in.
    fn new_entry_at(&self) -> Option<(usize, usize)> {
        let Some(Edit {
            what: Editing::New { dir, .. },
            ..
        }) = &self.edit
        else {
            return None;
        };
        let ix = self.rows.iter().position(|r| &r.path == dir)?;
        Some((ix + 1, self.rows[ix].depth + 1))
    }

    fn name_input(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let edit = self.edit.as_ref()?;
        Some(
            div()
                .flex_1()
                .min_w_0()
                .capture_key_down(cx.listener(|tree, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        tree.cancel_edit();
                        tree.error = None;
                        window.focus(&tree.focus, cx);
                        cx.notify();
                    }
                }))
                .child(Input::new(&edit.input).xsmall())
                .into_any_element(),
        )
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let new_entry = self.new_entry_at();
        let renaming = match &self.edit {
            Some(Edit {
                what: Editing::Rename { path },
                ..
            }) => Some(path.clone()),
            _ => None,
        };
        let mut out = Vec::new();
        for ix in range {
            let row_ix = match new_entry {
                Some((at, depth)) if ix == at => {
                    let folder = matches!(
                        self.edit.as_ref().map(|e| &e.what),
                        Some(Editing::New {
                            kind: NewKind::Folder,
                            ..
                        })
                    );
                    let icon = if folder {
                        "icons/folder.svg"
                    } else {
                        "icons/file.svg"
                    };
                    let faint = cx.theme().muted_foreground;
                    let input = self.name_input(cx);
                    out.push(
                        div()
                            .w_full()
                            .h(px(ROW_HEIGHT))
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .pl(px(INSET + 6. + INDENT * depth as f32))
                            .pr(px(INSET + 6.))
                            .child(div().w(px(12.)).flex_shrink_0())
                            .child(icon_of(icon, 13., faint))
                            .children(input)
                            .into_any_element(),
                    );
                    continue;
                }
                Some((at, _)) if ix > at => ix - 1,
                _ => ix,
            };
            let Some(row) = self.rows.get(row_ix).cloned() else {
                continue;
            };
            let input = (renaming.as_ref() == Some(&row.path))
                .then(|| self.name_input(cx))
                .flatten();
            out.push(self.render_row(row, input, cx));
        }
        out
    }

    fn render_row(
        &self,
        row: Row,
        input: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme().clone();
        let folder = row.kind != Kind::File;
        let marker = match row.kind {
            Kind::File => "",
            _ if row.expanded => "▾",
            _ => "▸",
        };
        let label = match row.kind {
            Kind::Project(ProjectKind::Mix) => Some("mix"),
            Kind::Project(ProjectKind::Umbrella) => Some("umbrella"),
            Kind::Project(ProjectKind::Rebar3) => Some("rebar3"),
            Kind::App => Some("app"),
            _ => None,
        };
        let language = if folder {
            None
        } else {
            language_icon(&row.name)
        };
        let icon = match language {
            Some(icon) => icon_of(icon, 13., theme.primary),
            None if folder => icon_of("icons/folder.svg", 13., theme.muted_foreground),
            None => icon_of("icons/file.svg", 13., theme.muted_foreground),
        };
        let git = self.git.of(&row.path, folder);
        let git_color = git.map(|state| match state {
            GitState::Modified | GitState::Renamed => theme.warning,
            GitState::Added | GitState::Untracked => theme.success,
            GitState::Conflicted | GitState::Deleted => theme.danger,
        });
        let selected = self.selected.as_ref() == Some(&row.path);
        let bounds = self.row_bounds.clone();
        let path = row.path.clone();
        let (clicked, pressed, menu_row) = (row.clone(), row.path.clone(), row.clone());
        let tree = cx.entity().downgrade();
        let editing = input.is_some();
        let shown: SharedString = row.path.display().to_string().into();
        let inner = div()
            .id(gpui::ElementId::Name(shown.clone()))
            .relative()
            .size_full()
            .flex()
            .items_center()
            .gap_1p5()
            .pl(px(6. + INDENT * row.depth as f32))
            .pr(px(6.))
            .rounded_md()
            .text_sm()
            .whitespace_nowrap()
            .when(selected, |d| d.bg(theme.list_active))
            .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
            .when(matches!(row.kind, Kind::Project(_) | Kind::App), |d| {
                d.font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .child(
                div()
                    .w(px(12.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .text_size(px(9.))
                    .text_color(theme.muted_foreground)
                    .child(marker),
            )
            .child(icon)
            .children(input)
            .when(!editing, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when_some(git_color, |d, color| d.text_color(color))
                                .child(row.name.clone()),
                        )
                        .children(label.map(|l| {
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l)
                        })),
                )
                .children(git.zip(git_color).map(|(state, color)| {
                    div()
                        .id("git")
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(if folder { "•" } else { state.letter() })
                        .tooltip(move |window, cx| Tooltip::new(state.title()).build(window, cx))
                }))
                .on_click(cx.listener(move |tree, _, window, cx| {
                    tree.click(&clicked, OpenFocus::Stay, window, cx)
                }))
            })
            .child(
                canvas(
                    move |b, _, _| {
                        bounds.borrow_mut().insert(path.clone(), b);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |tree, _, _, cx| {
                    tree.selected = Some(pressed.clone());
                    cx.notify();
                }),
            )
            .context_menu(move |menu, _, cx| match tree.upgrade() {
                Some(tree) => tree.update(cx, |tree, cx| tree.menu(Some(&menu_row), menu, cx)),
                None => menu,
            });
        div()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(INSET))
            .child(inner)
            .into_any_element()
    }
}

/// Space between the panel's edge and a row's rounded highlight.
const INSET: f32 = 6.;
/// How far each level of folders moves its rows in.
const INDENT: f32 = 14.;

fn icon_of(path: &'static str, size: f32, color: gpui::Hsla) -> gpui::Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

/// The icon for a file of one of the BEAM's languages, by its name.
fn language_icon(name: &str) -> Option<&'static str> {
    match Path::new(name).extension()?.to_str()? {
        "ex" | "exs" | "eex" | "heex" | "leex" => Some("icons/elixir.svg"),
        "erl" | "hrl" | "escript" => Some("icons/erlang.svg"),
        _ => None,
    }
}

/// What a new file in `dir` most likely ends in, from the build file nearest above it.
fn extension_for(root: &Path, dir: &Path) -> &'static str {
    for at in dir.ancestors().take_while(|at| at.starts_with(root)) {
        if at.join("mix.exs").is_file() {
            let test = dir
                .strip_prefix(at)
                .is_ok_and(|rest| rest.starts_with("test"));
            return if test { ".exs" } else { ".ex" };
        }
        if at.join("rebar.config").is_file() {
            return ".erl";
        }
    }
    ".ex"
}

use gpui::prelude::FluentBuilder as _;

impl Render for FileTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.row_bounds.borrow_mut().clear();
        if std::mem::take(&mut self.edit_needs_focus)
            && let Some(edit) = &self.edit
        {
            let select = edit.select.clone();
            edit.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.set_selected_range(select, cx);
            });
        }
        let theme = cx.theme().clone();
        let truncated = self.truncated.then(|| {
            div()
                .px_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("Showing the first {MAX_ENTRIES} files"))
        });
        let error = self.error.clone().map(|error| {
            div()
                .id("tree-error")
                .px_2()
                .py_1()
                .text_xs()
                .text_color(theme.danger)
                .child(error)
        });
        let icon_button =
            |id: &'static str,
             icon: &'static str,
             tip: &'static str,
             act: fn(&mut FileTree, &mut Window, &mut Context<FileTree>)| {
                div()
                    .id(id)
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.list_hover))
                    .child(icon_of(icon, 12., theme.muted_foreground))
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .on_click(cx.listener(move |tree, _, window, cx| act(tree, window, cx)))
            };
        let header = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .pl(px(14.))
            .pr(px(10.))
            .pt(px(6.))
            .pb(px(2.))
            .child(
                div()
                    .flex_1()
                    .text_size(px(11.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(theme.muted_foreground)
                    .child("Files"),
            )
            .child(icon_button(
                "tree-new-file",
                "icons/plus.svg",
                "New file",
                |tree, window, cx| {
                    let root = tree.root.clone();
                    tree.start_new(NewKind::File, Some(&root), window, cx)
                },
            ))
            .child(icon_button(
                "tree-new-folder",
                "icons/folder.svg",
                "New folder",
                |tree, window, cx| {
                    let root = tree.root.clone();
                    tree.start_new(NewKind::Folder, Some(&root), window, cx)
                },
            ))
            .child(icon_button(
                "tree-refresh",
                "icons/refresh.svg",
                "Refresh",
                |tree, _, cx| tree.rewalk(cx),
            ));
        let tree = cx.entity().downgrade();
        let count = self.rows.len() + usize::from(self.new_entry_at().is_some());
        div()
            .id("file-tree-pane")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        uniform_list("file-tree", count, cx.processor(Self::render_rows))
                            .track_scroll(&self.scroll)
                            .flex_1(),
                    )
                    .context_menu(move |menu, _, cx| match tree.upgrade() {
                        Some(tree) => tree.update(cx, |tree, cx| tree.menu(None, menu, cx)),
                        None => menu,
                    }),
            )
            .children(error)
            .children(truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_takes_the_extension_of_its_project() {
        let keep = tempfile::tempdir().unwrap();
        let root = keep.path();
        for dir in ["mixy/lib/deep", "mixy/test/unit", "rebar/src", "plain"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("mixy/mix.exs"), "").unwrap();
        std::fs::write(root.join("rebar/rebar.config"), "").unwrap();
        let ext = |dir: &str| extension_for(root, &root.join(dir));
        assert_eq!(ext("mixy/lib/deep"), ".ex");
        assert_eq!(ext("mixy/test/unit"), ".exs");
        assert_eq!(ext("rebar/src"), ".erl");
        assert_eq!(ext("plain"), ".ex");
    }

    #[test]
    fn beam_language_files_get_their_own_icon() {
        assert_eq!(language_icon("a.ex"), Some("icons/elixir.svg"));
        assert_eq!(language_icon("page.html.heex"), Some("icons/elixir.svg"));
        assert_eq!(language_icon("a.hrl"), Some("icons/erlang.svg"));
        assert_eq!(language_icon("README.md"), None);
        assert_eq!(language_icon(".gitignore"), None);
    }

    fn dir(path: &str, children: Vec<Node>) -> Node {
        Node {
            path: path.into(),
            name: name_of(Path::new(path)),
            kind: Kind::Dir,
            children,
        }
    }

    fn file(path: &str) -> Node {
        Node {
            path: path.into(),
            name: name_of(Path::new(path)),
            kind: Kind::File,
            children: vec![],
        }
    }

    fn umbrella() -> Node {
        dir(
            "/u",
            vec![
                dir(
                    "/u/apps",
                    vec![
                        dir(
                            "/u/apps/a",
                            vec![
                                dir("/u/apps/a/lib", vec![file("/u/apps/a/lib/a.ex")]),
                                file("/u/apps/a/mix.exs"),
                            ],
                        ),
                        dir("/u/apps/b", vec![file("/u/apps/b/mix.exs")]),
                    ],
                ),
                dir("/u/config", vec![file("/u/config/config.exs")]),
                file("/u/mix.exs"),
            ],
        )
    }

    #[test]
    fn an_umbrella_groups_files_by_app_with_lib_open() {
        let project = Project {
            kind: ProjectKind::Umbrella,
            path: "/u".into(),
            apps: vec!["/u/apps/a".into(), "/u/apps/b".into()],
        };
        let rows = rows(&group(umbrella(), &[project]), &Expansion::default());
        let shown: Vec<_> = rows
            .iter()
            .map(|r| (r.depth, r.name.to_string(), r.kind))
            .collect();
        assert_eq!(
            shown,
            [
                (0, "u".into(), Kind::Project(ProjectKind::Umbrella)),
                (1, "a".into(), Kind::App),
                (2, "lib".into(), Kind::Dir),
                (3, "a.ex".into(), Kind::File),
                (2, "mix.exs".into(), Kind::File),
                (1, "b".into(), Kind::App),
                (2, "mix.exs".into(), Kind::File),
                (1, "config".into(), Kind::Dir),
                (1, "mix.exs".into(), Kind::File),
            ]
        );
    }

    #[test]
    fn before_the_core_answers_the_tree_is_the_plain_folder() {
        let rows = rows(&group(umbrella(), &[]), &Expansion::default());
        let names: Vec<_> = rows.iter().map(|r| r.name.to_string()).collect();
        assert_eq!(names, ["u", "apps", "config", "mix.exs"]);
    }

    #[test]
    fn a_toggle_overrides_the_default() {
        let project = Project {
            kind: ProjectKind::Umbrella,
            path: "/u".into(),
            apps: vec!["/u/apps/a".into()],
        };
        let tree = group(umbrella(), &[project]);
        let mut expansion = Expansion::default();
        expansion.toggle(Path::new("/u/apps/a"), false);
        expansion.toggle(Path::new("/u/config"), true);
        let names: Vec<_> = rows(&tree, &expansion)
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(names, ["u", "a", "apps", "config", "config.exs", "mix.exs"]);
    }

    #[test]
    fn a_click_acts_on_the_row_as_painted_even_after_the_projects_regroup_the_tree() {
        let mix = || {
            dir(
                "/m",
                vec![dir("/m/lib", vec![file("/m/lib/a.ex")]), file("/m/mix.exs")],
            )
        };
        let mut expansion = Expansion::default();
        let painted = rows(&group(mix(), &[]), &expansion);
        let lib = painted.iter().find(|r| r.name.as_ref() == "lib").unwrap();
        assert!(!lib.expanded);
        // The project kind arrives between the paint and the click, which opens `lib` by
        // default. The click the user aimed at a closed `lib` still opens it.
        let project = Project {
            kind: ProjectKind::Mix,
            path: "/m".into(),
            apps: vec![],
        };
        let grouped = group(mix(), &[project]);
        assert_eq!(expansion.click(lib), None);
        let names: Vec<_> = rows(&grouped, &expansion)
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(names, ["m", "lib", "a.ex", "mix.exs"]);
    }

    #[test]
    fn the_walk_skips_build_output_and_stops_at_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for path in ["lib/a.ex", "_build/dev/x.beam", "deps/d/mix.exs", "mix.exs"] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let (tree, truncated) = walk(&root, 100);
        assert!(!truncated);
        let names: Vec<_> = rows(&tree, &Expansion::default())
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(names[1..], ["lib", "mix.exs"]);
        let (tree, truncated) = walk(&root, 1);
        assert!(truncated);
        assert_eq!(tree.children.len(), 1);
    }

    #[test]
    fn a_symlinked_folder_shows_as_a_folder_and_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("real")).unwrap();
        std::fs::write(root.join("real/a.ex"), "").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let (tree, _) = walk(&root, 100);
        let link = &tree.children[0];
        assert_eq!(link.name.as_ref(), "link");
        assert_eq!(link.kind, Kind::Dir);
        assert!(link.children.is_empty());
    }

    fn mix_rows(expansion: &Expansion) -> Vec<Row> {
        let project = Project {
            kind: ProjectKind::Mix,
            path: "/m".into(),
            apps: vec![],
        };
        let tree = dir(
            "/m",
            vec![
                dir("/m/lib", vec![file("/m/lib/a.ex"), file("/m/lib/b.ex")]),
                dir("/m/test", vec![file("/m/test/a_test.exs")]),
                file("/m/mix.exs"),
            ],
        );
        rows(&group(tree, &[project]), expansion)
    }

    #[test]
    fn arrows_walk_the_rows_and_step_in_and_out_of_folders() {
        let rows = mix_rows(&Expansion::default());
        let at = |p: &str, mv| step(&rows, Some(Path::new(p)), mv);
        let select = |p: &str| Step::Select(p.into());
        assert_eq!(step(&rows, None, Move::Down), select("/m"));
        assert_eq!(at("/m/lib", Move::Down), select("/m/lib/a.ex"));
        assert_eq!(at("/m/lib/a.ex", Move::Up), select("/m/lib"));
        assert_eq!(at("/m", Move::Up), Step::Stay);
        assert_eq!(at("/m/mix.exs", Move::Down), Step::Stay);
        assert_eq!(at("/m/lib", Move::Right), select("/m/lib/a.ex"));
        assert_eq!(
            at("/m/test", Move::Right),
            Step::Toggle("/m/test".into(), true)
        );
        assert_eq!(at("/m/lib/b.ex", Move::Right), Step::Stay);
        assert_eq!(at("/m/lib/b.ex", Move::Left), select("/m/lib"));
        assert_eq!(
            at("/m/lib", Move::Left),
            Step::Toggle("/m/lib".into(), false)
        );
        assert_eq!(at("/m/test", Move::Left), select("/m"));
    }

    #[test]
    fn revealing_a_file_opens_the_folders_above_it() {
        let mut expansion = Expansion::default();
        expansion.reveal(Path::new("/m"), Path::new("/m/test/a_test.exs"));
        let names: Vec<_> = mix_rows(&expansion)
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(
            names,
            ["m", "lib", "a.ex", "b.ex", "test", "a_test.exs", "mix.exs"]
        );
    }

    #[test]
    fn collapse_all_leaves_only_the_top_folder_open() {
        let tree = dir(
            "/m",
            vec![dir("/m/lib", vec![file("/m/lib/a.ex")]), file("/m/mix.exs")],
        );
        let mut expansion = Expansion::default();
        expansion.toggle(Path::new("/m/lib"), true);
        expansion.collapse_all(&tree);
        let names: Vec<_> = rows(&tree, &expansion)
            .iter()
            .map(|r| r.name.to_string())
            .collect();
        assert_eq!(names, ["m", "lib", "mix.exs"]);
    }
}
