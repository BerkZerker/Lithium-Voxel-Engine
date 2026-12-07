//! Resting sheets out of the solver: after each water step, the
//! water-connected groups of wet spans (joined by any link between two wet
//! spans) left to the bake: every member rests by the
//! reach rule, none fed by or resting on a body, no flux, carry or body
//! link on any face about them, and open at a member to dry ground across
//! an open face (a sheet at rest, not a closed basin, which snaps into one
//! body) or with a member soaking (water lying on porous ground in no pool,
//! whose quiet clock never runs, `soak.rs`: that basin never snaps, it
//! soaks away). A tile all of whose water is in such groups is listed in
//! [`Columns::rested`]; the bake check freezes each alone
//! (`bake/check.rs`), whatever the tiles beside it do, where the group bake
//! joins wet tiles by adjacency and waits for all of them. A body link on a
//! dry span of the tile keeps it in only while it moves water or its body
//! stands the film deep over the opening. Water reaches a frozen tile when
//! it stands higher beside it, across an open face, more than the
//! dead-band, and does not rest itself (resting water gives nothing; a
//! level test alone thawed and froze again the same tiles every second):
//! [`Columns::reached`] lists those tiles for the thaw. Known limit: the
//! rest rule looks for lower ground over the solver's spans only, so water
//! resting beside a frozen tile only because its lower ground lies beyond
//! that tile would wait there.

use rayon::prelude::*;

use super::Columns;
use super::faces::area_peek;
use super::geom::{NONE, area};
use super::layout::Kind;
use super::tile::TKey;
use crate::water::core::fluid::FluidParams;

fn find(uf: &mut [u32], mut x: u32) -> u32 {
    while uf[x as usize] != x {
        let up = uf[uf[x as usize] as usize];
        uf[x as usize] = up;
        x = up;
    }
    x
}

impl Columns {
    /// Fill [`Columns::rested`] from the step just run, in key order.
    pub(super) fn find_rested(&mut self) {
        self.rested.clear();
        let (f, w) = (&self.flat, &self.work);
        let n = f.spans();
        let wet = |i: usize| i < n && w.vol[i] > 0;
        let mut uf: Vec<u32> = (0..n as u32).collect();
        for l in &f.links {
            let (a, b) = (l.a as usize, l.b as usize);
            if wet(a) && wet(b) {
                let (ra, rb) = (find(&mut uf, a as u32), find(&mut uf, b as u32));
                if ra != rb {
                    uf[ra.max(rb) as usize] = ra.min(rb);
                }
            }
        }
        // Per group root: still (every member at rest, nothing moving
        // about it) and open (a member's face to dry ground open under
        // its level, or a member soaking: lying on porous ground in no
        // pool, its quiet clock never runs, `soak.rs`, so the group
        // never snaps and would soak away in the solver) or capped
        // (no member with a free surface, so it never snaps).
        // Each wet span's own part, on the pool over its links (both
        // sides of a link are its two nodes' adjacency); then folded into
        // its root in node order (AND and OR: the order cannot change it).
        let root: Vec<u32> = (0..n as u32).map(|i| find(&mut uf, i)).collect();
        let parts: Vec<(bool, bool, bool)> = (0..n)
            .into_par_iter()
            .map(|s| {
                if !wet(s) {
                    return (true, false, false);
                }
                let mut still = w.rest[s] && !w.fed[s] && f.on_body[s] == NONE;
                let mut open = w.soaks[s];
                for &e in &f.adj[f.adj_start[s] as usize..f.adj_start[s + 1] as usize] {
                    let li = (e >> 1) as usize;
                    let l = &f.links[li];
                    let o = (if e & 1 == 1 { l.a } else { l.b }) as usize;
                    if w.flux[li] != 0 || w.carry[li] != 0 || l.kind == Kind::Side {
                        still = false;
                    } else if !open
                        && o < n
                        && !wet(o)
                        && matches!(l.kind, Kind::X | Kind::Z)
                        && area_peek(l.y_lo, &l.faces, w.level[s], &w.layer[li]).0 > 0
                    {
                        open = true;
                    }
                }
                (still, open, f.geo[s].free_at(w.level[s]))
            })
            .collect();
        let mut still = vec![true; n];
        let mut open = vec![false; n];
        let mut free = vec![false; n];
        for (i, &(st, op, fr)) in parts.iter().enumerate() {
            if wet(i) {
                let r = root[i] as usize;
                still[r] &= st;
                open[r] |= op;
                free[r] |= fr;
            }
        }
        // Tiles, in the form's order: wet, and all their water in such
        // groups.
        let mut tiles: Vec<(TKey, bool, bool)> = Vec::new();
        for (i, &r) in root.iter().enumerate() {
            let k = f.keys[i].0;
            if tiles.last().is_none_or(|t| t.0 != k) {
                tiles.push((k, false, true));
            }
            let t = tiles.last_mut().expect("pushed above");
            if wet(i) {
                let r = r as usize;
                t.1 = true;
                t.2 &= still[r] && (open[r] || !free[r]);
            }
        }
        self.rested
            .extend(tiles.iter().filter(|t| t.1 && t.2).map(|t| t.0));
        self.rested.sort_unstable();
    }

    /// Fill [`Columns::reached`] after the step's arrays are stored, in
    /// key order (see the module docs).
    pub(super) fn find_reached(&mut self, p: &FluidParams) {
        self.reached.clear();
        let (f, w) = (&self.flat, &self.work);
        let rests = |k: &(TKey, u8, u8)| f.keys.binary_search(k).ok().is_some_and(|i| w.rest[i]);
        // Tile links belong to the lower x/z side: a frozen tile's own
        // and its two lower neighbours' toward it.
        let active = |n: (i32, i32)| self.tiles.get(&n).is_some_and(|t| !t.frozen);
        for (&k, t) in self.tiles.iter().filter(|(_, t)| t.frozen) {
            // Only a link to a tile in the solver can reach it.
            if ![
                (k.0, k.1 - 1),
                (k.0, k.1 + 1),
                (k.0 - 1, k.1),
                (k.0 + 1, k.1),
            ]
            .into_iter()
            .any(active)
            {
                continue;
            }
            let own = t.links.iter().map(|l| (k, l));
            let lower = [(k.0, k.1 - 1), (k.0 - 1, k.1)].into_iter().flat_map(|n| {
                self.tiles.get(&n).into_iter().flat_map(move |o| {
                    o.links
                        .iter()
                        .filter(move |l| l.b.0 == k)
                        .map(move |l| (n, l))
                })
            });
            for (owner, l) in own.chain(lower) {
                if l.neck {
                    continue;
                }
                let (Some(lo), Some(hi)) = (self.tiles.get(&owner), self.tiles.get(&l.b.0)) else {
                    continue;
                };
                if lo.frozen == hi.frozen {
                    continue;
                }
                let a = &lo.cells[l.a.0 as usize][l.a.1 as usize];
                let b = &hi.cells[l.b.1 as usize][l.b.2 as usize];
                let (active, frozen, key) = if lo.frozen {
                    (b, a, l.b)
                } else {
                    (a, b, (owner, l.a.0, l.a.1))
                };
                if active.volume > 0
                    && active.level > frozen.level + p.dead_band as i64
                    && area(l.y_lo, &l.faces, active.level).0 > 0
                    && !rests(&key)
                {
                    self.reached.push(k);
                }
            }
        }
        self.reached.sort_unstable();
        self.reached.dedup();
    }
}
