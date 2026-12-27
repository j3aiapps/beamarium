//! The sizes of the panes around the editor, which a drag on a pane's inner edge changes.

/// A pane beside the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    /// The file tree, on the left.
    Tree,
    /// The Runtime and Docs pane, on the right.
    Right,
    /// The Console and Problems pane, at the bottom.
    Bottom,
}

/// The least a drag leaves of a pane, and of the editor: enough to see the pane's edge and
/// take hold of it again.
const LEAST: f32 = 40.;

/// A drag in progress: the pane, its size when the drag began, and where the pointer was
/// then, along the axis the pane grows on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub pane: Pane,
    size: f32,
    from: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Sizes {
    pub tree: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Default for Sizes {
    fn default() -> Self {
        Sizes {
            tree: 220.,
            right: 300.,
            bottom: 160.,
        }
    }
}

impl Sizes {
    pub fn of(&self, pane: Pane) -> f32 {
        match pane {
            Pane::Tree => self.tree,
            Pane::Right => self.right,
            Pane::Bottom => self.bottom,
        }
    }

    /// Starts a drag of `pane`'s edge with the pointer at `x`, `y`.
    pub fn grab(&self, pane: Pane, x: f32, y: f32) -> Drag {
        let from = if pane == Pane::Bottom { y } else { x };
        Drag {
            pane,
            size: self.of(pane),
            from,
        }
    }

    /// Moves the dragged edge to the pointer at `x`, `y`, in a window `width` by `height`.
    pub fn drag(&mut self, drag: Drag, x: f32, y: f32, width: f32, height: f32) {
        let now = self.fitted(width, height);
        let (moved, room) = match drag.pane {
            // The tree grows as the pointer moves right. The others grow as it moves
            // left or up.
            Pane::Tree => (x - drag.from, width - now.right),
            Pane::Right => (drag.from - x, width - now.tree),
            Pane::Bottom => (drag.from - y, height),
        };
        let size = (drag.size + moved).min(room - LEAST).max(LEAST);
        match drag.pane {
            Pane::Tree => self.tree = size,
            Pane::Right => self.right = size,
            Pane::Bottom => self.bottom = size,
        }
    }

    /// Makes `pane` at least `size`, as when what it shows needs more room. A window too
    /// small for that draws it smaller, as `fitted` says.
    pub fn grow(&mut self, pane: Pane, size: f32) {
        match pane {
            Pane::Tree => self.tree = self.tree.max(size),
            Pane::Right => self.right = self.right.max(size),
            Pane::Bottom => self.bottom = self.bottom.max(size),
        }
    }

    /// The sizes to draw in a window `width` by `height`: these, made smaller where the
    /// window has become too small for them. The right-hand pane gives way before the tree.
    pub fn fitted(&self, width: f32, height: f32) -> Sizes {
        let within = |size: f32, room: f32| size.min(room - LEAST).max(LEAST);
        let tree = within(self.tree, width - LEAST);
        Sizes {
            tree,
            right: within(self.right, width - tree),
            bottom: within(self.bottom, height),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_an_edge_toward_the_editor_grows_its_pane() {
        let mut sizes = Sizes::default();
        let right = sizes.grab(Pane::Right, 900., 0.);
        sizes.drag(right, 800., 0., 1200., 800.);
        assert_eq!(sizes.right, 400.);
        let tree = sizes.grab(Pane::Tree, 220., 0.);
        sizes.drag(tree, 260., 0., 1200., 800.);
        assert_eq!(sizes.tree, 260.);
        let bottom = sizes.grab(Pane::Bottom, 0., 600.);
        sizes.drag(bottom, 0., 650., 1200., 800.);
        assert_eq!(sizes.bottom, 110.);
    }

    #[test]
    fn a_pane_keeps_a_least_size_and_leaves_the_editor_one() {
        let mut sizes = Sizes::default();
        let right = sizes.grab(Pane::Right, 900., 0.);
        sizes.drag(right, 1190., 0., 1200., 800.);
        assert_eq!(sizes.right, 40.);
        sizes.drag(right, 10., 0., 1200., 800.);
        assert_eq!(sizes.right, 1200. - 220. - 40.);
        let bottom = sizes.grab(Pane::Bottom, 0., 600.);
        sizes.drag(bottom, 0., 0., 1200., 800.);
        assert_eq!(sizes.bottom, 760.);
    }

    #[test]
    fn growing_a_pane_never_shrinks_it() {
        let mut sizes = Sizes::default();
        sizes.grow(Pane::Bottom, 340.);
        assert_eq!(sizes.bottom, 340.);
        sizes.grow(Pane::Bottom, 200.);
        assert_eq!(sizes.bottom, 340.);
        assert_eq!(sizes.fitted(1200., 300.).bottom, 260.);
    }

    #[test]
    fn sizes_from_a_bigger_window_fit_a_smaller_one() {
        let sizes = Sizes {
            tree: 400.,
            right: 1500.,
            bottom: 900.,
        };
        let fitted = sizes.fitted(1000., 600.);
        assert_eq!(
            (fitted.tree, fitted.right, fitted.bottom),
            (400., 560., 560.)
        );
        assert_eq!(sizes.fitted(3000., 2000.), sizes);
    }
}
