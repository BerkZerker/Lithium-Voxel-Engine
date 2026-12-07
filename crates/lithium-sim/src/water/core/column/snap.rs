//! The snap (column -> body; step 6, water-math §24): a connected
//! group of wet spans that has stayed quiet for the snap time leaves the
//! columns as still water. Its lake level is solved over the group's own
//! open voxels (the largest level whose open volume holds no more than the
//! group's fill: the lake-level equation, here solved by bisection on the
//! spans' exact `V(η)` tables), its open voxels under that level are what
//! the world is to hold, and its fill, exactly, is the new body's volume
//! (the body's refresh then merges it with the bodies its water touches and
//! spreads, spills or levels it as a body does). A sheet's partial top
//! layer gathers into whole voxels instead (`gather.rs`); the group's
//! peeling, lake level and rest split are `snap_group.rs`.

use std::collections::BTreeMap;

use lithium_core::World;
use rayon::prelude::*;

use super::Columns;
use super::gather::{self, touched_body};
use super::geom::{NONE, SpanGeom, area};
use super::layout::{self, FLink, Flat, Kind, Src};
use super::snap_group::{Peel, joins, peel, rest_split, union};
use super::solve::{Work, sheet_held_at_lip};
use super::tile::{TKey, cell_of, origin, sub_of, tile_of};
use crate::water::FILL;
use crate::water::Ledger;
use crate::water::core::body::Bodies;
use crate::water::core::body::flood::{Cells, Reader};
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

/// A group of column spans taken out of the columns as still water.
#[derive(Debug, Clone)]
pub(crate) struct Snap {
    /// The voxels to write as water: the group's open voxels under its
    /// lake level.
    pub(crate) cells: Cells,
    /// The fill the body takes: the group's.
    pub(crate) fill: i64,
    /// The body it touches, which takes the fill with no voxel written
    /// (water too thin for a fill unit a sub-column beside a body).
    pub(crate) into: Option<u32>,
}

pub(super) fn find(uf: &mut [u32], mut x: u32) -> u32 {
    while uf[x as usize] != x {
        let up = uf[uf[x as usize] as usize];
        uf[x as usize] = up;
        x = up;
    }
    x
}

/// The spans joining a body (a flooded passage is part of its body): closed
/// above with no parent and wet, linked to a body (a side or floor opening)
/// whose level stands over their ceiling, or full to their ceiling under
/// that level and joined through open faces to such a span. They are under
/// the body's pressure, which the columns do not carry (a full span stands
/// at its top), so they snap into the body whatever they are doing (the air
/// left in one escapes) and its level reaches past them: the body's outlet
/// moves to their far side.
fn joining(f: &Flat, w: &Work) -> Vec<bool> {
    let n = f.spans();
    let closed = |i: usize| !f.geo[i].open_above && f.parent[i] == NONE && w.vol[i] > 0;
    let full = |i: usize| closed(i) && w.vol[i] >= f.geo[i].capacity();
    // The highest level pressing on each span (`i64::MIN`: none). A full
    // span joins only under that level: one standing over it is a tube over
    // a crest whose intake surfaced, which the columns drain.
    let mut press = vec![i64::MIN; n];
    let mut stack: Vec<u32> = Vec::new();
    for l in &f.links {
        let s = l.b as usize;
        if !matches!(l.kind, Kind::Side | Kind::Down) || s >= n || !closed(s) {
            continue;
        }
        let level = w.level[l.a as usize];
        if level > f.geo[s].top() as i64 * F && level > press[s] {
            press[s] = level;
            stack.push(l.b);
        }
    }
    while let Some(i) = stack.pop() {
        let i = i as usize;
        let p = press[i];
        for &e in &f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize] {
            let l = &f.links[(e >> 1) as usize];
            let o = (if e & 1 == 1 { l.a } else { l.b }) as usize;
            if !matches!(l.kind, Kind::X | Kind::Z) || o >= n || press[o] >= p || !full(o) {
                continue;
            }
            if f.geo[o].top() as i64 * F >= p {
                continue;
            }
            if area(l.y_lo, &l.faces, w.level[i].max(w.level[o])).0 > 0 {
                press[o] = p;
                stack.push(o as u32);
            }
        }
    }
    press.into_iter().map(|p| p != i64::MIN).collect()
}

/// Add the voxels of cell `c` of tile `k` to `cells`: `rows` gives each
/// layer and its open sub-columns, bottom up. A cell lies in one brick
/// column, so a brick's rows are gathered and joined to the set at once
/// (one map entry per voxel cost 32 ms for a lake of 1.7 M voxels).
pub(super) fn add_cell(cells: &mut Cells, k: TKey, c: u8, rows: impl Iterator<Item = (i32, u16)>) {
    let (x0, z0) = origin(k, c);
    let (bx, bz, sx, sz) = (x0 >> 3, z0 >> 3, x0 & 7, (z0 & 7) as usize);
    let mut acc: Option<(i32, [u64; 8])> = None;
    let flush = |cells: &mut Cells, by: i32, m: &[u64; 8]| {
        let e = cells.entry((bz, by, bx)).or_insert([0; 8]);
        for (w, b) in e.iter_mut().zip(m) {
            *w |= b;
        }
    };
    for (y, m) in rows {
        let by = y >> 3;
        if acc.as_ref().is_some_and(|a| a.0 != by)
            && let Some((b, words)) = acc.take()
        {
            flush(cells, b, &words);
        }
        let words = &mut acc.get_or_insert((by, [0; 8])).1;
        let sh = sx + 8 * (y & 7);
        for r in 0..4 {
            words[sz + r] |= ((m as u64 >> (4 * r)) & 0xF) << sh;
        }
    }
    if let Some((b, words)) = acc {
        flush(cells, b, &words);
    }
}

/// Faces from which a look judges them on the pool.
const PAR_LINKS: usize = 8192;

/// Ticks between two looks for groups to snap (a group needs the snap
/// time quiet anyway).
const LOOK_EVERY: u32 = 4;

impl Columns {
    /// Whether the last [`Columns::take_snaps`] fell on a look: only then
    /// were the intake receipts gathered since the previous look judged.
    pub(crate) fn at_look(&self) -> bool {
        self.look.is_multiple_of(LOOK_EVERY)
    }

    /// Take the groups ready to snap out of the columns (all wet groups
    /// when `all`, the settle before a save): per group the voxels to
    /// write and the fill, in node order; the spans are left dry (less
    /// than a fill unit a sub-column that no body takes evaporates, booked).
    /// Run right after a tick (the solver's
    /// arrays hold the state), looking every [`LOOK_EVERY`] ticks.
    #[allow(clippy::too_many_arguments)] // the world's context and the mode
    pub(crate) fn take_snaps(
        &mut self,
        world: &World,
        water: u8,
        p: &FluidParams,
        bodies: &Bodies,
        feeding: impl Iterator<Item = glam::IVec3>,
        all: bool,
        ledger: &mut Ledger,
    ) -> Vec<Snap> {
        let mut out = Vec::new();
        self.look = self.look.wrapping_add(1);
        if self.tiles.is_empty()
            || (!all
                && ((self.ready == 0 && self.full == 0) || !self.look.is_multiple_of(LOOK_EVERY)))
        {
            return out;
        }
        self.rebuild(world, water, bodies, ledger);
        if self.stale {
            // A settle after tiles changed: the arrays again from them.
            let rest = |v: glam::IVec3| bodies.owner(v);
            layout::build(&mut self.flat, &self.tiles, &self.blinks, &rest);
            self.work.size(&self.flat);
            self.stale = false;
            self.form_next = bodies.next;
            self.load(bodies);
            for i in 0..self.flat.spans() {
                self.work.level[i] = self.flat.geo[i].level_of(self.work.vol[i]);
            }
        }
        let need = p.quiet_steps();
        super::rest::mark(&self.flat, &mut self.work, p);
        let f = &self.flat;
        let w = &self.work;
        // Look up receipts only in a part's cell. A sheet can have many
        // thousands of parts and spills; a whole-input scan per member
        // would make this exact intake guard quadratic.
        self.snap_feeding.clear();
        self.snap_feeding
            .extend(feeding.map(|v| ((tile_of(v), cell_of(v)), sub_of(v), v.y)));
        self.snap_feeding.sort_unstable();
        self.snap_feeding.dedup();
        let feeding = &self.snap_feeding;
        let directly_fed = |i: u32| {
            let (keys, geos) = f.parts(i as usize);
            keys.iter().zip(geos).any(|(k, g)| {
                let key = (k.0, k.1);
                let a = feeding.partition_point(|p| p.0 < key);
                let b = feeding[a..].partition_point(|p| p.0 == key) + a;
                feeding[a..b].iter().any(|&(_, bit, y)| g.has(bit, y))
            })
        };
        let n = f.spans();
        let wet = |i: u32| w.vol[i as usize] > 0;
        // Preserve either rested terrace's local head (two sides more than
        // a film apart). The higher side can be a nonrested thin fringe
        // which must gather independently; merging it with a rested lower
        // terrace can make one open group too thick to gather or rest.
        let band = p.film.max(0) as u64;
        let held_apart = |l: &FLink| {
            let (la, lb) = (w.level[l.a as usize], w.level[l.b as usize]);
            (w.rest[l.a as usize] || w.rest[l.b as usize]) && la.abs_diff(lb) > band
        };
        let join = joining(f, w);
        let mut rd = Reader::new(world, water);
        let still = |i: u32| {
            wet(i)
                && !join[i as usize]
                && (all || w.quiet[i as usize] >= need)
                && !f.geo[i as usize].open_below
        };
        // `uf`: the wet groups; `uq`: their quiet parts.
        let mut uf: Vec<u32> = (0..n as u32).collect();
        let mut uq: Vec<u32> = (0..n as u32).collect();
        // Which faces join their spans (1) and both quietly (2), judged
        // on the pool (most of a look's cost over a slope's sheets); the
        // unions in face order.
        let code = |l: &FLink| -> u8 {
            if !matches!(l.kind, Kind::X | Kind::Z) || !wet(l.a) || !wet(l.b) {
                return 0;
            }
            let (la, lb) = (w.level[l.a as usize], w.level[l.b as usize]);
            let joined = joins(l, la, lb, p.film as i64)
                && !sheet_held_at_lip(f, l, w, p.fall_min_drop as i64)
                && !held_apart(l);
            u8::from(joined) | u8::from(joined && still(l.a) && still(l.b)) << 1
        };
        let codes: Vec<u8> = if f.links.len() >= PAR_LINKS {
            f.links.par_iter().with_min_len(1024).map(code).collect()
        } else {
            f.links.iter().map(code).collect()
        };
        for (l, &c) in f.links.iter().zip(&codes) {
            if c & 1 != 0 {
                union(&mut uf, l.a, l.b);
            }
            if c & 2 != 0 {
                union(&mut uq, l.a, l.b);
            }
        }
        for &c in &f.children {
            let pa = f.parent[c as usize];
            if wet(c) && wet(pa) {
                union(&mut uf, c, pa);
                if still(c) && still(pa) {
                    union(&mut uq, c, pa);
                }
            }
        }
        let touches = |i: u32| {
            f.on_body[i as usize] != NONE
                || f.adj[f.adj_start[i as usize] as usize..f.adj_start[i as usize + 1] as usize]
                    .iter()
                    .any(|&e| matches!(f.links[(e >> 1) as usize].kind, Kind::Side | Kind::Down))
        };
        // A quiet part snaps when its whole group is quiet, or when it
        // is big enough to stand as a body beside the water still moving
        // (a lake calm away from a stream running in); its members in
        // node order, by its root (its lowest node).
        let mut ok = vec![true; n];
        let mut size = vec![0u32; n];
        for i in 0..n as u32 {
            if wet(i) {
                let r = find(&mut uf, i) as usize;
                ok[r] &= still(i);
                if still(i) {
                    size[find(&mut uq, i) as usize] += 1;
                }
            }
        }
        let min = p.snap_min_spans.max(1);
        let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
        let mut slot = vec![u32::MAX; n];
        for i in 0..n as u32 {
            if !still(i) {
                continue;
            }
            let r = find(&mut uq, i) as usize;
            if !(ok[find(&mut uf, i) as usize] || size[r] >= min) {
                continue;
            }
            if slot[r] == u32::MAX {
                slot[r] = groups.len() as u32;
                groups.push((r as u32, Vec::new()));
            }
            groups[slot[r] as usize].1.push(i);
        }
        let mut gid = vec![u32::MAX; n];
        for (g, (_, members)) in groups.iter().enumerate() {
            for &i in members {
                gid[i as usize] = g as u32;
            }
        }
        // The snap's side of the wake's hysteresis: what a quiet part
        // leaves beside water still moving stands within half the wake
        // head of its lake level, so a snap never wakes again at once.
        let margin = if p.wake_head > 0 && !all {
            p.wake_head as i64 / 2
        } else {
            i64::MAX
        };
        let rule = Peel {
            margin,
            min,
            film: p.film as i64,
            min_drop: p.fall_min_drop as i64,
        };
        let mut snapped = vec![false; n];
        let mut pending = Vec::new();
        // The full spans joining a body, a group per component of them (by
        // its lowest node), whatever they are doing.
        let mut uj: Vec<u32> = (0..n as u32).collect();
        for l in &f.links {
            if matches!(l.kind, Kind::X | Kind::Z) && join[l.a as usize] && join[l.b as usize] {
                union(&mut uj, l.a, l.b);
            }
        }
        let mut part: BTreeMap<u32, (Cells, i64)> = BTreeMap::new();
        for i in 0..n as u32 {
            if !join[i as usize] {
                continue;
            }
            let r = find(&mut uj, i);
            let (cells, fill) = part.entry(r).or_default();
            *fill += w.vol[i as usize];
            // Every voxel of it.
            let (keys, geos) = f.parts(i as usize);
            for (k, s) in keys.iter().zip(geos) {
                add_cell(cells, k.0, k.1, (s.floor..).zip(s.masks.iter().copied()));
            }
            snapped[i as usize] = true;
        }
        out.extend(part.into_values().map(|(cells, fill)| Snap {
            cells,
            fill,
            into: None,
        }));
        for (g, (_, mut members)) in groups.into_iter().enumerate() {
            let Some(eta) = peel(f, w, &mut gid, g as u32, &mut members, rule) else {
                continue;
            };
            let spans: Vec<(&SpanGeom, i64, i64)> = members
                .iter()
                .map(|&i| (&f.geo[i as usize], w.vol[i as usize], w.level[i as usize]))
                .collect();
            let mut fill: i64 = spans.iter().map(|s| s.1).sum();
            let (yt, part) = (eta.div_euclid(F), eta.rem_euclid(F));
            // A top layer open to dry cells beside the group (a sheet still
            // spreading, slowly) is no lake top: under a film it
            // evaporates, over one the group waits (it thins as it
            // spreads). Unless it joins a body's top layer. A member at
            // rest spreads no more; a group open only at members at rest is
            // a sheet at rest (`rested`).
            let open_at = |i: u32| {
                part > 0
                    && f.adj[f.adj_start[i as usize] as usize..f.adj_start[i as usize + 1] as usize]
                        .iter()
                        .any(|&e| {
                            let l = &f.links[(e >> 1) as usize];
                            let other = if e & 1 == 1 { l.a } else { l.b };
                            matches!(l.kind, Kind::X | Kind::Z)
                                && !wet(other)
                                && l.faces[..]
                                    .get((yt as i32 - l.y_lo) as usize)
                                    .is_some_and(|&c| c > 0)
                        })
            };
            let open_top = members.iter().any(|&i| !w.rest[i as usize] && open_at(i));
            let rested = !open_top && members.iter().any(|&i| w.rest[i as usize] && open_at(i));
            let alone = !members.iter().any(|&i| touches(i));
            let settle = p.settle_depth as i64;
            let kept: i64 = spans.iter().map(|s| s.0.volume_at(yt * F)).sum();
            if !all
                && rested
                && alone
                && members.iter().all(|&i| w.rest[i as usize])
                && members
                    .iter()
                    .all(|&i| !w.fed[i as usize] && !directly_fed(i))
            {
                // Keep a depth-rested open sheet at its own local levels.
                // Repacking it to one lake level (or gathering its
                // fractional top) makes many puddle bodies that spill
                // and snap again. The zero-inlet bake freezes these exact
                // column volumes once stable. Closed basins still snap;
                // fed sheets retain their gather/flow path.
                continue;
            }
            if part <= settle
                && kept == 0
                && fill < gather::TINY
                && !alone
                && let Some(id) = touched_body(f, &members)
                && bodies.get(id).is_some_and(|b| {
                    b.volume() + fill <= b.voxels() as i64 * F
                        && !gather::fed_by(f, b, settle, &members)
                })
            {
                // A sheet's fringe beside a body with room for it in its
                // voxels, too little to show as a voxel of its own, joins
                // the body. Not one a sheet-thin top layer of the body
                // pours into (the body poured it out again, for good): that
                // one stands in its voxels below.
                for &i in &members {
                    snapped[i as usize] = true;
                }
                out.push(Snap {
                    cells: Cells::new(),
                    fill,
                    into: Some(id),
                });
                continue;
            }
            if part <= settle && fill > kept && (alone || fill >= gather::TINY) {
                // The partial layer gathers into whole voxels (also one too
                // thin for a fill unit a sub-column beside a body, which
                // held no voxel and evaporated), once every group of the
                // pass is known (tiny ones join). A sheet beside a body too
                // (written whole, a terrace's sheet stood as 1, 864 voxels
                // holding 92).
                pending.push(gather::Pending {
                    members,
                    yt: yt as i32,
                    fill,
                    kept,
                });
                continue;
            }
            if rested && alone && kept > 0 && !all {
                // A sheet at rest thicker than a layer: a puddle over a
                // hollow it filled, else it rests as columns (one body
                // would spread its lower layers over the ground beside).
                if let Some(two) = rest_split(f, w, &members, yt as i32, fill, kept) {
                    for &i in &members {
                        snapped[i as usize] = true;
                    }
                    out.extend(two);
                    continue;
                }
                continue;
            }
            if open_top && alone && !all {
                // Thicker than a sheet and still spreading: it waits.
                continue;
            }
            // Water filling its spans to their ceilings has no free
            // surface. As a body all of it would be held water whose intake
            // surfaced, which the next wake gives back to the columns,
            // where it rests and snaps again. It rests as columns instead,
            // and freezes as a resting group (`rested.rs`).
            let free = members.iter().any(|&i| {
                let (_, geos) = f.parts(i as usize);
                geos.iter().any(|s| s.free_at(eta))
            }) && members
                .iter()
                .any(|&i| f.geo[i as usize].free_at(w.level[i as usize]));
            if !all && !free {
                continue;
            }
            let mut cells = Cells::new();
            for &i in &members {
                snapped[i as usize] = true;
                // Its voxels under the lake level.
                let (keys, geos) = f.parts(i as usize);
                for (k, s) in keys.iter().zip(geos) {
                    let rows = (s.floor..)
                        .take_while(|&y| (y as i64 * F) < eta)
                        .map_while(|y| match s.masks.get((y - s.floor) as usize) {
                            Some(&m) => Some((y, m)),
                            None if s.open_above => Some((y, *s.masks.last().unwrap_or(&0))),
                            None => None,
                        });
                    add_cell(&mut cells, k.0, k.1, rows);
                }
            }
            let mut into = None;
            if fill > 0 && cells.is_empty() {
                // Less than a fill unit a sub-column: the body it touches
                // takes it, else it evaporates.
                into = gather::with_room(f, bodies, &members, yt as i32, fill);
                if into.is_none() {
                    ledger.evaporated += fill;
                    fill = 0;
                }
            }
            if fill > 0 {
                out.push(Snap { cells, fill, into });
            }
        }
        gather::settle(
            &mut rd,
            f,
            w,
            bodies,
            &pending,
            ledger,
            &mut snapped,
            &mut out,
        );
        if snapped.iter().any(|&s| s) {
            self.clear_spans(&snapped);
        }
        out
    }

    /// Leave the spans marked in `which` (flat nodes) dry, with no flux
    /// on their faces.
    fn clear_spans(&mut self, which: &[bool]) {
        let ranks: Vec<_> = self.blinks.keys().copied().collect();
        for (i, l) in self.flat.links.iter().enumerate() {
            let hit = |x: u32| (x as usize) < which.len() && which[x as usize];
            if !(hit(l.a) || hit(l.b)) {
                continue;
            }
            match l.src {
                Src::Tile(k, j) => {
                    if let Some(t) = self.tiles.get_mut(&k) {
                        let t = &mut t.links[j as usize];
                        (t.flux, t.carry, t.area) = (0, 0, (0, 0));
                    }
                }
                Src::Body(r) => {
                    if let Some(b) = self.blinks.get_mut(&ranks[r as usize]) {
                        (b.flux, b.carry, b.area) = (0, 0, (0, 0));
                    }
                }
            }
            if i < self.work.flux.len() {
                self.work.flux[i] = 0;
                self.work.carry[i] = 0;
                self.work.area[i] = (0, 0);
            }
        }
        for (i, k) in self.flat.keys.iter().enumerate() {
            if !which.get(i).copied().unwrap_or(false) {
                continue;
            }
            let dry = |s: &mut SpanGeom| {
                s.volume = 0;
                s.level = s.floor as i64 * F;
                s.quiet = 0;
            };
            if let Some(t) = self.tiles.get_mut(&k.0) {
                dry(&mut t.cells[k.1 as usize][k.2 as usize]);
            }
        }
        self.ready = 0;
    }
}

#[cfg(test)]
#[path = "snap_tests.rs"]
mod tests;
