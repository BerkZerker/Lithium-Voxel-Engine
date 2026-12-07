//! The moving water's smooth surface for the renderer ("The surface";
//! presentation only): from the flow snapshot's wet spans, a height page
//! ([`lithium_core::water::HeightPage`]) per brick their surface shows in.
//!
//! Per span ([`surface`]): its virtual neighbour levels, its estimate of
//! the surface at its four corners and its slope; a corner's height is
//! the mean of the estimates of the spans around it, so connected cells
//! meet. Each corner also carries the span's height of the last build
//! (matched by tile, cell and floor): a new span rises from its floor, a
//! span that is gone is drawn once more sinking to its floor. A snapshot
//! built again (a new look) blends from what its first build did
//! ([`Heights::again`]). Where a fall stream pours over a cell edge now,
//! the corners there draw down to its sheet's top ([`lips`]). The pages
//! ([`pages`]) are written in groups of whole tiles (a brick lies in one
//! tile), in parallel in the tick, and merged in brick key order.

use lithium_core::water::HeightPage;
use rayon::prelude::*;

use self::lips::Lips;
use self::pages::{Paged, Patch};
use self::surface::{Corners, Own};
use super::column::flow::SpanFlow;
use super::column::tile::{self, TKey};
use super::flow::ArcFlow;
use super::present::adjacent::Adjacent;
use crate::state::BrickKey;
use crate::water::FILL;

const F: i64 = FILL as i64;
/// A span's key across builds: its tile, cell and floor.
type SpanKey = (TKey, u8, i32);

/// `a / b` rounded to nearest (halves up), `b > 0`.
fn round_div(a: i64, b: i64) -> i64 {
    (a + b / 2).div_euclid(b)
}

/// Scratch of the surface and the last build's corner heights, kept
/// between ticks.
#[derive(Debug, Default)]
pub(crate) struct Heights {
    /// Per span: its own corner estimates and rise ([`surface::estimate`]).
    own: Vec<Own>,
    /// Per span: its final corner heights, slopes and foam.
    now: Vec<Corners>,
    /// The corner points streams pour over now, and their caps.
    lips: Lips,
    /// Per span: its corner heights a build before.
    before: Vec<[i64; 4]>,
    /// The spans' keys and indices, key order.
    keys: Vec<(SpanKey, u32)>,
    /// The last build's spans' keys and final corner heights, key order.
    last: Vec<(SpanKey, [i64; 4])>,
    /// What the last build blended from (its `last`), for
    /// [`Heights::again`].
    prior: Vec<(SpanKey, [i64; 4])>,
    /// The last build's spans gone from this one, key order.
    ghosts: Vec<(SpanKey, [i64; 4])>,
    /// The pages of each group of tiles.
    groups: Vec<Paged>,
    /// Per group and one more: its first span.
    bounds: Vec<usize>,
    /// The bricks by key: the key, the group, the brick's index there.
    order: Vec<(BrickKey, u32, u32)>,
    /// The pages, brick key order, a brick's in chain order.
    out: Vec<(BrickKey, HeightPage)>,
}

impl Heights {
    /// Forget the last build (a reset or a restore: nothing to blend from).
    pub(crate) fn reset(&mut self) {
        self.last.clear();
        self.prior.clear();
    }

    /// The next build is of the last build's snapshot again (a new look):
    /// it blends from what the last build blended from, not from itself
    /// (which would stand the surface still for a tick).
    pub(crate) fn again(&mut self) {
        self.last.clone_from(&self.prior);
    }

    /// The pages in brick key order, a brick's pages consecutive in chain
    /// order (words 16 and 17, the links, are left 0: the layout fills
    /// them).
    pub(crate) fn pages(&self) -> &[(BrickKey, HeightPage)] {
        &self.out
    }

    /// Build the pages of `spans` (wet, key order) whose neighbours are
    /// `adjacent` (built for the same spans); `foam[i]` is span i's foam
    /// (0..=255, [`super::present::span_foam`]); `arcs`: the snapshot's
    /// streams (their lips). In up to `groups` runs of whole tiles (more
    /// than one: in parallel on the current rayon pool).
    pub(super) fn build_in(
        &mut self,
        spans: &[SpanFlow],
        adjacent: &Adjacent,
        foam: &[u8],
        arcs: &[ArcFlow],
        groups: usize,
    ) {
        let par = groups > 1;
        let n = spans.len();
        debug_assert_eq!(adjacent.sides.len(), n, "adjacent built for these spans");
        debug_assert_eq!(
            adjacent.near_span.len(),
            n,
            "adjacent built for these spans"
        );
        debug_assert_eq!(foam.len(), n, "a foam per span");
        self.own.clear();
        self.own.resize(n, ([0; 4], [0; 2]));
        each(&mut self.own, par, |i, o| {
            *o = surface::estimate(spans[i].level, adjacent.sides[i]);
        });
        self.now.clear();
        self.now.resize(n, ([0; 4], [(0, 0); 4], [0; 4]));
        self.lips.build(arcs);
        let (own, lips) = (&self.own, &self.lips);
        each(&mut self.now, par, |i, o| {
            *o = surface::corners(i, adjacent, own, foam);
            lips.lower(&spans[i], o);
        });

        // The heights a build before, and the spans gone since.
        self.keys.clear();
        let key = |s: &SpanFlow| (s.tile, s.cell, s.floor);
        self.keys
            .extend(spans.iter().enumerate().map(|(i, s)| (key(s), i as u32)));
        self.keys.sort_unstable();
        self.before.clear();
        self.before.resize(n, [0; 4]);
        let last = &self.last;
        each(&mut self.before, par, |i, b| {
            let k = key(&spans[i]);
            *b = match last.binary_search_by_key(&k, |e| e.0) {
                Ok(j) => last[j].1,
                Err(_) => [i64::from(k.2) * F; 4],
            };
        });
        self.ghosts.clear();
        let keys = &self.keys;
        let gone = |e: &&(SpanKey, [i64; 4])| keys.binary_search_by_key(&e.0, |k| k.0).is_err();
        self.ghosts.extend(self.last.iter().filter(gone));

        self.group_bounds(spans, groups);
        let g = self.bounds.len() - 1;
        if self.groups.len() < g {
            self.groups.resize_with(g, Paged::default);
        }
        let (bounds, now, before, ghosts) = (&self.bounds, &self.now, &self.before, &self.ghosts);
        let group = |(gi, paged): (usize, &mut Paged)| {
            paged.clear();
            let (from, to) = (bounds[gi], bounds[gi + 1]);
            for (i, s) in spans.iter().enumerate().take(to).skip(from) {
                let (x, z) = tile::origin(s.tile, s.cell);
                let base = i64::from(s.floor) * F;
                let sides = adjacent.sides[i].map(|l| l.unwrap_or(base));
                paged.place(&Patch {
                    x,
                    z,
                    floor: s.floor,
                    now: now[i].0,
                    before: before[i],
                    slope: now[i].1,
                    foam: now[i].2,
                    sides_lo: sides.into_iter().min().unwrap_or(base),
                });
            }
            // The gone spans of the group's tiles, after its spans (the
            // same order whatever the groups).
            let lo = (gi > 0).then(|| spans[from].tile);
            let hi = (gi + 1 < g).then(|| spans[to].tile);
            let start = lo.map_or(0, |l| ghosts.partition_point(|e| e.0.0 < l));
            let end = hi.map_or(ghosts.len(), |h| ghosts.partition_point(|e| e.0.0 < h));
            for &((t, cell, floor), was) in &ghosts[start..end] {
                let (x, z) = tile::origin(t, cell);
                let base = i64::from(floor) * F;
                paged.place(&Patch {
                    x,
                    z,
                    floor,
                    now: [base; 4],
                    before: was,
                    slope: [(0, 0); 4],
                    foam: [0; 4],
                    sides_lo: base,
                });
            }
        };
        let paged = &mut self.groups[..g];
        if par {
            paged.par_iter_mut().enumerate().for_each(group);
        } else {
            paged.iter_mut().enumerate().for_each(group);
        }

        // Merge in brick key order (a brick lies in one tile, so in one
        // group).
        self.order.clear();
        for (gi, p) in self.groups[..g].iter().enumerate() {
            let at = p.keys.iter().enumerate();
            self.order
                .extend(at.map(|(b, &k)| (k, gi as u32, b as u32)));
        }
        if par {
            self.order.par_sort_unstable();
        } else {
            self.order.sort_unstable();
        }
        self.out.clear();
        for &(k, gi, b) in &self.order {
            let p = &self.groups[gi as usize];
            let mut at = p.first[b as usize];
            while at != u32::MAX {
                self.out.push((k, p.pages[at as usize]));
                at = p.next[at as usize];
            }
        }

        // This build's heights for the next (gone spans are not kept).
        std::mem::swap(&mut self.last, &mut self.prior);
        self.last.clear();
        let now = &self.now;
        self.last
            .extend(self.keys.iter().map(|&(k, i)| (k, now[i as usize].0)));
    }

    /// Split `spans` into up to `groups` runs of whole tiles: `bounds`
    /// holds each run's first span and one more.
    fn group_bounds(&mut self, spans: &[SpanFlow], groups: usize) {
        let bounds = &mut self.bounds;
        bounds.clear();
        bounds.push(0);
        for g in 1..groups {
            let mut b = (g * spans.len() / groups).max(bounds[g - 1] + 1);
            while b < spans.len() && spans[b].tile == spans[b - 1].tile {
                b += 1;
            }
            if b >= spans.len() {
                break;
            }
            bounds.push(b);
        }
        bounds.push(spans.len());
    }
}

/// Run `f` on every item of `v` with its index (`par`: on the current
/// rayon pool).
fn each<T: Send>(v: &mut [T], par: bool, f: impl Fn(usize, &mut T) + Sync + Send) {
    if par {
        v.par_iter_mut()
            .enumerate()
            .with_min_len(256)
            .for_each(|(i, t)| f(i, t));
    } else {
        v.iter_mut().enumerate().for_each(|(i, t)| f(i, t));
    }
}

mod lips;
mod pages;
mod surface;
#[cfg(test)]
mod tests;
