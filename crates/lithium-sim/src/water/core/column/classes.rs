//! Per-tile time classes: each water step, a tile takes as few substeps as
//! its own CFL allows, `K / 2^j` of the step's `K` (the count its fastest
//! tile needs, `solve::substeps`), and a tile whose water is still runs
//! none (asleep: class infinity).
//!
//! - **A tile's need** is the shallow-water CFL count over its own wet
//!   spans (`√(g h)`) and the faces touching it (`|u| + √(g h)`), the
//!   rule `solve::substeps` applies to the whole form.
//! - **Asleep:** every face of the tile carries no flux and no carry and
//!   its two sides stand within the dead-band (or the giving side under
//!   the holding depth over the sill): the face law gives nothing, so its
//!   substeps would move nothing. It wakes the step its water moves.
//! - **A face runs at the finer of its two tiles' counts** (a body link
//!   at its span's), every `K / k` substeps with the time step `1 / k`;
//!   a span is updated at its finest face's rate. The passes visit every
//!   entry and skip those not running (a skip costs a compare).
//! - **A tile with a wet span on a body or in a stack** never sleeps (water
//!   moves in its cells each substep); a body's link keeps its tile awake
//!   while the body or the span stands over the opening's sill (over the
//!   span's floor, for water falling in). Every transfer is one face's,
//!   applied to both sides at once, so the mass stays exact whatever the
//!   classes (the conservative subcycling of: the shared face carries the
//!   fine rate's fluxes).
//! - **Units.** A face's flux is kept per its own substep during the
//!   step; at the step's end every face is rescaled to the step's `K`
//!   (`m k / K`, the Q16 momentum, truncated toward zero), so everything
//!   after a step reads one unit, as before the classes.
//!
//! When every awake tile needs `K` the step runs exactly as without
//! classes (one class, every face every substep).

use glam::IVec3;
use rayon::prelude::*;

use super::faces::area_peek;
use super::geom::NONE;
use super::law::wave_speed;
use super::layout::{Flat, Kind};
use super::solve::{MAX_SUBSTEPS, Work};
use crate::water::FILL;
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;
const Q: i64 = 1 << 16;

/// The step's classes (see the module docs), planned every water step;
/// the arrays are reused.
#[derive(Debug, Default)]
pub(crate) struct Classes {
    /// The step's substep count.
    pub(crate) k: u32,
    /// Per link: its substeps this step (0: asleep).
    pub(crate) link: Vec<u32>,
    /// Per node: its finest link's (a body node: `k`).
    pub(crate) node: Vec<u32>,
    /// Per stack of [`Flat::stacks`]: its finest node's.
    pub(crate) stack: Vec<u32>,
    /// Every link runs every substep (the step as without classes).
    pub(crate) uniform: bool,
    /// Tiles asleep this step.
    pub(crate) asleep: u32,
    /// Per [`CHUNK`] links, per [`CHUNK`] nodes: the finest class among
    /// them (a substep's passes skip a run of entries none of which runs).
    pub(crate) link_chunk: Vec<u32>,
    pub(crate) node_chunk: Vec<u32>,
    /// Per span: held by the budget this step (it and its faces run no
    /// substep, its snap clock stops); meaningful while `held > 0`.
    pub(crate) frozen: Vec<bool>,
    /// Spans the budget holds this step.
    pub(crate) held: u32,
    /// Per span: its tile's ordinal; per tile: its need, its count.
    span_tile: Vec<u32>,
    tile: Vec<u32>,
    /// Per tile: whether it may sleep.
    still: Vec<bool>,
    /// The budget's scratch, reused.
    scratch: HoldScratch,
    /// Per span, per link: its need this step (the plan's scratch).
    span_need: Vec<u32>,
    link_need: Vec<(u32, bool)>,
}

/// The budget's hold for one water step (`budget.rs`): the players' chunks,
/// the step's number, the work cap and the near radius.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hold<'a> {
    pub(crate) anchors: &'a [IVec3],
    pub(crate) now: u64,
    pub(crate) cap: u32,
    pub(crate) near_m: u32,
}

/// Entries per run the substeps skip whole when none of them runs.
pub(crate) const CHUNK: usize = 256;

/// The most turns a held group waits between two of its steps.
pub(crate) const MAX_HOLD: u64 = 16;

#[derive(Debug, Default)]
struct HoldScratch {
    uf: Vec<u32>,
    work: Vec<u64>,
    dist: Vec<i64>,
    band: Vec<u32>,
    tile_dist: Vec<i64>,
    order: Vec<(i64, u32)>,
    /// Per link: it joins its two spans' groups.
    joins: Vec<bool>,
}

/// Fewest faces a pool task judges ([`Classes::hold`]).
const JOIN_GRAIN: usize = 1024;

fn find(uf: &mut [u32], mut x: u32) -> u32 {
    while uf[x as usize] != x {
        let up = uf[uf[x as usize] as usize];
        uf[x as usize] = up;
        x = up;
    }
    x
}

fn union(uf: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(uf, a), find(uf, b));
    if ra != rb {
        uf[ra.max(rb) as usize] = ra.min(rb);
    }
}

/// The CFL count for a characteristic speed `c` (Q16 voxels a step) at
/// `p`'s cell size.
pub(crate) fn count_for(c: i64, p: &FluidParams) -> u32 {
    let per = (p.cfl_per_mille.max(1) as i128) * (p.cell_voxels.max(1) as i128) * Q as i128;
    let k = ((1000 * c as i128 + per - 1) / per).max(1);
    (k as u32).min(MAX_SUBSTEPS)
}

/// The step's substep count for a CFL count `k`: split into classes, a
/// count rounds up to a power of two, so every tile can take `k / 2^j` down
/// to one substep (an odd count, 9 or 11, left every tile at the step's
/// count: 49,000 spans of a TFL flood at 9 substeps cost 41 ms a step,
/// against 8 ms at 16 split).
pub(crate) fn step_count(k: u32, p: &FluidParams) -> u32 {
    if k >= p.classes_from.max(2) {
        k.next_power_of_two().min(MAX_SUBSTEPS)
    } else {
        k
    }
}

/// The fewest substeps `k / 2^j` (`2^j` dividing `k`) at least `need`.
fn class_of(k: u32, need: u32) -> u32 {
    let mut c = k.max(1);
    while c.is_multiple_of(2) && c / 2 >= need.max(1) {
        c /= 2;
    }
    c
}

impl Classes {
    /// Compute the CFL needs once for both the global step count and
    /// the per-tile classes. The borrowed state must stay unchanged
    /// until `plan_prepared` consumes these arrays.
    pub(crate) fn needs(&mut self, f: &Flat, w: &Work, p: &FluidParams) -> u32 {
        let n = f.spans();
        // Each wet span's and each face's need in parallel, gathered
        // per tile after in order (a max: the same in any order).
        self.span_need.clear();
        self.span_need.par_extend((0..n).into_par_iter().map(|i| {
            if w.vol[i] > 0 {
                count_for(wave_speed(w.level[i] - f.geo[i].floor as i64 * F, p, 1), p)
            } else {
                0
            }
        }));
        let kk = w.substeps.max(1) as i64;
        let film = p.film.max(0) as i64;
        self.link_need.clear();
        self.link_need
            .par_extend(f.links.par_iter().enumerate().map(|(l, fl)| {
                let (a, wd) = w.area[l];
                let need = if a > 0 && wd > 0 {
                    // Per step (the fluxes are per substep of `kk`).
                    let u = w.flux[l].abs() * kk * Q / a;
                    count_for(
                        match fl.kind {
                            Kind::Down => u,
                            _ => u + wave_speed(a / wd as i64, p, 1),
                        },
                        p,
                    )
                } else {
                    1
                };
                // A face the law would leave at rest.
                let (la, lb) = (w.level[fl.a as usize], w.level[fl.b as usize]);
                let sill = fl.sill as i64 * F;
                let at_rest = w.flux[l] == 0
                    && w.carry[l] == 0
                    && match fl.kind {
                        Kind::X | Kind::Z => {
                            // Within the dead-band, the higher side no more
                            // than its last film over the sill (over a
                            // drop, the lower side under it: the law keeps
                            // that film), no water on the higher side (a
                            // dry span standing at the level of the body
                            // under it, the limiter passes nothing out of
                            // it).
                            let hi = if la >= lb { fl.a } else { fl.b } as usize;
                            (w.rest[fl.a as usize] && w.rest[fl.b as usize])
                                || (la - lb).abs() < p.dead_band as i64
                                || la.max(lb) <= sill
                                || (la.min(lb) < sill && la.max(lb) - sill < film)
                                || w.vol[hi] <= 0
                        }
                        // A body's opening with neither side over its sill,
                        // or the body over it by less than the film it
                        // keeps there (the law passes nothing); a body
                        // over a span standing under its floor.
                        Kind::Side => la.max(lb) <= sill || (la > lb && la - sill < film),
                        Kind::Down => la <= fl.y_lo as i64 * F,
                    };
                (need, at_rest)
            }));

        self.span_need
            .iter()
            .copied()
            .chain(self.link_need.iter().map(|&(need, _)| need))
            .max()
            .unwrap_or(1)
            .max(1)
    }

    /// Plan the step of `k` substeps from the state in `w` (levels fresh,
    /// fluxes per substep of `w.substeps`): see the module docs. With
    /// `hold`, the budget holds the farthest groups when the step's work
    /// would pass its cap (`Classes::hold`).
    pub(crate) fn plan_prepared(
        &mut self,
        f: &Flat,
        w: &Work,
        p: &FluidParams,
        k: u32,
        hold: Option<Hold<'_>>,
    ) {
        let n = f.spans();
        self.k = k.max(1);
        let k = self.k;
        // Tiles: the flat form's spans run tile by tile.
        self.span_tile.clear();
        let mut tiles = 0u32;
        for i in 0..n {
            if i > 0 && f.keys[i].0 != f.keys[i - 1].0 {
                tiles += 1;
            }
            self.span_tile.push(tiles);
        }
        let nt = if n == 0 { 0 } else { tiles as usize + 1 };
        self.tile.clear();
        self.tile.resize(nt, 1);
        self.still.clear();
        self.still.resize(nt, true);
        let split = k >= p.classes_from.max(2);
        for i in 0..n {
            let t = self.span_tile[i] as usize;
            self.tile[t] = self.tile[t].max(self.span_need[i]);
        }
        // Each span's links, on the pool over its adjacency (max and
        // AND: the order cannot change them), then folded per tile.
        let link_need = &self.link_need;
        let about: Vec<(u32, bool)> = (0..n)
            .into_par_iter()
            .map(|s| {
                f.adj[f.adj_start[s] as usize..f.adj_start[s + 1] as usize]
                    .iter()
                    .fold((0, true), |(m, r), &e| {
                        let (need, at_rest) = link_need[(e >> 1) as usize];
                        (m.max(need), r && at_rest)
                    })
            })
            .collect();
        for (s, &(need, at_rest)) in about.iter().enumerate() {
            let t = self.span_tile[s] as usize;
            self.tile[t] = self.tile[t].max(need);
            self.still[t] &= at_rest;
        }
        // A span on a body or in a stack moves water in its cell each
        // substep: its tile stays awake.
        for i in 0..n {
            if w.vol[i] > 0 && (f.on_body[i] != NONE || f.parent[i] != NONE) {
                self.still[self.span_tile[i] as usize] = false;
            }
        }
        for t in 0..nt {
            self.tile[t] = if self.still[t] {
                0
            } else if split {
                class_of(k, self.tile[t])
            } else {
                k
            };
        }
        self.asleep = self.tile.iter().filter(|&&c| c == 0).count() as u32;
        self.held = 0;
        if let Some(h) = hold {
            self.hold(f, w, &h);
        }
        let held = self.held > 0;
        let frozen = |s: u32| held && (s as usize) < n && self.frozen[s as usize];
        let tile_of = |s: u32| -> u32 {
            if (s as usize) < n {
                self.tile[self.span_tile[s as usize] as usize]
            } else {
                0
            }
        };
        self.link.clear();
        self.link.par_extend(f.links.par_iter().map(|l| {
            if frozen(l.a) || frozen(l.b) {
                0
            } else {
                tile_of(l.a).max(tile_of(l.b))
            }
        }));
        // Each node's class: its tile's (a body's the step's), at least
        // its links', on the pool over its adjacency.
        let link = &self.link;
        self.node.clear();
        self.node
            .par_extend((0..f.nodes()).into_par_iter().map(|i| {
                let own = if i >= n {
                    k
                } else if frozen(i as u32) {
                    0
                } else {
                    self.tile[self.span_tile[i] as usize]
                };
                f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                    .iter()
                    .fold(own, |c, &e| c.max(link[(e >> 1) as usize]))
            }));
        self.stack.clear();
        self.stack.extend(f.stacks.iter().map(|&(a, b)| {
            if (a..b).any(&frozen) {
                0
            } else {
                (a..b).map(|i| self.node[i as usize]).max().unwrap_or(0)
            }
        }));
        self.uniform = self.link.iter().all(|&c| c == k) && self.node.iter().all(|&c| c == k);
        let most = |v: &[u32]| v.iter().copied().max().unwrap_or(0);
        self.link_chunk.clear();
        self.link_chunk.extend(self.link.chunks(CHUNK).map(most));
        self.node_chunk.clear();
        self.node_chunk.extend(self.node.chunks(CHUNK).map(most));
    }

    /// Whether no link of run `c` ([`CHUNK`] links) runs at a substep of
    /// rate `thr`.
    pub(crate) fn links_idle(&self, c: usize, thr: u32) -> bool {
        self.link_chunk.get(c).is_some_and(|&m| m < thr)
    }

    /// Whether no node of run `c` runs at a substep of rate `thr`.
    pub(crate) fn nodes_idle(&self, c: usize, thr: u32) -> bool {
        self.node_chunk.get(c).is_some_and(|&m| m < thr)
    }

    /// The budget's hold (`budget.rs`), after the tiles' classes: when the
    /// step's work (each span at its tile's class) would pass `h.cap`, the
    /// wet groups (spans joined by faces open under their water, and
    /// stacks) whose nearest tile lies past `h.near_m` from every anchor
    /// are held, the farthest first (ties by the group's lowest span),
    /// until what is left runs at most half the cap. The held groups take
    /// turns: `m` turns (the held work over half the cap, 2 to
    /// [`MAX_HOLD`]), each group in the turn its share of the held work in
    /// that order falls in, and a group runs only at the steps of its turn
    /// (`now % m`): far water runs `m` times slower while the near water is
    /// busy, every fill unit where it was.
    fn hold(&mut self, f: &Flat, w: &Work, h: &Hold<'_>) {
        let n = f.spans();
        let cap = h.cap as u64;
        if cap == 0 || n == 0 {
            return;
        }
        let work: u64 = self.span_tile[..n]
            .iter()
            .map(|&t| self.tile[t as usize] as u64)
            .sum();
        if work <= cap {
            return;
        }
        let keep = (cap / 2).max(1);
        let near = h.near_m as i64 * 16;
        let near2 = near * near;
        let s = &mut self.scratch;
        s.tile_dist.clear();
        for i in 0..n {
            if i == 0 || f.keys[i].0 != f.keys[i - 1].0 {
                s.tile_dist.push(crate::water::core::budget::tile_dist2(
                    f.keys[i].0,
                    h.anchors,
                ));
            }
        }
        // A group is held only when a tile of it lies past the near radius:
        // with no wet span in such a tile no group is.
        let wet = |i: u32| (i as usize) < n && w.vol[i as usize] > 0;
        if !(0..n as u32)
            .any(|i| wet(i) && s.tile_dist[self.span_tile[i as usize] as usize] > near2)
        {
            return;
        }
        // Which faces join their spans, on the pool (129, 000 faces' open
        // areas took most of 6 ms a step on one thread); the groups' roots
        // are their lowest spans whatever the union order.
        s.joins.clear();
        s.joins
            .par_extend(
                f.links
                    .par_iter()
                    .enumerate()
                    .with_min_len(JOIN_GRAIN)
                    .map(|(i, l)| {
                        matches!(l.kind, Kind::X | Kind::Z)
                            && wet(l.a)
                            && wet(l.b)
                            && area_peek(
                                l.y_lo,
                                &l.faces,
                                w.level[l.a as usize].max(w.level[l.b as usize]),
                                &w.layer[i],
                            )
                            .0 > 0
                    }),
            );
        s.uf.clear();
        s.uf.extend(0..n as u32);
        for (l, &j) in f.links.iter().zip(&s.joins) {
            if j {
                union(&mut s.uf, l.a, l.b);
            }
        }
        for &c in &f.children {
            let p = f.parent[c as usize];
            if wet(c) && wet(p) {
                union(&mut s.uf, c, p);
            }
        }
        s.work.clear();
        s.work.resize(n, 0);
        s.dist.clear();
        s.dist.resize(n, i64::MAX);
        for i in 0..n as u32 {
            if !wet(i) {
                continue;
            }
            let r = find(&mut s.uf, i) as usize;
            let t = self.span_tile[i as usize] as usize;
            s.work[r] += self.tile[t] as u64;
            s.dist[r] = s.dist[r].min(s.tile_dist[t]);
        }
        s.order.clear();
        for r in 0..n {
            if s.work[r] > 0 && s.uf[r] == r as u32 && s.dist[r] > near2 {
                s.order.push((s.dist[r], r as u32));
            }
        }
        s.order
            .sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let mut left = work;
        let mut picked = 0;
        for &(_, r) in &s.order {
            if left <= keep {
                break;
            }
            left = left.saturating_sub(s.work[r as usize]);
            picked += 1;
        }
        s.order.truncate(picked);
        let total: u64 = s.order.iter().map(|&(_, r)| s.work[r as usize]).sum();
        if total == 0 {
            return;
        }
        let m = total.div_ceil(keep).clamp(2, MAX_HOLD);
        let turn = (h.now % m) as u32;
        s.band.clear();
        s.band.resize(n, u32::MAX);
        let mut before = 0u64;
        for &(_, r) in &s.order {
            s.band[r as usize] = (before as u128 * m as u128 / total as u128) as u32;
            before += s.work[r as usize];
        }
        self.frozen.clear();
        self.frozen.resize(n, false);
        let mut held = 0;
        for i in 0..n as u32 {
            if wet(i) {
                let b = s.band[find(&mut s.uf, i) as usize];
                if b != u32::MAX && b != turn {
                    self.frozen[i as usize] = true;
                    held += 1;
                }
            }
        }
        self.held = held;
    }

    /// Whether span `i` is held this step.
    pub(crate) fn is_frozen(&self, i: usize) -> bool {
        self.held > 0 && self.frozen.get(i).copied().unwrap_or(false)
    }

    /// The least rate active at substep `s` of the step: a face of `c`
    /// substeps runs at the substeps `s` that `k / c` divides.
    pub(crate) fn threshold(&self, s: u32) -> u32 {
        if s == 0 {
            return 1;
        }
        let j = s.trailing_zeros().min(self.k.trailing_zeros());
        self.k >> j
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_rested_heads_sleep_even_when_their_levels_differ() {
        use super::super::tests::{T, v};
        let p = FluidParams::default();
        let mut t = T::new(&[], 1, p);
        t.pour(v(0, 0, 0), v(32, 1, 32));
        t.run(1);
        let (f, w) = (&t.c.flat, &mut t.c.work);
        // Populate the existing floor geometry with alternating heads.
        // No donor can pass water out under depth-limited rest; the level difference
        // alone must not force every tile through solver substeps.
        for (i, g) in f.geo.iter().take(f.spans()).enumerate() {
            let depth = if i % 2 == 0 { F / 2 } else { 3 * F / 4 };
            w.level[i] = g.floor as i64 * F + depth;
            w.vol[i] = g.volume_at(w.level[i]);
        }
        w.flux.fill(0);
        w.carry.fill(0);
        super::super::rest::mark(f, w, &p);
        assert!(w.rest.iter().take(f.spans()).all(|r| *r));
        let mut classes = Classes::default();
        let need = classes.needs(f, w, &p);
        classes.plan_prepared(f, w, &p, step_count(need, &p), None);
        assert!(classes.link.iter().all(|k| *k == 0));
        assert!(classes.node.iter().all(|k| *k == 0));
        // Without the rest flags these same unequal heads must wake.
        w.rest.fill(false);
        let need = classes.needs(f, w, &p);
        classes.plan_prepared(f, w, &p, step_count(need, &p), None);
        assert!(classes.link.iter().any(|k| *k > 0));
    }

    #[test]
    fn classes_divide_the_step() {
        assert_eq!(class_of(16, 1), 1);
        assert_eq!(class_of(16, 3), 4);
        assert_eq!(class_of(16, 16), 16);
        assert_eq!(class_of(12, 2), 3);
        assert_eq!(class_of(12, 4), 6);
        assert_eq!(class_of(3, 1), 3);
        let c = Classes {
            k: 12,
            ..Classes::default()
        };
        // Substep 0: all; 6: 6 and 12; 4: 3, 6 and 12; odd: 12 only.
        assert_eq!(c.threshold(0), 1);
        assert_eq!(c.threshold(6), 6);
        assert_eq!(c.threshold(4), 3);
        assert_eq!(c.threshold(8), 3);
        assert_eq!(c.threshold(5), 12);
    }
}
