//! The first sight's order: the streamed water in no body, nearest the
//! anchors first, ties in key order, when it would not fit a tick's budget.
//!
//! Only the front is wanted, so the loose water is searched in growing
//! balls around the anchors, a shell at a time, by z slab, row and x range
//! of its key order, until a ball holds the front (walking a sea's 145, 000
//! loose bricks for their distances was up to 5 ms a tick). Every brick in
//! the ball is found, so the front is the one the whole walk gives.

use glam::IVec3;

use super::Bodies;
use super::cells::voxel_of;
use super::cost::ms;
use super::discover::SIGHT_FRONT;
use super::flood::{BKey, Cells, unbkey};

impl Bodies {
    /// The bricks of streamed water in no body (not placed), nearest the
    /// anchors first (ties in key order), at most [`SIGHT_FRONT`], when
    /// that water's first sight would not fit the tick's budget
    /// ([`super::SIGHT_PER_TICK`]: its flood and first refresh, a voxel
    /// each); empty when it fits. Built in the kept `sight_buf`.
    pub(super) fn sight_order(&mut self) -> Vec<(i64, BKey)> {
        let t = std::time::Instant::now();
        let room = self.sight().saturating_sub(self.spent);
        let mut out = std::mem::take(&mut self.sight_buf);
        out.clear();
        if fits(&self.loose, &self.placed, room) {
            self.sight_buf = out;
            self.cost.order_walk_ms += ms(t);
            return Vec::new();
        }
        search(
            &self.loose,
            &self.placed,
            &self.anchors,
            SIGHT_FRONT,
            &mut out,
        );
        self.cost.order_walk_ms += ms(t);
        let t = std::time::Instant::now();
        front(&mut out, SIGHT_FRONT);
        self.cost.order_select_ms += ms(t);
        out
    }

    /// The first streamed voxel in no body of the bricks `order` lists
    /// from `*next` on, not in `skip` ([`Bodies::sight_order`]).
    pub(super) fn next_streamed(
        &self,
        order: &[(i64, BKey)],
        next: &mut usize,
        skip: &Cells,
    ) -> Option<IVec3> {
        while let Some(&(_, k)) = order.get(*next) {
            let m = self.loose.get(&k).copied().unwrap_or([0; 8]);
            let p = self.placed.get(&k).copied().unwrap_or([0; 8]);
            let s = skip.get(&k).copied().unwrap_or([0; 8]);
            if let Some(z) = (0..8).find(|&z| m[z] & !p[z] & !s[z] != 0) {
                let r = m[z] & !p[z] & !s[z];
                return Some(voxel_of(unbkey(k), z, r.trailing_zeros()));
            }
            *next += 1;
        }
        None
    }
}

/// Whether the water of `loose` not in `placed` fits `room` (its flood
/// and first refresh, a voxel each); the walk stops at the first brick
/// past it.
fn fits(loose: &Cells, placed: &Cells, room: u64) -> bool {
    let mut placed = placed.iter().peekable();
    let mut streamed = 0u64;
    for (k, m) in loose {
        while placed.next_if(|(p, _)| *p < k).is_some() {}
        let p = match placed.peek() {
            Some((pk, p)) if *pk == k => **p,
            _ => [0; 8],
        };
        streamed += (0..8)
            .map(|z| (m[z] & !p[z]).count_ones() as u64)
            .sum::<u64>();
        if 2 * streamed > room {
            return false;
        }
    }
    true
}

/// `out`'s `front` least by `(distance, key)`, in that order.
pub(super) fn front(out: &mut Vec<(i64, BKey)>, front: usize) {
    let front = front.min(out.len());
    if front < out.len() {
        out.select_nth_unstable(front);
        out.truncate(front);
    }
    out.sort_unstable();
}

/// Brick `k`'s centre's squared distance in voxels to anchor `a`'s chunk
/// centre.
fn distance(a: IVec3, k: BKey) -> i64 {
    let c = unbkey(k).as_i64vec3() * 8 + 4;
    (c - (a.as_i64vec3() * 64 + 32)).length_squared()
}

/// Whether brick mask `m` holds water not in `placed`'s brick `k`.
fn streamed(placed: &Cells, k: &BKey, m: &[u64; 8]) -> bool {
    match placed.get(k) {
        Some(p) => (0..8).any(|z| m[z] & !p[z] != 0),
        None => m.iter().any(|&w| w != 0),
    }
}

/// Into `out` (cleared first), the bricks of `loose` holding water not in
/// `placed`, with their squared distance to the nearest anchor: every one
/// nearer than the `front` nearest's farthest, or all of them.
///
/// Each round takes every brick within a radius, each from its nearest
/// anchor (the first of equals), so once `front` are taken the rest are
/// farther than all of those. A row of key order seen from an anchor is
/// two sides whose bricks grow farther outward, so a round goes on along
/// each side the last left off, and takes the slabs and rows its radius
/// newly reaches.
pub(super) fn search(
    loose: &Cells,
    placed: &Cells,
    anchors: &[IVec3],
    front: usize,
    out: &mut Vec<(i64, BKey)>,
) {
    out.clear();
    if anchors.is_empty() {
        // All at distance 0: the first in key order.
        let s = loose.iter().filter(|(k, m)| streamed(placed, k, m));
        out.extend(s.take(front).map(|(k, _)| (0, *k)));
        return;
    }
    let (Some((lo, _)), Some((hi, _))) = (loose.first_key_value(), loose.last_key_value()) else {
        return;
    };
    let mut seen = 0;
    let mut reach: Vec<Option<(i32, i32)>> = vec![None; anchors.len()];
    let mut slabs: Vec<Slab> = Vec::new();
    let mut sides: Vec<Side> = Vec::new();
    // A ball of `front` bricks of a layer.
    let mut r2 = (64.0 * front as f64 / std::f64::consts::PI) as i64;
    loop {
        for (i, a) in anchors.iter().enumerate() {
            let c = a.as_i64vec3() * 64 + 32;
            let Some(z) = span(c.z, r2, lo.0, hi.0) else {
                continue;
            };
            for bz in fresh(reach[i], z) {
                let mut slab = loose.range((bz, i32::MIN, i32::MIN)..=(bz, i32::MAX, i32::MAX));
                if let Some((first, _)) = slab.next() {
                    let last = slab.next_back().map_or(first.1, |(k, _)| k.1);
                    let dz = (i64::from(bz) * 8 + 4 - c.z).pow(2);
                    slabs.push(Slab {
                        i,
                        z: bz,
                        dz,
                        y: (first.1, last),
                        rows: None,
                    });
                }
            }
            reach[i] = Some(z);
        }
        for s in &mut slabs {
            let c = anchors[s.i].as_i64vec3() * 64 + 32;
            let Some(y) = span(c.y, r2 - s.dz, s.y.0, s.y.1) else {
                continue;
            };
            // The first brick of a row whose centre is at or past the anchor's.
            let mid = (c.x - 4 + 7).div_euclid(8) as i32;
            for by in fresh(s.rows, y) {
                let row = |r: std::ops::RangeInclusive<i32>| {
                    loose.range((s.z, by, *r.start())..=(s.z, by, *r.end()))
                };
                for (it, left) in [
                    (row(i32::MIN..=mid - 1), true),
                    (row(mid..=i32::MAX), false),
                ] {
                    let mut side = Side {
                        it,
                        left,
                        i: s.i,
                        next: None,
                    };
                    side.step(anchors);
                    if side.next.is_some() {
                        sides.push(side);
                    }
                }
            }
            s.rows = Some(y);
        }
        for side in &mut sides {
            while let Some((d, k, m)) = side.next.filter(|e| e.0 <= r2) {
                let nearest = anchors.iter().enumerate().all(|(j, b)| {
                    j == side.i || {
                        let e = distance(*b, *k);
                        e > d || (e == d && j > side.i)
                    }
                });
                if nearest {
                    seen += 1;
                    if streamed(placed, k, m) {
                        out.push((d, *k));
                    }
                }
                side.step(anchors);
            }
        }
        sides.retain(|s| s.next.is_some());
        if seen == loose.len() || out.len() >= front || r2 == i64::MAX {
            return;
        }
        // Coarse while far from the front, then fine: a round's cost is
        // its bricks, the last round's past the front wasted.
        let coarse = if out.len() < front / 8 { r2 } else { 0 };
        r2 = r2.saturating_add(coarse).saturating_add(r2 / 8);
    }
}

/// A z slab of `loose` an anchor's ball reached, and its rows taken.
struct Slab {
    /// The anchor.
    i: usize,
    z: i32,
    /// Its squared distance in z to the anchor's chunk centre.
    dz: i64,
    /// Its rows' y range.
    y: (i32, i32),
    rows: Option<(i32, i32)>,
}

/// One side of a row of `loose` seen from an anchor: its bricks from the
/// anchor outward, the next with its squared distance to the anchor.
struct Side<'a> {
    it: std::collections::btree_map::Range<'a, BKey, [u64; 8]>,
    left: bool,
    i: usize,
    next: Option<(i64, &'a BKey, &'a [u64; 8])>,
}

impl Side<'_> {
    fn step(&mut self, anchors: &[IVec3]) {
        let e = if self.left {
            self.it.next_back()
        } else {
            self.it.next()
        };
        self.next = e.map(|(k, m)| (distance(anchors[self.i], *k), k, m));
    }
}

/// The bricks in `lo..=hi` whose centre `8 b + 4` is within `r2` squared
/// of `c` along an axis.
fn span(c: i64, r2: i64, lo: i32, hi: i32) -> Option<(i32, i32)> {
    if r2 < 0 {
        return None;
    }
    let w = r2.isqrt();
    let a = (c - w - 4 + 7).div_euclid(8).max(i64::from(lo));
    let b = (c + w - 4).div_euclid(8).min(i64::from(hi));
    (a <= b).then_some((a as i32, b as i32))
}

/// The indices of `now` not in `was` (which `now` holds).
fn fresh(was: Option<(i32, i32)>, now: (i32, i32)) -> impl Iterator<Item = i32> {
    let (below, above) = match was {
        Some((a, b)) => (now.0..a, b.saturating_add(1)..now.1.saturating_add(1)),
        None => (now.0..now.1.saturating_add(1), 0..0),
    };
    below.chain(above)
}
