//! A tidy tree. Each subtree gets a band along the breadth axis as wide as its children's
//! bands together, and a parent sits centered over its first and last child. Each level is one
//! column, as deep as its deepest card, so connectors line up.

use crate::{Placement, Pt, Rect, Route, Size, Stroke};

pub const GAP_BREADTH: f32 = 12.;
pub const GAP_DEPTH: f32 = 48.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dir {
    /// Children read down the page like a list. The default.
    #[default]
    LeftRight,
    TopDown,
}

/// `children[v]` lists `v`'s children in drawing order. Every vertex reachable from `root`
/// gets a card; any other keeps a zero rectangle.
pub struct Tree<'a> {
    pub root: usize,
    pub children: &'a [Vec<usize>],
    pub sizes: &'a [Size],
}

struct Walk<'a> {
    tree: &'a Tree<'a>,
    dir: Dir,
    level: Vec<usize>,
    /// Each card's position along the breadth axis.
    at: Vec<f32>,
}

impl Walk<'_> {
    fn breadth(&self, v: usize) -> f32 {
        let s = self.tree.sizes[v];
        match self.dir {
            Dir::LeftRight => s.h,
            Dir::TopDown => s.w,
        }
    }

    /// Places `v`'s subtree from `start` and returns where its band ends.
    fn place(&mut self, v: usize, depth: usize, start: f32) -> f32 {
        self.level[v] = depth;
        let own = self.breadth(v);
        let kids = &self.tree.children[v];
        if kids.is_empty() {
            self.at[v] = start;
            return start + own;
        }
        let mut cursor = start;
        for &c in kids {
            cursor = self.place(c, depth + 1, cursor) + GAP_BREADTH;
        }
        let span_end = cursor - GAP_BREADTH;
        let (first, last) = (kids[0], kids[kids.len() - 1]);
        let mut center =
            (self.at[first] + self.breadth(first) / 2. + self.at[last] + self.breadth(last) / 2.)
                / 2.;
        // A parent wider than its children's span would stick out of its band.
        let shift = (start - (center - own / 2.)).max(0.);
        if shift > 0. {
            self.shift_below(v, shift);
            center += shift;
        }
        self.at[v] = center - own / 2.;
        (span_end + shift).max(self.at[v] + own)
    }

    fn shift_below(&mut self, v: usize, by: f32) {
        let mut stack: Vec<usize> = self.tree.children[v].clone();
        while let Some(c) = stack.pop() {
            self.at[c] += by;
            stack.extend(&self.tree.children[c]);
        }
    }
}

pub fn layout(tree: &Tree, dir: Dir) -> Placement {
    let n = tree.sizes.len();
    if n == 0 {
        return Placement::default();
    }
    let mut walk = Walk {
        tree,
        dir,
        level: vec![usize::MAX; n],
        at: vec![0.; n],
    };
    walk.place(tree.root, 0, 0.);

    let depth_of = |s: Size| match dir {
        Dir::LeftRight => s.w,
        Dir::TopDown => s.h,
    };
    let levels = walk
        .level
        .iter()
        .filter(|&&l| l != usize::MAX)
        .max()
        .map_or(0, |l| l + 1);
    let mut column = vec![0f32; levels];
    for v in 0..n {
        if walk.level[v] != usize::MAX {
            let l = walk.level[v];
            column[l] = column[l].max(depth_of(tree.sizes[v]));
        }
    }
    let mut column_at = vec![0f32; levels];
    for l in 1..levels {
        column_at[l] = column_at[l - 1] + column[l - 1] + GAP_DEPTH;
    }

    let cards: Vec<Rect> = (0..n)
        .map(|v| {
            let l = walk.level[v];
            if l == usize::MAX {
                return Rect::default();
            }
            let s = tree.sizes[v];
            let (b, d) = (walk.at[v], column_at[l]);
            match dir {
                Dir::LeftRight => Rect {
                    x: d,
                    y: b,
                    w: s.w,
                    h: s.h,
                },
                Dir::TopDown => Rect {
                    x: b,
                    y: d,
                    w: s.w,
                    h: s.h,
                },
            }
        })
        .collect();

    let mut routes = vec![];
    for v in 0..n {
        let l = walk.level[v];
        if l == usize::MAX {
            continue;
        }
        let p = cards[v];
        for &c in &tree.children[v] {
            let k = cards[c];
            let points = match dir {
                Dir::LeftRight => {
                    let mx = column_at[l] + column[l] + GAP_DEPTH / 2.;
                    let (py, cy) = (p.center().y, k.center().y);
                    vec![
                        Pt {
                            x: p.right(),
                            y: py,
                        },
                        Pt { x: mx, y: py },
                        Pt { x: mx, y: cy },
                        Pt { x: k.x, y: cy },
                    ]
                }
                Dir::TopDown => {
                    let my = column_at[l] + column[l] + GAP_DEPTH / 2.;
                    let (px, cx) = (p.center().x, k.center().x);
                    vec![
                        Pt {
                            x: px,
                            y: p.bottom(),
                        },
                        Pt { x: px, y: my },
                        Pt { x: cx, y: my },
                        Pt { x: cx, y: k.y },
                    ]
                }
            };
            routes.push(Route::new(points, Stroke::Solid, false));
        }
    }

    let extent = Size {
        w: cards.iter().map(Rect::right).fold(0., f32::max),
        h: cards.iter().map(Rect::bottom).fold(0., f32::max),
    };
    Placement {
        cards,
        routes,
        extent,
    }
}
