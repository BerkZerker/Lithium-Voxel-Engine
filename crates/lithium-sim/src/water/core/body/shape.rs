//! A body's shape (water-math §22): which of its water sinks with its level
//! and which hangs above a bottleneck, the open cells its level fills as it
//! rises, and where that stops.
//!
//! - **Pool and held water.** The *pool* is the water reached from the free
//!   surface (water with air directly above) going down or sideways but never
//!   up: layer by layer from the top, each layer's pool is the 2D flood,
//!   inside the layer's water, of its free surface and of the water under the
//!   pool above. The rest of the body's water is *held*: a full tube over a
//!   crest, a flooded passage above its entry. A held group stays full while
//!   the pool layer it hangs from (its *anchor*, the highest pool layer
//!   touching it) is wet and no air touches it over the level (its intake has
//!   not surfaced: `surfaced`).
//! - **The immersion** (the priority flood, Barnes et al. 2014): from the
//!   air over the pool, and the air beside its top layer, upward in y, a
//!   layer at a time: each layer's region is the 2D flood of the air above
//!   the last layer's region and of the layer's seeds. A rising level fills
//!   every pocket it reaches this way, so trapped air escapes. It stops at
//!   the first layer where its region would spill (a region voxel over air
//!   outside the region), or touch water of another body (a sill to merge
//!   at), or has no air (sealed), or reaches the frontier, or once it holds
//!   the volume.
//! - **Hypsometry.** Pool and region voxels per layer: the level for a
//!   volume is a walk up the layer counts (prefix sums, integers).

use std::collections::BTreeMap;

use glam::IVec3;

use super::flood::{
    Cells, Col, Layer, NOT_X0, NOT_X7, Reader, flood2, flood2_until, flood3, grow2, has, layers,
    lowest, minus, voxel,
};
use crate::keymap::KeyMap;
use crate::water::FILL;

/// Layers the immersion explores at most.
pub(super) const MAX_LAYERS: i32 = 1024;

/// A held group: body water above a bottleneck.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) cells: Cells,
    pub(crate) count: u64,
    /// The highest pool layer touching it (`i32::MIN`: none, the body
    /// has no free surface).
    pub(crate) anchor: i32,
    pub(crate) lowest: IVec3,
    /// Its intake surfaced ([`surfaced`]): the body's refresh found air
    /// beside or under it over the level, and the next wake gives it to the
    /// columns, which drain it.
    pub(crate) surfaced: bool,
}

/// Where a body's region stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// The region spills: water at the cap layer runs down at `at`.
    Spill {
        /// The region voxel over open air.
        at: IVec3,
    },
    /// Water of another body touches the cap layer at `at`: the two
    /// merge when the level reaches it.
    Contact {
        /// The other body's water voxel.
        at: IVec3,
    },
    /// No air above: the body is full to its ceiling.
    Sealed,
    /// The region reached a chunk not loaded, or too many voxels.
    Frontier,
    /// Explored as far as the volume needs; more is found when the level
    /// rises past it.
    Explored,
}

/// An opening under a body's level: open air beside or below its water
/// that its region does not hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outlet {
    /// The body's water voxel.
    pub cell: IVec3,
    /// The open voxel.
    pub open: IVec3,
    /// Head over the open voxel's centre, fill units (`FILL` per voxel):
    /// under half a voxel (negative) for a side opening the level stands
    /// less than half a voxel over.
    pub head: i64,
}

/// What [`analyse`] found.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shape {
    /// The lowest layer of the region.
    pub(crate) y_lo: i32,
    /// Per layer from `y_lo`: the region's rows (pool and air voxels).
    pub(crate) region: Vec<Vec<(Col, u64)>>,
    /// Per layer from `y_lo`: voxels of the region.
    pub(crate) counts: Vec<u64>,
    /// Why the region stops at `y_lo + region.len()`.
    pub(crate) cap: Option<Cap>,
    pub(crate) held: Vec<Held>,
    /// The first layer over the pool's top (where a body found at rest
    /// has its level).
    pub(crate) top: i32,
    /// The pool's lowest voxel: where the body is found from.
    pub(crate) seed: Option<IVec3>,
    /// With a [`Cap::Contact`]: all other water touching the cap layer (the
    /// body merges with all of it at once; one voxel per brick column and
    /// side missed pockets in the same column, which then merged a round
    /// later while the first ones split off again).
    pub(crate) contacts: Cells,
    /// A puddle: all its water one free layer, its level in it; its side
    /// openings onto ground at that layer pass nothing.
    pub(crate) puddle: bool,
}

impl Shape {
    /// The first layer past the region.
    pub(crate) fn cap_y(&self) -> i32 {
        self.y_lo + self.region.len() as i32
    }

    /// Fill the region holds below layer `y`.
    pub(crate) fn below(&self, y: i32) -> i64 {
        let n = (y - self.y_lo).clamp(0, self.counts.len() as i32) as usize;
        self.counts[..n].iter().sum::<u64>() as i64 * FILL as i64
    }

    /// Fill the region holds.
    pub(crate) fn capacity(&self) -> i64 {
        self.below(self.cap_y())
    }

    /// Voxels held.
    pub(crate) fn held_count(&self) -> u64 {
        self.held.iter().map(|h| h.count).sum()
    }

    /// The level (fill units above `y = 0`) of `fill` in the region and
    /// what does not fit. Exact: the level is the largest whose volume
    /// is at most `fill` (`fill` itself stays the body's).
    pub(crate) fn level_of(&self, fill: i64) -> (i64, i64) {
        let f = FILL as i64;
        let mut cum = 0i64;
        if fill <= 0 {
            return (self.y_lo as i64 * f, 0);
        }
        for (i, &n) in self.counts.iter().enumerate() {
            let layer = n as i64 * f;
            let y = self.y_lo as i64 + i as i64;
            if fill <= cum + layer {
                return (y * f + (fill - cum) / n.max(1) as i64, 0);
            }
            cum += layer;
        }
        (self.cap_y() as i64 * f, fill - cum)
    }

    /// The region's rows of layer `y`.
    pub(crate) fn rows(&self, y: i32) -> &[(Col, u64)] {
        let i = y - self.y_lo;
        if i < 0 || i as usize >= self.region.len() {
            return &[];
        }
        &self.region[i as usize]
    }

    /// Whether voxel `v` is in the region.
    pub(crate) fn contains(&self, v: IVec3) -> bool {
        let c = (v.z >> 3, v.x >> 3);
        let rows = self.rows(v.y);
        let b = ((v.x & 7) + 8 * (v.z & 7)) as u32;
        rows.binary_search_by_key(&c, |r| r.0)
            .is_ok_and(|i| (rows[i].1 >> b) & 1 != 0)
    }
}

/// Add row `r` of column `c` at layer `y` to `cells`.
fn or_cells(cells: &mut Cells, c: Col, y: i32, r: u64) {
    let k = (c.0, y >> 3, c.1);
    super::flood::or_row(cells.entry(k).or_insert([0; 8]), y & 7, r);
}

/// Keep the lowest voxel (y, z, x) in `slot`.
pub(super) fn note(slot: &mut Option<IVec3>, v: IVec3) {
    if slot.is_none_or(|o| (v.y, v.z, v.x) < (o.y, o.z, o.x)) {
        *slot = Some(v);
    }
}

/// The voxels beside (in x and z) those of `l`, not in `l`.
pub(crate) fn side(l: &Layer) -> Layer {
    // Per column (side bits, its own bits), gathered through a hashed index
    // in the order first met and sorted once (five tree inserts a column
    // were most of a lake's outlet search).
    let mut at: KeyMap<Col, usize> = KeyMap::default();
    let mut v: Vec<(Col, u64, u64)> = Vec::with_capacity(l.len() * 2);
    let mut add = |c: Col, b: u64, own: u64| {
        let i = *at.entry(c).or_insert_with(|| {
            v.push((c, 0, 0));
            v.len() - 1
        });
        v[i].1 |= b;
        v[i].2 |= own;
    };
    for (&(bz, bx), &m) in l {
        add((bz, bx), grow2(m) & !m, m);
        let east = (m & !NOT_X7) >> 7;
        let west = (m & !NOT_X0) << 7;
        let north = (m >> 56) & 0xFF;
        let south = (m & 0xFF) << 56;
        for (c, b) in [
            ((bz, bx + 1), east),
            ((bz, bx - 1), west),
            ((bz + 1, bx), north),
            ((bz - 1, bx), south),
        ] {
            if b != 0 {
                add(c, b, 0);
            }
        }
    }
    v.retain_mut(|e| {
        e.1 &= !e.2;
        e.1 != 0
    });
    v.sort_unstable_by_key(|e| e.0);
    v.into_iter().map(|e| (e.0, e.1)).collect()
}

/// Voxels a layer's air flood in the immersion covers at least before it
/// may stop at a spill it found.
pub(super) const SPILL_FLOOD_MIN: u64 = 4096;

/// The voxels a layer's air flood covers at most once it has found a spill,
/// for a body holding `need` fill: four times its volume in voxels, at
/// least [`SPILL_FLOOD_MIN`]. Only the spill point needed the rest of the
/// layer (the lowest one in key order): a puddle on a meadow flooded all
/// the meadow's open air at its rim height on every refresh.
pub(super) fn spill_budget(need: i64) -> u64 {
    (need.max(0) as u64 / FILL as u64)
        .saturating_mul(4)
        .max(SPILL_FLOOD_MIN)
}

/// The air flood of layer `y` from `seeds` (at most `max` voxels), which
/// stops early once it holds a spill voxel (one over air that `prev`, the
/// region under it, does not hold) or a voxel over a sea's water (`sea`:
/// the rows of seas' water) and `budget` voxels. Also the layer's spill
/// point: the lowest spill voxel (z, then x) of the first column visit that
/// reaches one, in the flood's order from the seeds (where the layer first
/// spills, near the water, not the lowest voxel in key order of all the
/// flood covers, which was 40 voxels from a tunnel's mouth on the ground
/// beyond it).
pub(super) fn layer_flood(
    rd: &mut Reader<'_>,
    seeds: &Layer,
    y: i32,
    prev: &Layer,
    max: u64,
    budget: u64,
    sea: &dyn Fn(Col, i32) -> u64,
) -> (Layer, bool, Option<IVec3>) {
    let (u, over, first) = flood2_until(seeds, max, budget, &mut |c| {
        let air = rd.layer(c, y).0;
        let under = rd.layer(c, y - 1).0 & !prev.get(&c).copied().unwrap_or(0);
        (air, under | sea(c, y - 1), under)
    });
    (u, over, first.map(|(c, m)| voxel(c, y, m.trailing_zeros())))
}

/// The shape of a body whose water is `w` (and, for a body with no water
/// yet, open voxels `seeds`), holding `need` fill, at most `max` voxels per
/// flood. `partial` is the layer its level is inside of, if it is: that
/// layer's air beside the pool is the level's too (a full top layer's is an
/// opening). `sea` gives the rows of seas' water: a layer that meets a sea
/// is not flooded further than it must ([`layer_flood`]; a puddle beside
/// the sea flooded the air over all of it).
pub(crate) fn analyse(
    rd: &mut Reader<'_>,
    w: &Cells,
    seeds: &[IVec3],
    partial: Option<i32>,
    need: i64,
    max: u64,
    sea: &dyn Fn(Col, i32) -> u64,
) -> Shape {
    let wl = layers(w);
    // 1. The pool, from the free surface down.
    let mut pool: BTreeMap<i32, Layer> = BTreeMap::new();
    // Every layer's pool its whole water (a lake with no held water).
    let mut all_pool = true;
    if let (Some(&y_lo), Some(&y_hi)) = (wl.keys().next(), wl.keys().next_back()) {
        let none = Layer::new();
        for y in (y_lo..=y_hi).rev() {
            let Some(wy) = wl.get(&y) else {
                continue;
            };
            // The seeds, in column order (the pool over it and the water
            // over it walked beside the layer).
            let carry = pool.get(&(y + 1)).unwrap_or(&none);
            let mut s = Vec::with_capacity(wy.len());
            let mut whole = true;
            let mut under_it = carry.iter().peekable();
            let mut wet_it = wl.get(&(y + 1)).unwrap_or(&none).iter().peekable();
            for (&c, &m) in wy {
                while under_it.next_if(|(k, _)| **k < c).is_some() {}
                while wet_it.next_if(|(k, _)| **k < c).is_some() {}
                // Under the body's own water is no free surface (a lake's
                // every row was read again over itself).
                let wet = wet_it
                    .peek()
                    .filter(|(k, _)| **k == c)
                    .map_or(0, |(_, r)| **r);
                let free = if m & !wet == 0 {
                    0
                } else {
                    m & !wet & rd.layer_free(c, y + 1)
                };
                let under = match under_it.peek() {
                    Some((k, u)) if **k == c => m & **u,
                    _ => 0,
                };
                whole &= free | under == m;
                if free | under != 0 {
                    s.push((c, free | under));
                }
            }
            // Seeds covering the layer's water are its pool (a lake's
            // layers, each found by a flood that could only give it back).
            all_pool &= whole;
            let p = if whole {
                wy.clone()
            } else {
                let s: Layer = s.into_iter().collect();
                flood2(&s, u64::MAX, &mut |c| wy.get(&c).copied().unwrap_or(0)).0
            };
            if !p.is_empty() {
                pool.insert(y, p);
            }
        }
    }
    // All of it, when every layer's is (a lake's rows went into the tree
    // one at a time, 1.6-2.4 ms of its refresh).
    let pool_cells = if all_pool {
        w.clone()
    } else {
        let mut pool_cells = Cells::new();
        for (&y, l) in &pool {
            for (&(bz, bx), &r) in l {
                let k = (bz, y >> 3, bx);
                super::flood::or_row(pool_cells.entry(k).or_insert([0; 8]), y & 7, r);
            }
        }
        pool_cells
    };
    // 2. Held groups and their anchors.
    let pool_seed = lowest(&pool_cells);
    let mut rest = minus(w, &pool_cells);
    let mut held = Vec::new();
    while let Some(lo) = lowest(&rest) {
        let mut seed = Cells::new();
        super::flood::insert(&mut seed, lo);
        let all = rest.clone();
        let (g, _) = flood3(&seed, u64::MAX, &mut |gb| {
            all.get(&super::flood::bkey(gb)).copied().unwrap_or([0; 8])
        });
        rest = minus(&rest, &g);
        let mut anchor = i32::MIN;
        for (k, m) in &g {
            let base = super::flood::unbkey(*k) * 8;
            for (z, &word) in m.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let i = bits.trailing_zeros() as i32;
                    bits &= bits - 1;
                    let v = base + IVec3::new(i & 7, i >> 3, z as i32);
                    for d in [
                        IVec3::X,
                        IVec3::NEG_X,
                        IVec3::Y,
                        IVec3::NEG_Y,
                        IVec3::Z,
                        IVec3::NEG_Z,
                    ] {
                        if has(&pool_cells, v + d) {
                            anchor = anchor.max(v.y + d.y);
                        }
                    }
                }
            }
        }
        let count = super::flood::count(&g);
        held.push(Held {
            cells: g,
            count,
            anchor,
            lowest: lo,
            surfaced: false,
        });
    }
    // 3. The immersion's seeds: air over the pool, beside its top layer,
    //    and the given open voxels.
    let mut seeds_at: BTreeMap<i32, Layer> = BTreeMap::new();
    let none = Layer::new();
    for (&y, l) in &pool {
        // Under the body's own water is no air (a lake's every row was read
        // again under itself).
        let mut wet_it = wl.get(&(y + 1)).unwrap_or(&none).iter().peekable();
        for (&c, &m) in l {
            while wet_it.next_if(|(k, _)| **k < c).is_some() {}
            let wet = wet_it
                .peek()
                .filter(|(k, _)| **k == c)
                .map_or(0, |(_, r)| **r);
            if m & !wet == 0 {
                continue;
            }
            let up = m & rd.layer(c, y + 1).0;
            if up != 0 {
                *seeds_at.entry(y + 1).or_default().entry(c).or_insert(0) |= up;
            }
        }
    }
    let top = pool.keys().next_back().map(|&y| y + 1);
    // A puddle (all its water one layer, free, its level in that layer)
    // holds its voxels: the air beside it is not its level's, and none of
    // its side openings run (`outlets`). Sheets gather into such voxels;
    // spread again over the floor they would thin to a sheet and gather
    // again.
    let puddle = wl.len() == 1
        && held.is_empty()
        && pool.len() == 1
        && pool
            .keys()
            .next()
            .is_some_and(|&y| partial.is_none_or(|p| p == y));
    if let Some((&yt, l)) = pool.iter().next_back()
        && partial == Some(yt)
        && !puddle
    {
        for (c, m) in side(l) {
            let a = m & rd.layer(c, yt).0;
            if a != 0 {
                *seeds_at.entry(yt).or_default().entry(c).or_insert(0) |= a;
            }
        }
    }
    for s in seeds {
        if rd.is_air(*s) {
            let (c, b) = ((s.z >> 3, s.x >> 3), (s.x & 7) + 8 * (s.z & 7));
            *seeds_at.entry(s.y).or_default().entry(c).or_insert(0) |= 1 << b;
        }
    }
    let mut shape = Shape {
        top: top.or_else(|| seeds.iter().map(|s| s.y).min()).unwrap_or(0),
        held,
        seed: pool_seed,
        puddle,
        ..Default::default()
    };
    let lo_pool = pool.keys().next().copied();
    let lo_seed = seeds_at.keys().next().copied();
    let Some(y_lo) = lo_pool.into_iter().chain(lo_seed).min() else {
        shape.cap = Some(Cap::Sealed);
        return shape;
    };
    shape.y_lo = y_lo;
    // 4. Up the layers.
    let frontier = rd.frontier;
    rd.frontier = false;
    let climb = Climb {
        wl: &wl,
        pool,
        seeds_at,
        prev: Layer::new(),
        cum: 0,
        y: y_lo,
    };
    climb.run(rd, &mut shape, need, max, sea);
    rd.frontier |= frontier;
    shape
}

/// The immersion's state at the foot of layer `y` ([`analyse`] step 4):
/// what a shape's region above its first `y - y_lo` layers is found from
/// (`layer_drop.rs` takes it up again over the layers a level drop changed).
pub(super) struct Climb<'a> {
    /// The body's water, by layer.
    pub(super) wl: &'a BTreeMap<i32, Layer>,
    /// The pool's layers from `y` up.
    pub(super) pool: BTreeMap<i32, Layer>,
    /// The immersion's seeds from `y` up.
    pub(super) seeds_at: BTreeMap<i32, Layer>,
    /// The air the region took in layer `y - 1`.
    pub(super) prev: Layer,
    /// Fill the region holds under `y`.
    pub(super) cum: i64,
    pub(super) y: i32,
}

impl Climb<'_> {
    /// Push the region's layers from `y` onto `shape` until it stops, and
    /// set its cap. `rd.frontier` reports a frontier met.
    pub(super) fn run(
        self,
        rd: &mut Reader<'_>,
        shape: &mut Shape,
        need: i64,
        max: u64,
        sea: &dyn Fn(Col, i32) -> u64,
    ) {
        let Climb {
            wl,
            mut pool,
            mut seeds_at,
            mut prev,
            mut cum,
            mut y,
        } = self;
        let (y_lo, puddle) = (shape.y_lo, shape.puddle);
        let budget = spill_budget(need);
        loop {
            let mut s = seeds_at.remove(&y).unwrap_or_default();
            for (&c, &m) in &prev {
                let a = m & rd.layer(c, y).0;
                if a != 0 {
                    *s.entry(c).or_insert(0) |= a;
                }
            }
            let p = pool.remove(&y).unwrap_or_default();
            if s.is_empty() && p.is_empty() && pool.is_empty() && seeds_at.is_empty() {
                shape.cap = Some(Cap::Sealed);
                break;
            }
            let (u, over, spill) = layer_flood(rd, &s, y, &prev, max, budget, sea);
            if over || rd.frontier || y - y_lo > MAX_LAYERS {
                shape.cap = Some(Cap::Frontier);
                break;
            }
            // Foreign water touching this layer's region, and air under it.
            let mut contact: Option<IVec3> = None;
            let mut touched = Cells::new();
            let wy = wl.get(&y);
            for (&c, &m) in &side(&u) {
                let (_, water) = rd.layer(c, y);
                let foreign = m & water & !wy.and_then(|l| l.get(&c)).copied().unwrap_or(0);
                if foreign != 0 {
                    note(&mut contact, voxel(c, y, foreign.trailing_zeros()));
                    or_cells(&mut touched, c, y, foreign);
                }
            }
            for (&c, &m) in &u {
                for dy in [1, -1] {
                    let water = rd.layer(c, y + dy).1;
                    let own = wl
                        .get(&(y + dy))
                        .and_then(|l| l.get(&c))
                        .copied()
                        .unwrap_or(0);
                    let foreign = m & water & !own;
                    if foreign != 0 {
                        note(&mut contact, voxel(c, y + dy, foreign.trailing_zeros()));
                        or_cells(&mut touched, c, y + dy, foreign);
                    }
                }
            }
            // A layer that spills holds no level, so the water over the cap
            // leaves at the spill even where other water touches the layer
            // (puddles on a terrace, full to the brim, merged at the sill
            // to share a level that could not rise, split again when found
            // from one seed, and merged at the next inflow).
            if let Some(at) = spill {
                shape.cap = Some(Cap::Spill { at });
                break;
            }
            if let Some(at) = contact {
                shape.cap = Some(Cap::Contact { at });
                shape.contacts = touched;
                break;
            }
            let mut rows: Layer = p;
            for (c, m) in &u {
                *rows.entry(*c).or_insert(0) |= m;
            }
            let n: u64 = rows.values().map(|m| m.count_ones() as u64).sum();
            shape.region.push(rows.into_iter().collect());
            shape.counts.push(n);
            cum += n as i64 * FILL as i64;
            prev = u;
            y += 1;
            // A puddle that holds its volume needs nothing over its layer
            // (hundreds of them flooded the meadow's air each refresh).
            if (puddle || y > shape.top)
                && pool.is_empty()
                && (puddle || seeds_at.is_empty())
                && cum >= need
            {
                shape.cap = Some(Cap::Explored);
                break;
            }
        }
    }
}

/// Whether held group `h` opens to air over `level` (fill units): an air
/// voxel beside or under one of its voxels whose floor stands at or over
/// the level, as the anchor rule measures a dried anchor. Water there is
/// under less than the air's pressure, so air gets in (a siphon's intake
/// surfaced) and the group drains; under the level such an opening is an
/// outlet instead.
pub(crate) fn surfaced(rd: &mut Reader<'_>, h: &Held, level: i64) -> bool {
    let f = FILL as i64;
    let dirs = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::NEG_Y];
    for (k, m) in &h.cells {
        let base = super::flood::unbkey(*k) * 8;
        if (base.y as i64 + 8) * f <= level {
            continue;
        }
        for v in brick_voxels(base, m) {
            if (v.y as i64) * f >= level && dirs.into_iter().any(|d| rd.is_air(v + d)) {
                return true;
            }
        }
    }
    false
}

/// The level held group `h` of a body with no free surface (`owned` its
/// water) stands under: the top of the highest water outside the body it
/// touches (another body's or the columns'), its intake; `i64::MIN` when
/// it touches none (nothing holds it up). The level [`surfaced`] measures
/// it against.
pub(crate) fn pressed(rd: &mut Reader<'_>, owned: &Cells, h: &Held) -> i64 {
    let mut top = i64::MIN;
    for (k, m) in &h.cells {
        for v in brick_voxels(super::flood::unbkey(*k) * 8, m) {
            for d in [
                IVec3::X,
                IVec3::NEG_X,
                IVec3::Y,
                IVec3::NEG_Y,
                IVec3::Z,
                IVec3::NEG_Z,
            ] {
                let n = v + d;
                if (n.y as i64 + 1) * (FILL as i64) > top && !has(owned, n) && rd.is_wet(n) {
                    top = (n.y as i64 + 1) * FILL as i64;
                }
            }
        }
    }
    top
}

/// Whether held group `h` touches water of `owned` (its body's) outside it:
/// a group whose anchor dried but still meets its body's water elsewhere (a
/// siphon's far leg in a lower pool) stays with the body (split off, it
/// merged back at its first refresh and split again, a new id every round).
pub(crate) fn touches_rest(owned: &Cells, h: &Held) -> bool {
    let dirs = [
        IVec3::X,
        IVec3::NEG_X,
        IVec3::Y,
        IVec3::NEG_Y,
        IVec3::Z,
        IVec3::NEG_Z,
    ];
    h.cells.iter().any(|(k, m)| {
        brick_voxels(super::flood::unbkey(*k) * 8, m).any(|v| {
            dirs.into_iter()
                .any(|d| has(owned, v + d) && !has(&h.cells, v + d))
        })
    })
}

/// The voxels of brick `base` (its origin voxel) set in `m`.
fn brick_voxels(base: IVec3, m: &[u64; 8]) -> impl Iterator<Item = IVec3> + '_ {
    m.iter().enumerate().flat_map(move |(z, &word)| {
        let mut bits = word;
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let i = bits.trailing_zeros() as i32;
            bits &= bits - 1;
            Some(base + IVec3::new(i & 7, i >> 3, z as i32))
        })
    })
}

/// The openings under `level` beside or below water `w` that `shape`'s
/// region does not hold, in key order (at most `limit`), and how many.
pub(crate) fn outlets(
    rd: &mut Reader<'_>,
    w: &Cells,
    shape: &Shape,
    level: i64,
    limit: usize,
) -> (Vec<Outlet>, u32) {
    use rayon::prelude::*;
    let all = layers(w);
    let list: Vec<(i32, &Layer)> = all.iter().map(|(y, l)| (*y, l)).collect();
    // A layer a task, from the bricks read so far (a lake's search, 6 ms on
    // one thread; four layers a task left a river's 25, 113 to 9, 429
    // columns each, 15 ms on the pool); the layers' outlets in layer order,
    // as one walk up the layers lists them.
    let sh = rd.shared();
    let per: Vec<LayerOutlets> = (0..list.len())
        .into_par_iter()
        .map(|i| {
            let (y, l) = list[i];
            let below = (i > 0 && list[i - 1].0 == y - 1).then(|| list[i - 1].1);
            layer_outlets(&sh, y, l, below, shape, level)
        })
        .collect();
    let mut out = Vec::new();
    let mut n = 0u32;
    let mut fresh = Vec::new();
    let mut unloaded = false;
    for l in per {
        n += l.count;
        out.extend(l.out);
        fresh.extend(l.fresh);
        unloaded |= l.unloaded;
    }
    rd.book_shared(fresh, unloaded);
    out.truncate(limit);
    (sort_outlets(out), n)
}

/// `out` in key order of the open voxel, those with the same one in the
/// order found: a stable sort's order, by an unstable sort of keys holding
/// the index (a flood's film bodies list 70, 000-110, 000 outlets, 3-5 ms
/// of a refresh).
pub(super) fn sort_outlets(out: Vec<Outlet>) -> Vec<Outlet> {
    use rayon::slice::ParallelSliceMut;
    if out.len() < 2 {
        return out;
    }
    let pack = crate::water::core::flow::pack;
    let mut keys: Vec<u128> = out
        .iter()
        .enumerate()
        .map(|(i, o)| pack((o.open.z, o.open.y, o.open.x), i))
        .collect();
    if keys.len() >= PAR_SORT {
        keys.par_sort_unstable();
    } else {
        keys.sort_unstable();
    }
    keys.iter()
        .map(|k| out[(k & 0xFFFF_FFFF) as usize])
        .collect()
}

/// Outlets from which their sort runs on the pool.
const PAR_SORT: usize = 8192;

/// One layer's part of [`outlets`].
struct LayerOutlets {
    /// Its outlets in the order the search meets them.
    out: Vec<Outlet>,
    count: u32,
    /// The bricks read that the reader had not read.
    fresh: Vec<IVec3>,
    /// Whether one of them was not loaded.
    unloaded: bool,
}

/// The outlets of layer `y` (rows `l`, the body's water; `below` its rows
/// in layer `y - 1`).
fn layer_outlets(
    sh: &super::flood::Shared<'_>,
    y: i32,
    l: &Layer,
    below: Option<&Layer>,
    shape: &Shape,
    level: i64,
) -> LayerOutlets {
    let mut out = Vec::new();
    let mut n = 0u32;
    let mut fresh = Vec::new();
    let mut unloaded = false;
    let f = FILL as i64;
    // An opening beside the water runs while the level stands over its sill
    // (the weir's head, however thin; the face law and the film rule decide
    // the flow), one below it while the level is over its centre (a side
    // opening needed half a voxel of head, so a tank shallower than that
    // kept its last half voxel for ever).
    let mut add = |cell: IVec3, open: IVec3, out: &mut Vec<Outlet>| {
        let head = level - open.y as i64 * f - f / 2;
        let runs = if open.y == cell.y {
            level > open.y as i64 * f
        } else {
            head > 0
        };
        if runs && !shape.contains(open) {
            n += 1;
            out.push(Outlet { cell, open, head });
        }
    };
    for (c, m) in side(l) {
        let mut bits = m & sh.open_row(c, y, &mut fresh, &mut unloaded);
        if bits == 0 {
            continue;
        }
        // Per bit, whether the water is beside it at +x, -x, +z, -z (four
        // tree lookups an opening, 72, 000 openings a snapped group's
        // refresh).
        let at = |cc: Col| l.get(&cc).copied().unwrap_or(0);
        let here = at(c);
        let px = ((here >> 1) & NOT_X7) | ((at((c.0, c.1 + 1)) & !NOT_X0) << 7);
        let nx = ((here << 1) & NOT_X0) | ((at((c.0, c.1 - 1)) & !NOT_X7) >> 7);
        let pz = (here >> 8) | ((at((c.0 + 1, c.1)) & 0xFF) << 56);
        let nz = (here << 8) | ((at((c.0 - 1, c.1)) >> 56) & 0xFF);
        while bits != 0 {
            let i = bits.trailing_zeros();
            bits &= bits - 1;
            let open = voxel(c, y, i);
            if shape.puddle {
                // A puddle's voxels hold, beside ground and at a drop's
                // edge alike (one at a terrace's lip drained to a film
                // body, and fed the terraces below it for a minute).
                continue;
            }
            let cell = [
                (px, IVec3::X),
                (nx, IVec3::NEG_X),
                (pz, IVec3::Z),
                (nz, IVec3::NEG_Z),
            ]
            .into_iter()
            .find(|(m, _)| (m >> i) & 1 != 0)
            .map_or(open, |(_, d)| open + d);
            add(cell, open, &mut out);
        }
    }
    // Under the body's own water is no opening (every row of a lake was
    // read again beneath it, 9 ms of a cold start's refresh).
    let mut un = below.into_iter().flat_map(|b| b.iter()).peekable();
    for (&c, &m) in l {
        while un.next_if(|(k, _)| **k < c).is_some() {}
        let wet = un.next_if(|(k, _)| **k == c).map_or(0, |(_, r)| *r);
        if m & !wet == 0 {
            continue;
        }
        let mut bits = m & !wet & sh.open_row(c, y - 1, &mut fresh, &mut unloaded);
        while bits != 0 {
            let i = bits.trailing_zeros();
            bits &= bits - 1;
            let cell = voxel(c, y, i);
            add(cell, cell - IVec3::Y, &mut out);
        }
    }
    LayerOutlets {
        out,
        count: n,
        fresh,
        unloaded,
    }
}

/// Orifice flow through one voxel face under `head` (fill units), fill
/// units per water step at `steps_per_s` steps a second: `C_d A √(2 g h)`
/// with C_d 0.6 (orifice discharge faces), in integers (no libm in state; outlets only
/// report until columns exist).
pub fn orifice_flow(head: i64, steps_per_s: u32) -> i64 {
    if head <= 0 {
        return 0;
    }
    if head < 1 << 30 {
        // The same integers in 64 bits (the solve's floor and jet faces
        // call this per row each substep): `h_um` under 2^36, its product
        // with 2 g under 2^61, `v_um` under 2^31.
        let h_um = head as u64 * 1_000_000 / (FILL as u64 * 16);
        let v_um = (2 * 9_810_000u64 * h_um).isqrt();
        let fill_per_s = 6 * 16 * v_um * FILL as u64 / (10 * 1_000_000);
        return (fill_per_s / steps_per_s.max(1) as u64) as i64;
    }
    // h in µm: head / FILL voxels of 1/16 m.
    let h_um = head as u128 * 1_000_000 / (FILL as u128 * 16);
    // v in µm/s: √(2 g h) with g = 9.81 m/s² = 9.81e6 µm/s².
    let v_um = (2 * 9_810_000u128 * h_um).isqrt();
    // Q = 0.6 (1/16 m)² v m³/s = 0.6 · 16 v voxels/s (v in m/s).
    let fill_per_s = 6 * 16 * v_um * FILL as u128 / (10 * 1_000_000);
    (fill_per_s / steps_per_s.max(1) as u128) as i64
}
