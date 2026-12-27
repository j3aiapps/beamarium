//! The three diagrams of a project's node: the cluster map, the supervision tree, and the
//! process neighborhood.
//!
//! The core sends graph data and this crate lays it out and draws it. `Feed` owns one
//! diagram's subscription and decides which core messages still apply. The layout functions
//! are pure, from card sizes to positions and edge routes. `DiagramView` is the one GPUI
//! view all three diagrams share.

mod canvas;
pub mod circle;
pub mod legend;
mod model;
pub mod radial;
pub mod tidy_tree;

pub use canvas::{DiagramEvent, DiagramView, Mode, Palette, Requests, ZOOM_STEP};
pub use model::{Accepted, Ask, Feed, Graph};

/// A point in layout space, before the camera's pan and zoom.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pt {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn center(&self) -> Pt {
        Pt {
            x: self.x + self.w / 2.,
            y: self.y + self.h / 2.,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Whether the two share any area. Touching edges do not count.
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    fn around(points: &[Pt]) -> Rect {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in points {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stroke {
    Solid,
    Dashed,
}

/// One edge as drawn: a polyline, with an arrowhead at its last point when `arrow`.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub points: Vec<Pt>,
    pub stroke: Stroke,
    pub arrow: bool,
    /// The polyline's bounding box, so culling an edge is one rectangle test.
    pub bounds: Rect,
}

impl Route {
    pub fn new(points: Vec<Pt>, stroke: Stroke, arrow: bool) -> Route {
        let bounds = Rect::around(&points);
        Route {
            points,
            stroke,
            arrow,
            bounds,
        }
    }
}

/// Where every card goes, in the order of the sizes given, and how each edge is drawn.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Placement {
    pub cards: Vec<Rect>,
    pub routes: Vec<Route>,
    pub extent: Size,
}

impl Placement {
    /// Moves everything so the top-left corner of all cards is at the origin.
    fn normalized(mut self) -> Placement {
        let x0 = self.cards.iter().map(|c| c.x).fold(f32::MAX, f32::min);
        let y0 = self.cards.iter().map(|c| c.y).fold(f32::MAX, f32::min);
        if self.cards.is_empty() {
            return self;
        }
        for c in &mut self.cards {
            c.x -= x0;
            c.y -= y0;
        }
        for r in &mut self.routes {
            for p in &mut r.points {
                p.x -= x0;
                p.y -= y0;
            }
            r.bounds.x -= x0;
            r.bounds.y -= y0;
        }
        self.extent = Size {
            w: self.cards.iter().map(Rect::right).fold(0., f32::max),
            h: self.cards.iter().map(Rect::bottom).fold(0., f32::max),
        };
        self
    }
}

/// Where the straight line from `a`'s center toward `toward` leaves `a`'s border.
pub(crate) fn border_point(a: &Rect, toward: Pt) -> Pt {
    let c = a.center();
    let (dx, dy) = (toward.x - c.x, toward.y - c.y);
    if dx == 0. && dy == 0. {
        return c;
    }
    let sx = if dx == 0. {
        f32::MAX
    } else {
        (a.w / 2.) / dx.abs()
    };
    let sy = if dy == 0. {
        f32::MAX
    } else {
        (a.h / 2.) / dy.abs()
    };
    let s = sx.min(sy);
    Pt {
        x: c.x + dx * s,
        y: c.y + dy * s,
    }
}

/// A straight edge between two cards, from border to border.
pub(crate) fn straight(from: &Rect, to: &Rect, stroke: Stroke, arrow: bool) -> Route {
    let a = border_point(from, to.center());
    let b = border_point(to, from.center());
    Route::new(vec![a, b], stroke, arrow)
}
