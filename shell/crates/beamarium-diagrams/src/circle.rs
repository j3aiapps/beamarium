//! The cluster map: up to about 20 node cards on one circle, the first at the top, with
//! straight edges from border to border.

use std::f32::consts::{FRAC_PI_2, TAU};

use crate::{Placement, Rect, Size, Stroke, straight};

pub const GAP: f32 = 40.;

pub fn layout(sizes: &[Size], edges: &[(usize, usize)]) -> Placement {
    let n = sizes.len();
    let widest = sizes.iter().map(|s| s.w.max(s.h)).fold(0., f32::max);
    // The chord between neighbors must fit the widest card and a gap.
    let radius = match n {
        0 | 1 => 0.,
        2 => widest,
        _ => (widest + GAP) / (2. * (TAU / (2. * n as f32)).sin()),
    }
    .max(if n > 1 { widest } else { 0. });
    let cards: Vec<Rect> = sizes
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let a = -FRAC_PI_2 + TAU * i as f32 / n.max(1) as f32;
            let (cx, cy) = (radius * a.cos(), radius * a.sin());
            Rect {
                x: cx - s.w / 2.,
                y: cy - s.h / 2.,
                w: s.w,
                h: s.h,
            }
        })
        .collect();
    let routes = edges
        .iter()
        .map(|&(a, b)| straight(&cards[a], &cards[b], Stroke::Solid, false))
        .collect();
    Placement {
        cards,
        routes,
        extent: Size::default(),
    }
    .normalized()
}
