//! The process neighborhood: the center process in the middle and one ring per hop. Links
//! are solid lines, and monitors dashed arrows from the monitoring process to the monitored.

use std::f32::consts::{FRAC_PI_2, TAU};

use crate::{Placement, Rect, Size, Stroke, straight};

pub const RING_GAP: f32 = 70.;
pub const GAP: f32 = 24.;

/// One edge to draw: `from`, `to`, and whether it is a monitor arrow.
pub struct Line {
    pub from: usize,
    pub to: usize,
    pub monitor: bool,
}

/// A ring of more cards than this is drawn in two tiers: every second card sits a step
/// further out, and its line runs through the gap between its two inner neighbors. That
/// halves the ring's radius, so a busy neighborhood opens about twice as large.
pub const ONE_TIER: usize = 24;

const SAMPLES: usize = 1440;

/// `ring[v]` is `v`'s hops from `center`, 0 for the center itself.
pub fn layout(ring: &[usize], sizes: &[Size], lines: &[Line]) -> Placement {
    let rings = ring.iter().copied().max().map_or(0, |r| r + 1);
    let card = Size {
        w: sizes.iter().map(|s| s.w).fold(0., f32::max),
        h: sizes.iter().map(|s| s.h).fold(0., f32::max),
    };
    let mut members: Vec<Vec<usize>> = vec![vec![]; rings];
    for (v, &r) in ring.iter().enumerate() {
        members[r].push(v);
    }
    // `room[i]` is how many cards fit on a ring of radius 1 between its top and sample
    // `i`. A card takes its width along the top and bottom and only its height up the
    // sides, so the sides hold more.
    let step = TAU / SAMPLES as f32;
    let mut room = vec![0f32];
    for i in 0..SAMPLES {
        let a = -FRAC_PI_2 + step * (i as f32 + 0.5);
        room.push(room[i] + step / along(a, card));
    }
    let around = room[SAMPLES];
    let mut cards = vec![Rect::default(); sizes.len()];
    let mut reach = 0f32;
    for (r, ring) in members.iter().enumerate() {
        let tiers = if ring.len() > ONE_TIER { 2 } else { 1 };
        // An even count, so the two tiers still alternate where the ring closes.
        let slots = ring.len().div_ceil(tiers) * tiers;
        let radius = if r == 0 {
            0.
        } else {
            // Far enough out for the ring's cards to fit around it.
            let fit = slots as f32 / (tiers as f32 * around);
            (reach + card.w.max(card.h) + RING_GAP).max(fit)
        };
        let mut at = 0;
        for (i, &v) in ring.iter().enumerate() {
            let want = around * i as f32 / slots as f32;
            while at < SAMPLES && room[at + 1] <= want {
                at += 1;
            }
            let part = if at < SAMPLES {
                (want - room[at]) / (room[at + 1] - room[at])
            } else {
                0.
            };
            let a = -FRAC_PI_2 + step * (at as f32 + part);
            let (c, s) = (a.cos(), a.sin());
            let out = if tiers == 2 && i % 2 == 1 {
                // Clear of both inner neighbors, which sit half a card's room to
                // either side: either beside them or above or below them.
                let half = along(a, card) / 2.;
                let beside = (card.w + GAP + half * s.abs()) / c.abs().max(1e-3);
                let above = (card.h + GAP + half * c.abs()) / s.abs().max(1e-3);
                beside.min(above)
            } else {
                0.
            };
            let size = sizes[v];
            cards[v] = Rect {
                x: (radius + out) * c - size.w / 2.,
                y: (radius + out) * s - size.h / 2.,
                w: size.w,
                h: size.h,
            };
            reach = reach.max(radius + out);
        }
    }
    let routes = lines
        .iter()
        .map(|l| {
            let stroke = if l.monitor {
                Stroke::Dashed
            } else {
                Stroke::Solid
            };
            straight(&cards[l.from], &cards[l.to], stroke, l.monitor)
        })
        .collect();
    // The extent is even around the center process, so fitting it centers that process
    // even when the rings are lopsided.
    let reach = |near: fn(&Rect) -> f32, far: fn(&Rect) -> f32| {
        cards
            .iter()
            .map(|c| near(c).abs().max(far(c).abs()))
            .fold(0., f32::max)
    };
    let reach = Size {
        w: reach(|c| c.x, |c| c.right()),
        h: reach(|c| c.y, |c| c.bottom()),
    };
    let mut placement = Placement {
        cards,
        routes,
        extent: Size::default(),
    };
    for c in &mut placement.cards {
        c.x += reach.w;
        c.y += reach.h;
    }
    for r in &mut placement.routes {
        for p in &mut r.points {
            p.x += reach.w;
            p.y += reach.h;
        }
        r.bounds.x += reach.w;
        r.bounds.y += reach.h;
    }
    placement.extent = Size {
        w: 2. * reach.w,
        h: 2. * reach.h,
    };
    placement
}

/// The room one card takes along a ring at angle `a`, with the gap to the next card.
fn along(a: f32, card: Size) -> f32 {
    card.w * a.sin().abs() + card.h * a.cos().abs() + GAP
}
