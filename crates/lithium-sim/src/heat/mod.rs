//! The sparse heat field (`docs/systems/heat.md`): a temperature per level
//! 0 brick, only for bricks near something hot, in a `BTreeMap` keyed by
//! the packed brick coordinate in (z, y, x) order. A brick not in the map
//! is at the ambient temperature, `[heat] ambient_c`.
//!
//! Per tick, on the main thread before the work list (`HeatField::tick`):
//! sources are counted in the bricks the journal touched (and, for writes
//! that are not the water's, their face neighbours); due hot bricks step
//! (conduction, loss to ambient, drive towards their hottest source; all
//! read the map from before the step); neighbours they would warm by
//! `spawn_c` enter; sourceless bricks near ambient leave. Then every
//! brick holding a source radiates over a sphere around its source
//! voxels ([`reach`]): that is the heat the rules feel per voxel, and a
//! stepped source wakes the simulation bricks in its sphere that hold a
//! material a near-heat reaction row could change at that heat.

mod cells;
pub(crate) mod reach;
pub mod settings;
mod step;

use std::collections::BTreeMap;

use glam::IVec3;
use lithium_core::World;
use lithium_core::brick::zero_bytes;
use lithium_core::journal::BrickChange;
use lithium_core::{HeatCellRecord, HeatRecord, MaterialRegistry};
use rayon::prelude::*;

pub(crate) use reach::HeatRead;
use reach::{Centroid, Near, Radiant};
pub use settings::{DEFAULT_REACH, HeatSettings, HeatSourceConfig, MAX_REACH};
use settings::{SourceTable, mc};

use crate::exec::may_hold;
use crate::rule::RuleError;
use crate::state::{SimState, loaded};
use crate::view::brick_ref;
use lithium_core::refs::BrickRefKind;

/// Offset that makes brick coordinates non-negative in a key.
const OFFSET: i32 = 1 << 20;
/// Bits per coordinate in a key.
const BITS: u32 = 21;
/// The six face directions, in the order rows and steps visit them.
pub(crate) const FACES: [IVec3; 6] = [
    IVec3::X,
    IVec3::NEG_X,
    IVec3::Y,
    IVec3::NEG_Y,
    IVec3::Z,
    IVec3::NEG_Z,
];
/// A wake threshold no temperature passes.
pub const NO_WAKE: i32 = i32::MAX;
/// Cell flag: its sources were counted at least once (a cell made by
/// spreading has not been).
pub const COUNTED: u8 = 1;

/// The key of level 0 brick `b` (heat-math §1): `u64` order is
/// (z, y, x) order; `None` beyond 2^20 bricks from the origin.
pub fn pack(b: IVec3) -> Option<u64> {
    let ok = |c: i32| (-OFFSET..OFFSET).contains(&c);
    if !(ok(b.x) && ok(b.y) && ok(b.z)) {
        return None;
    }
    let u = |c: i32| (c + OFFSET) as u64;
    Some((u(b.z) << (2 * BITS)) | (u(b.y) << BITS) | u(b.x))
}

/// The brick of key `k`.
pub fn unpack(k: u64) -> IVec3 {
    let mask = (1u64 << BITS) - 1;
    let c = |s: u32| ((k >> s) & mask) as i32 - OFFSET;
    IVec3::new(c(0), c(BITS), c(2 * BITS))
}

/// A brick's count: (weight, hottest source, wake, the centroid of its
/// source voxels in sixteenths).
type Count = (u16, u8, i32, IVec3);

/// One hot brick (16 bytes; heat.md §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeatCell {
    /// Temperature, milli-degrees Celsius.
    pub t: i32,
    /// Low 32 bits of the tick of its last step.
    pub last: u32,
    /// The lowest near-heat reaction threshold of a material it holds,
    /// m°C ([`NO_WAKE`]: none): a source whose sphere brings a voxel of
    /// the brick above it wakes the brick.
    pub wake: i32,
    /// Source weight, per mille.
    pub weight: u16,
    /// Its hottest source material (0: none).
    pub src: u8,
    /// [`COUNTED`].
    pub flags: u8,
}

const _: () = assert!(std::mem::size_of::<HeatCell>() == 16);

/// What the field did in the last tick.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HeatStats {
    /// Hot bricks after the tick.
    pub cells: u32,
    /// Cells stepped.
    pub stepped: u32,
    /// Cells whose step waited for the budget.
    pub deferred: u32,
    /// Bricks recounted from the journal.
    pub recounted: u32,
    /// Cells that entered (sources and spread).
    pub entered: u32,
    /// Cells that left.
    pub slept: u32,
    /// Entries refused at `max_bricks`.
    pub refused: u32,
    /// Simulation bricks woken.
    pub woken: u32,
    /// The hottest cell, m°C (0 with none).
    pub max_mc: i32,
    /// Milliseconds of the field's work.
    pub ms: f32,
}

/// The settings in the integers the step uses.
#[derive(Debug, Clone, Copy)]
struct Coefficients {
    every: u32,
    kd: i64,
    ka: i64,
    ks: i64,
    spawn: i32,
    sleep: i32,
    ambient: i32,
    per_tick: usize,
    max: usize,
}

/// The heat field (see the module docs).
#[derive(Debug)]
pub struct HeatField {
    k: Coefficients,
    table: SourceTable,
    /// Per material: the lowest near-heat reaction threshold, m°C.
    wake_table: [i32; 256],
    cells: cells::Cells,
    stats: HeatStats,
    touched: Vec<u64>,
    /// The recount's bricks to count (key, brick) and their counts.
    todo: Vec<(u64, IVec3, Count)>,
    due: Vec<(u64, HeatCell)>,
    /// The step's (key, new temperature, ambient) and shares to the
    /// neighbours without a cell, per due cell.
    stepped: Vec<step::Stepped>,
    spawns: Vec<(u64, i32, i32)>,
    reach: BTreeMap<(i32, i32, i32), bool>,
    wakes: Vec<IVec3>,
    /// The centroid of each source cell's source voxels (sixteenths;
    /// derived from the world, so a save does not keep it).
    centroids: BTreeMap<u64, IVec3>,
    /// The source cells as the rules feel them, in key order, rebuilt
    /// every tick ([`reach`]).
    radiants: Vec<Radiant>,
    /// Bricks a sphere can reach beyond its own: `ceil(max reach / 8)`.
    reach_k: i32,
    /// Whether any material has a near-heat row (else nothing wakes).
    any_wake: bool,
}

impl HeatField {
    /// A field with settings `s` (checked: [`HeatSettings::problem`]),
    /// its sources resolved in `materials`, and `wake_table` (per
    /// material, the lowest near-heat reaction threshold, m°C).
    pub fn new(
        s: &HeatSettings,
        materials: &MaterialRegistry,
        wake_table: [i32; 256],
    ) -> Result<Self, RuleError> {
        if let Some(p) = s.problem() {
            return Err(RuleError::File(p));
        }
        let table = SourceTable::new(s, materials)?;
        let reach_k = (table.max_reach as i32 + 7) / 8;
        Ok(Self {
            k: Coefficients {
                every: s.every_ticks as u32,
                kd: s.conduct_per_mille as i64,
                ka: s.loss_per_mille as i64,
                ks: s.drive_per_mille as i64,
                spawn: mc(s.spawn_c),
                sleep: mc(s.sleep_c),
                ambient: mc(s.ambient_c),
                per_tick: s.bricks_per_tick as usize,
                max: s.max_bricks as usize,
            },
            table,
            any_wake: wake_table.iter().any(|&w| w != NO_WAKE),
            wake_table,
            cells: cells::Cells::default(),
            stats: HeatStats::default(),
            touched: Vec::new(),
            todo: Vec::new(),
            due: Vec::new(),
            stepped: Vec::new(),
            spawns: Vec::new(),
            reach: BTreeMap::new(),
            wakes: Vec::new(),
            centroids: BTreeMap::new(),
            radiants: Vec::new(),
            reach_k,
        })
    }

    /// The hot bricks, in key order.
    pub fn cells(&self) -> impl Iterator<Item = (IVec3, &HeatCell)> {
        self.cells.iter().map(|(k, c)| (unpack(*k), c))
    }

    /// Brick `b`'s cell.
    pub fn cell(&self, b: IVec3) -> Option<&HeatCell> {
        self.cells.get(&pack(b)?)
    }

    /// Number of hot bricks.
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// Whether no brick is hot.
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// What the last tick did.
    pub fn stats(&self) -> &HeatStats {
        &self.stats
    }

    /// The temperature voxel `v` feels, m°C, and whether a source's
    /// sphere holds it (heat-math §4): the ambient outside every sphere.
    pub fn temperature_at(&self, v: IVec3) -> (i32, bool) {
        HeatRead { field: self }.felt(&self.near_of(v >> 3), v)
    }

    /// The radiants that may reach brick `b`.
    fn near_of(&self, b: IVec3) -> Near {
        Near::of(&self.radiants, b, self.reach_k)
    }

    /// The bricks the last tick woke (the simulation sets them awake).
    pub(crate) fn wakes(&self) -> &[IVec3] {
        &self.wakes
    }

    /// Brick `b`'s temperature for a neighbour's step: its cell's, else
    /// the ambient.
    fn temperature(&self, b: IVec3) -> (i32, bool) {
        match pack(b).and_then(|k| self.cells.get(&k)) {
            Some(c) => (c.t, true),
            None => (self.k.ambient, false),
        }
    }

    /// Whether chunk `c` steps now (in an anchor's reach, its
    /// neighbourhood loaded), cached for the tick.
    fn steps(&mut self, world: &World, state: &SimState, c: IVec3) -> bool {
        *self
            .reach
            .entry((c.z, c.y, c.x))
            .or_insert_with(|| state.in_region(world, c))
    }

    /// Count brick `b`'s sources and wake threshold: (weight, hottest
    /// source, wake, the centroid of its source voxels in sixteenths).
    fn count(&self, world: &World, b: IVec3) -> Count {
        let mut centroid = Centroid::default();
        let full = &self.table.full;
        let i = match brick_ref(world, b) {
            BrickRefKind::Empty => return self.summarise(std::iter::empty(), &centroid, b),
            BrickRefKind::Uniform(m) => {
                return self.summarise(std::iter::once((m, 512)), &centroid, b);
            }
            BrickRefKind::Pool(i) => i,
        };
        let v = &world.brick_data(i).voxels;
        let rows = v.as_chunks::<8>().0;
        if let Some(ids) = world.bricks.materials()[i as usize].ids() {
            // Its few materials known (the simulation's writes keep them):
            // each one's voxels eight at a time.
            let mut present = [(0u8, 0u16); 8];
            present[1..=ids.len()]
                .iter_mut()
                .zip(ids)
                .for_each(|(p, &m)| p.0 = m);
            present[1..=ids.len()].sort_unstable();
            let mut solid = 0;
            for p in &mut present[1..=ids.len()] {
                let splat = u64::from(p.0) * 0x0101_0101_0101_0101;
                let source = full[p.0 as usize] != 0;
                for (r, row) in rows.iter().enumerate() {
                    let eq = zero_bytes(u64::from_le_bytes(*row) ^ splat);
                    if eq == 0 {
                        continue;
                    }
                    let n = eq.count_ones() as i32;
                    p.1 += n as u16;
                    if source {
                        const X1: u64 = 0x8000_8000_8000_8000;
                        const X2: u64 = 0x8080_0000_8080_0000;
                        const X4: u64 = 0x8080_8080_0000_0000;
                        let sx = (eq & X1).count_ones()
                            + 2 * (eq & X2).count_ones()
                            + 4 * (eq & X4).count_ones();
                        centroid.add(sx as i32, (r & 7) as i32, (r >> 3) as i32, n);
                    }
                }
                solid += p.1;
            }
            present[0].1 = 512 - solid;
            let present = present[..=ids.len()].iter().copied().filter(|p| p.1 > 0);
            return self.summarise(present, &centroid, b);
        }
        let mut counts = [0u16; 256];
        // A row of one material at once (a fire's bed is rows of embers
        // and air). Row r is y = r % 8, z = r / 8 (index x + 8 y + 64 z).
        for (r, row) in rows.iter().enumerate() {
            let (y, z) = ((r & 7) as i32, (r >> 3) as i32);
            let m = row[0];
            if u64::from_ne_bytes(*row) == u64::from(m) * 0x0101_0101_0101_0101 {
                counts[m as usize] += 8;
                if full[m as usize] != 0 {
                    centroid.add(28, y, z, 8);
                }
            } else {
                for (x, &m) in row.iter().enumerate() {
                    counts[m as usize] += 1;
                    if full[m as usize] != 0 {
                        centroid.add(x as i32, y, z, 1);
                    }
                }
            }
        }
        let present = counts
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .map(|(m, &n)| (m as u8, n));
        self.summarise(present, &centroid, b)
    }

    /// The count of brick `b` from its materials and their voxels
    /// (`present`, ascending material) and its sources' `centroid`.
    fn summarise(
        &self,
        present: impl Iterator<Item = (u8, u16)>,
        centroid: &Centroid,
        b: IVec3,
    ) -> Count {
        let (mut weight, mut src, mut drive, mut wake) = (0u32, 0u8, i32::MIN, NO_WAKE);
        for (m, n) in present {
            let m = m as usize;
            wake = wake.min(self.wake_table[m]);
            let full = self.table.full[m];
            if full == 0 {
                continue;
            }
            weight += n as u32 * 1000 / full as u32;
            if self.table.drive[m] > drive {
                drive = self.table.drive[m];
                src = m as u8;
            }
        }
        (weight.min(1000) as u16, src, wake, centroid.global(b))
    }

    /// One tick (see the module docs): `journal` is what the simulation
    /// drained this tick.
    pub(crate) fn tick(
        &mut self,
        world: &World,
        state: &SimState,
        journal: &[BrickChange],
        t: u64,
    ) {
        let start = std::time::Instant::now();
        self.wakes.clear();
        self.stats = HeatStats::default();
        self.reach.clear();
        if self.cells.is_empty() && (journal.is_empty() || self.table.is_empty()) {
            self.radiants.clear();
            return;
        }
        self.recount(world, state, journal, t);
        self.step(world, state, t);
        self.radiate(world, t);
        self.stats.cells = self.cells.len() as u32;
        self.stats.max_mc = self.cells.values().map(|c| c.t).max().unwrap_or(0);
        self.stats.ms = start.elapsed().as_secs_f32() * 1000.0;
    }

    /// Count sources where the journal wrote (heat-math §3).
    fn recount(&mut self, world: &World, state: &SimState, journal: &[BrickChange], t: u64) {
        let mut touched = std::mem::take(&mut self.touched);
        touched.clear();
        // Keys shifted up one, the low bit set for a written brick's
        // neighbour: a brick both written and beside a write keeps the
        // write's entry.
        for e in journal {
            let water = e.source.is_water();
            if let Some(k) = pack(e.brick)
                && (!water || self.cells.contains_key(&k))
            {
                touched.push(k << 1);
            }
            if !water {
                touched.extend(
                    FACES
                        .iter()
                        .filter_map(|d| pack(e.brick + *d).map(|k| k << 1 | 1)),
                );
            }
        }
        touched.sort_unstable();
        touched.dedup_by_key(|k| *k >> 1);
        // Which bricks count and their counts, in parallel (pure reads of
        // the world and the cells; a fire's 3, 600 bricks a tick took 4 ms
        // on one thread), then entered in key order.
        let mut todo = std::mem::take(&mut self.todo);
        todo.clear();
        {
            let field = &*self;
            todo.par_extend(touched.par_iter().filter_map(|&e| {
                let (k, beside) = (e >> 1, e & 1 != 0);
                let b = unpack(k);
                if !loaded(world, b >> 3) {
                    return None;
                }
                // Unwritten, a counted cell counts as it did (every write
                // is in the journal) and a brick without a cell or a source
                // material counts nothing (a fire's bed and its neighbours,
                // 11, 000 bricks a tick, took 4 ms).
                let has = match field.cells.get(&k) {
                    Some(c) if beside && c.flags & COUNTED != 0 => return None,
                    Some(_) => true,
                    None => false,
                };
                if !has
                    && (field.table.is_empty()
                        || !may_hold(world, b, |m| field.table.full[m as usize] != 0))
                {
                    return None;
                }
                Some((k, b, field.count(world, b)))
            }));
        }
        for &(k, b, (weight, src, wake, centroid)) in &todo {
            self.stats.recounted += 1;
            let had = self.cells.update(k, |c| {
                c.weight = weight;
                c.src = src;
                c.wake = wake;
                c.flags |= COUNTED;
            });
            if had.is_some() {
                if weight > 0 {
                    self.centroids.insert(k, centroid);
                } else {
                    self.centroids.remove(&k);
                }
                continue;
            }
            if weight == 0 || !self.steps(world, state, b >> 3) {
                continue;
            }
            if self.cells.len() >= self.k.max {
                self.stats.refused += 1;
                continue;
            }
            let a = self.k.ambient;
            self.cells.insert(
                k,
                HeatCell {
                    t: a,
                    last: (t as u32).wrapping_sub(self.k.every),
                    wake,
                    weight,
                    src,
                    flags: COUNTED,
                },
            );
            self.centroids.insert(k, centroid);
            self.stats.entered += 1;
        }
        self.touched = touched;
        self.todo = todo;
    }

    /// A digest of every cell, kept as the cells change (folded into
    /// the state hash when the field is not empty; heat-math §8).
    pub fn digest(&self) -> u64 {
        self.cells.digest()
    }

    /// The field as a save keeps it.
    pub fn record(&self) -> HeatRecord {
        HeatRecord {
            cells: self
                .cells
                .iter()
                .map(|(k, c)| HeatCellRecord {
                    brick: unpack(*k),
                    t: c.t,
                    last: c.last,
                    wake: c.wake,
                    weight: c.weight,
                    src: c.src,
                    flags: c.flags,
                })
                .collect(),
        }
    }

    /// Replace the cells with a save's.
    pub fn restore(&mut self, r: &HeatRecord) {
        self.cells.clear();
        self.centroids.clear();
        self.radiants.clear();
        for c in &r.cells {
            if let Some(k) = pack(c.brick) {
                self.cells.insert(
                    k,
                    HeatCell {
                        t: c.t,
                        last: c.last,
                        wake: c.wake,
                        weight: c.weight,
                        src: c.src,
                        flags: c.flags,
                    },
                );
            }
        }
    }

    /// Forget every cell (a reset).
    pub fn clear(&mut self) {
        self.cells.clear();
        self.centroids.clear();
        self.radiants.clear();
    }
}

/// `round(x / 1000)` with halves up, in `i64` (heat-math §2).
fn round_div(x: i64) -> i64 {
    (x + 500).div_euclid(1000)
}

#[cfg(test)]
mod tests;
