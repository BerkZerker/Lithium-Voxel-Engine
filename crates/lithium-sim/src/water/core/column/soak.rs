//! Moving water soaking into porous ground: a soaking span's floor layer loses
//! each tick the porous rate of the voxel under each of its open sub-columns per
//! clock step, at most its water, into the ground (the ledger's `soaked`,
//! absorbed budget). Only water lying on the ground soaks: a group of wet spans
//! (joined by any link between two of them) none of which stands deeper than the
//! reach rule's [`DEEP`] (the deepest a sheet rests on open ground, so a pour on
//! flat sand always soaks) or touches a body's water. Water lying on the ground
//! less than a voxel deep keeps moving until it has soaked away. A pool's water
//! (a group with such a member: a lake, a flooded pit) is sealed, as the body it
//! snaps into is (still water does not soak): it keeps its quiet clock and
//! snaps. Otherwise every wet span on porous ground would soak, so a lake
//! woken into the columns (one dig into its sand bed) would feed its
//! soaking shallows for ever and never came to rest. Films on porous ground soak
//! instead of evaporating. Tiles frozen at rest soak on their stored spans by the
//! same rule over their own links: freezing changes the cost of resting water,
//! not where it goes.
//!
//! Stray water drying (`docs/systems/water.md`): with the fluid's
//! `dry_ms`, the same spans' open sub-columns over sealed ground ([`SpanGeom::dry`]) lose their water to the air, a voxel's top
//! face in five times `dry_ms`, into the ledger's `evaporated`. The soak
//! and the drying share the fluid's `dry_budget` a tick, spans taken from
//! a place that moves on every step, so a wide sheet dries a little at a
//! time, as the bodies' stray water does (`body/dry.rs`).

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;
use lithium_core::materials::AIR;

use super::Columns;
use super::geom::{NONE, SpanGeom};
use super::layout::Kind;
use super::rest::DEEP;
use super::snap::find;
use super::snap_group::union;
use super::tile::{self, SKey, TKey};
use crate::water::FILL;
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

/// Each span of tile `k`'s `cells` its soak rate over porous ground
/// ([`SpanGeom::soak`]) from the materials under its floor layer
/// (`porous`: the rate of every material; empty, none) and, when the
/// water `dries`, its open sub-columns over sealed ground
/// ([`SpanGeom::dry`]).
pub(super) fn floor_soak(
    world: &World,
    porous: &[u16],
    dries: bool,
    k: TKey,
    cells: &mut [Vec<SpanGeom>],
) {
    if porous.is_empty() && !dries {
        return;
    }
    for (c, spans) in cells.iter_mut().enumerate() {
        let (x0, z0) = tile::origin(k, c as u8);
        for s in spans.iter_mut() {
            let m = s.masks.first().copied().unwrap_or(0);
            (s.soak, s.dry) = (0, 0);
            for b in (0..16).filter(|b| (m >> b) & 1 != 0) {
                let v = IVec3::new(x0 + b % 4, s.floor - 1, z0 + b / 4);
                let under = world.level0_voxel(v);
                let rate = porous.get(under as usize).copied().unwrap_or(0) as u32;
                s.soak += rate;
                s.dry += (dries && rate == 0 && under != AIR) as u32;
            }
        }
    }
}

/// One step's drying and its budget (see the module docs).
pub(super) struct Dry {
    /// Water steps a voxel's open face takes to dry (0: no drying).
    face: i64,
    /// The step's first water step and the one after its last.
    from: i64,
    to: i64,
    /// Fill the tick may still dry or soak.
    pub(super) budget: i64,
}

impl Dry {
    /// Water steps `first..first + steps` under `p`'s drying and budget.
    pub(super) fn new(p: &FluidParams, first: u64, steps: u32) -> Self {
        Self {
            face: p.dry_face(p.steps_per_second) as i64,
            from: first as i64,
            to: (first + steps as u64) as i64,
            budget: match p.dry_budget {
                0 => i64::MAX,
                n => n as i64 * F,
            },
        }
    }

    /// The fill `n` open sub-columns over sealed ground dry over the
    /// step: exact over any run of steps (the share due by each step's
    /// end, less the one due by its start).
    fn due(&self, n: u32) -> i64 {
        if self.face == 0 || n == 0 {
            return 0;
        }
        let a = n as i64 * F;
        (a * self.to).div_euclid(self.face) - (a * self.from).div_euclid(self.face)
    }

    /// What a span holding `vol` with these rates gives this step, within
    /// the budget: (soaked, dried).
    fn take(&mut self, soak: u32, dry: u32, clock_steps: u64, vol: i64) -> (i64, i64) {
        let s = (soak as i64)
            .saturating_mul(clock_steps as i64)
            .min(vol)
            .min(self.budget);
        let d = self.due(dry).min(vol - s).min(self.budget - s);
        self.budget -= s + d;
        (s, d)
    }
}

/// Whether water at `level` over a span with its floor at `floor` stands
/// deeper than [`DEEP`]: a pool, not water lying on the ground.
fn deep(floor: i32, level: i64) -> bool {
    level - floor as i64 * F > DEEP * F
}

impl Columns {
    /// Which awake spans soak this step, into `work.soaks` (see the
    /// module docs): wet spans on porous ground whose group holds no pool.
    pub(super) fn mark_soaking(&mut self) {
        let (f, w) = (&self.flat, &mut self.work);
        let n = f.spans();
        w.soaks.clear();
        w.soaks.resize(n, false);
        let wet = |i: usize| i < n && w.vol[i] > 0;
        let drains = |g: &SpanGeom| g.soak > 0 || g.dry > 0;
        if !(0..n).any(|i| drains(&f.geo[i]) && wet(i)) {
            return;
        }
        let mut uf: Vec<u32> = (0..n as u32).collect();
        let mut pool = vec![false; n];
        for l in &f.links {
            let (a, b) = (l.a as usize, l.b as usize);
            if wet(a) && wet(b) {
                union(&mut uf, l.a, l.b);
            }
        }
        for &c in &f.children {
            let p = f.parent[c as usize];
            if wet(c as usize) && wet(p as usize) {
                union(&mut uf, c, p);
            }
        }
        for l in &f.links {
            // A body's water at the opening: the span is part of its pool.
            let (b, s) = (l.a as usize, l.b as usize);
            if matches!(l.kind, Kind::Side | Kind::Down) && wet(s) && w.level[b] > l.y_lo as i64 * F
            {
                let r = find(&mut uf, s as u32) as usize;
                pool[r] = true;
            }
        }
        for i in (0..n).filter(|&i| wet(i)) {
            if deep(f.geo[i].floor, w.level[i]) || f.on_body[i] != NONE {
                let r = find(&mut uf, i as u32) as usize;
                pool[r] = true;
            }
        }
        for i in (0..n).filter(|&i| wet(i) && drains(&f.geo[i])) {
            w.soaks[i] = !pool[find(&mut uf, i as u32) as usize];
        }
    }

    /// The awake spans' soaking over `clock_steps` clock steps and their
    /// drying over `dry`'s steps, on the solver's arrays (before they are
    /// stored): the fill soaked into [`Columns::soaked`], the fill dried
    /// into `evaporated`. With a budget the spans take turns from a span
    /// the step moves on.
    pub(super) fn soak(&mut self, clock_steps: u64, dry: &mut Dry) {
        self.soaked = 0;
        if self.porous.is_empty() && !self.dries {
            return;
        }
        let (f, w) = (&self.flat, &mut self.work);
        let n = f.spans();
        let start = if n == 0 { 0 } else { dry.from as usize % n };
        for i in (start..n).chain(0..start) {
            let g = &f.geo[i];
            if !w.soaks[i] {
                continue;
            }
            let (s, d) = dry.take(g.soak, g.dry, clock_steps, w.vol[i]);
            w.vol[i] -= s + d;
            self.soaked += s;
            self.evaporated += d;
            self.dried += s + d;
            w.level[i] = g.level_of(w.vol[i]);
            if g.soak > 0 && w.level[i] - (g.floor as i64) * F < F {
                // Lying on the ground: it keeps moving until soaked away.
                w.quiet[i] = 0;
                w.prev[i] = w.level[i];
            }
        }
        self.soak_frozen(clock_steps, dry);
    }

    /// The frozen tiles' wet spans that soak (see the module docs; the
    /// groups joined over the tiles' own links between frozen spans), by
    /// tile, cell and span, into `frozen_soak`. Kept while the frozen
    /// tiles stay the same: their water changes only by soaking, which
    /// empties spans of groups with no pool, so no group's pool changes.
    fn frozen_soaking(&mut self) {
        let keys: Vec<TKey> = self
            .tiles
            .iter()
            .filter(|(_, t)| t.frozen)
            .map(|(k, _)| *k)
            .collect();
        if self.frozen_soak.0 != keys {
            self.frozen_soak = (keys, self.find_frozen_soaking());
        }
    }

    /// [`Columns::frozen_soaking`] found again.
    fn find_frozen_soaking(&self) -> BTreeSet<SKey> {
        let frozen = || self.tiles.iter().filter(|(_, t)| t.frozen);
        let mut out = BTreeSet::new();
        let soaking = |s: &SpanGeom| (s.soak > 0 || s.dry > 0) && s.volume > 0;
        if !frozen().any(|(_, t)| t.cells.iter().flatten().any(soaking)) {
            return out;
        }
        let mut index: BTreeMap<SKey, u32> = BTreeMap::new();
        let mut spans: Vec<(SKey, &SpanGeom)> = Vec::new();
        for (k, t) in frozen() {
            for (c, cell) in t.cells.iter().enumerate() {
                for (j, s) in cell.iter().enumerate().filter(|(_, s)| s.volume > 0) {
                    let key = (*k, c as u8, j as u8);
                    index.insert(key, spans.len() as u32);
                    spans.push((key, s));
                }
            }
        }
        let mut uf: Vec<u32> = (0..spans.len() as u32).collect();
        for (k, t) in frozen() {
            for l in &t.links {
                if let (Some(&a), Some(&b)) = (index.get(&(*k, l.a.0, l.a.1)), index.get(&l.b)) {
                    union(&mut uf, a, b);
                }
            }
            for (c, cell) in t.cells.iter().enumerate() {
                for (j, s) in cell.iter().enumerate() {
                    let up = s.parent.and_then(|p| index.get(&(*k, c as u8, p)));
                    if let (Some(&a), Some(&b)) = (index.get(&(*k, c as u8, j as u8)), up) {
                        union(&mut uf, a, b);
                    }
                }
            }
        }
        let mut pool = vec![false; spans.len()];
        for (i, (_, s)) in spans.iter().enumerate() {
            if deep(s.floor, s.level) || s.on_body.is_some() {
                let r = find(&mut uf, i as u32) as usize;
                pool[r] = true;
            }
        }
        for (i, (key, s)) in spans.iter().enumerate() {
            if (s.soak > 0 || s.dry > 0) && !pool[find(&mut uf, i as u32) as usize] {
                out.insert(*key);
            }
        }
        out
    }

    /// Frozen tiles' soaking and drying: their water left the solver at
    /// rest, not the ground, so it soaks and dries as it would there, on
    /// the tiles' stored spans.
    fn soak_frozen(&mut self, clock_steps: u64, dry: &mut Dry) {
        self.frozen_soaking();
        if self.frozen_soak.1.is_empty() {
            return;
        }
        let soaking = std::mem::take(&mut self.frozen_soak.1);
        for (k, t) in self.tiles.iter_mut().filter(|(_, t)| t.frozen) {
            for (c, spans) in t.cells.iter_mut().enumerate() {
                for (j, g) in spans.iter_mut().enumerate() {
                    if !soaking.contains(&(*k, c as u8, j as u8)) {
                        continue;
                    }
                    let (s, d) = dry.take(g.soak, g.dry, clock_steps, g.volume);
                    g.volume -= s + d;
                    self.soaked += s;
                    self.evaporated += d;
                    self.dried += s + d;
                    g.level = g.level_of(g.volume);
                }
            }
        }
        self.frozen_soak.1 = soaking;
    }

    /// Frozen tiles' soaking and drying when the solver has nothing
    /// awake.
    pub(super) fn soak_idle(&mut self, clock_steps: u64, dry: &mut Dry) {
        self.soaked = 0;
        if self.porous.is_empty() && !self.dries {
            return;
        }
        self.soak_frozen(clock_steps, dry);
    }
}
