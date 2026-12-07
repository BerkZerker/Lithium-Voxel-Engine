//! Bodies: all still water as objects with a level (water.md "Bodies",
//! water-math §22).
//!
//! A body is a connected set of still water voxels (6-connected through
//! water) that the world holds as `WATER` voxels, so every voxel reader
//! keeps working; the core keeps an index: the voxels it owns, its
//! volume to the fill unit, and its [`shape`] (pool, held water,
//! the region its level fills, the hypsometry, the cap). Its level is
//! derived from its volume by a walk up the layer counts, so a lake
//! costs nothing until its volume changes or something edits it.
//!
//! - **Level and voxels.** The level is fill units above `y = 0`
//!   (`FILL` per voxel). A region voxel of layer `y` is water while
//!   `y * FILL < level` (a partial top layer is written whole); the
//!   difference between the volume and the voxels it owns is
//!   [`super::WaterCore::fill`] (negative while the top layer is
//!   partial), so the conserved total stays exact.
//! - **Events** in body-id order each tick (`step.rs`): journal writes
//!   (water removed, displaced by a solid, placed), stream-in of new chunks,
//!   and then per touched body a refresh that merges what its water touches,
//!   splits what no longer connects, moves the level and writes the layers
//!   that changed. A body over its cap merges at a sill, spills its excess
//!   (it falls from the spill point through a fall stream), or keeps it when
//!   sealed.
//! - **Seas** are bodies that reach a chunk not loaded or more than
//!   [`MAX_CELLS`] voxels: their level is fixed and the ledger's `sea`
//!   entry books what they give and take.
//!
//! Integer volumes throughout; bodies by stable id in a `BTreeMap`, visited
//! in id order, voxels in key order.

mod blocks;
mod cells;
mod cost;
mod discover;
mod display;
mod dry;
mod dug;
mod finish;
pub(crate) mod flood;
#[cfg(test)]
mod flood_tests;
mod index;
mod intake;
mod join;
mod layer_drop;
mod listing;
mod nearest;
mod partial;
mod patch;
#[cfg(test)]
mod patch_tests;
mod relevel;
mod sea;
#[cfg(test)]
mod sea_tests;
pub mod shape;
mod sight;
#[cfg(test)]
mod sight_tests;
mod sill;
mod skin;
mod spill;
#[cfg(test)]
mod spill_tests;
mod step;
mod steps;
#[cfg(test)]
mod steps_tests;
mod still;
#[cfg(test)]
mod still_tests;
#[cfg(test)]
mod stream_tests;
#[cfg(test)]
mod tests;
mod wake;
mod window;
pub(crate) mod write;

pub(crate) use wake::Woken;

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

pub use cost::BodyStats;
pub use patch::PATCH_MIN_BRICKS;
pub use shape::{Cap, Outlet, orifice_flow};
pub use steps::STEP_MIN_BRICKS;

use flood::{BKey, Cells};
use shape::Shape;

use crate::state::Key;

/// Bricks of streamed water the stream-in takes into discovery a tick at
/// most: new chunks' water is taken in nearest the anchors first, the first
/// chunk whatever it holds; the rest waits for the next ticks. A reach
/// moving at 9 m/s brings in a row of sea chunks (50,000 bricks) every 9
/// ticks.
pub const TAKE_IN_PER_TICK: usize = 2048;
/// Chunks the stream-in takes in a tick at most, nearest the anchors first
/// (4, 096 without water take about 1 ms; a 128 m reach's chunk step brings
/// in 3, 400).
pub const SCAN_PER_TICK: usize = 4096;
/// Waiting chunks whose load the stream-in tests a tick at most, nearest
/// the anchors first: past them a loaded chunk waits for a tick.
pub const SCAN_LOOK_PER_TICK: usize = 32_768;
/// New chunks whose water is read in parallel at a time while the
/// take-in budget lasts.
pub(crate) const TAKE_IN_BATCH: usize = 64;
/// The largest such batch.
pub(crate) const TAKE_IN_BATCH_MAX: usize = 1024;
/// Chunks holding water a batch reads on the pool from (fewer: on this
/// thread). A chunk's read is 0.03 ms of work (0.04 at p90, 0.10 at most)
/// while a pool join waited up to 9 ms on a loaded machine (28 times the
/// reads' work); 64 chunks are about 2.6 ms read here, under such a wait.
pub(crate) const TAKE_IN_POOL_MIN: usize = 64;
/// Voxels a finite body may hold; a larger one is a sea (2^24, 4, 096 m³,
/// since refreshes of large bodies are bounded; at 2^22 the default pack's pit
/// lake, 4.5 M voxels, was a sea that never drained).
pub const MAX_CELLS: u64 = 1 << 24;
/// Voxels the discovery of new water reads per tick at most (more waits
/// for the next tick).
pub const DISCOVERY_PER_TICK: u64 = 1 << 23;
/// First-sight work a tick does at most, in voxels: the stream-in scan's
/// chunks ([`SIGHT_CHUNK`] each) up to a quarter of it, a discovery's flood
/// of streamed water (started while under half) and a new body's first
/// refresh (its voxels each). The nearest first; past the budget the rest
/// waits for the next tick, and the first item of a tick runs whatever it
/// costs. A tick whose new water fits finds it as before (in key order,
/// refreshed at once).
pub const SIGHT_PER_TICK: u64 = 1 << 22;
/// First-sight work of one chunk the stream-in scan takes in (its load
/// test and a byte search of its bricks; [`SIGHT_PER_TICK`]).
pub const SIGHT_CHUNK: u64 = 128;
/// Outlets a body lists (more are counted): all of them, so columns take
/// water from every outlet.
pub const OUTLETS_LISTED: usize = usize::MAX;

/// One body of still water (see the module docs).
#[derive(Debug, Clone)]
pub struct Body {
    id: u32,
    volume: i64,
    level: i64,
    infinite: bool,
    /// Voxels to find its water from (water) or its bed (air, a body
    /// with no water yet), in key order.
    seeds: Vec<IVec3>,
    /// The world's water voxels it owns.
    owned: Cells,
    written: u64,
    shape: Shape,
    excess: i64,
    outlets: Vec<Outlet>,
    /// Derived topology revision for cached column links; never saved or hashed.
    outlets_revision: u64,
    outlet_count: u32,
    /// Bricks it is indexed under.
    bricks: Vec<BKey>,
    /// Restored from a save: adopt the world's water without adding it.
    restored: bool,
    /// A bed: kept with no water ([`Bodies::bed`]).
    bed: bool,
    /// Merged at a sill this tick: its water is found from every seed
    /// until the level joins the parts.
    join: bool,
    /// Merged at a sill: while its level stands at this level (the sill's,
    /// fill units) or inside the layer under it ([`Body::keeps_parts`]),
    /// the parts it merged are found from all their seeds (they have not
    /// joined; found from one, they split off and met the sill again). Not
    /// saved: a save's settle clears it, as a load has none.
    parts_until: i64,
    /// Fill solids displaced from it since its last refresh (removed only
    /// if it is sealed and full).
    displaced: i64,
    /// Brick columns whose water or open voxels changed since its last
    /// refresh: a large body's refresh re-finds only these (`patch.rs`).
    /// Not saved: a load refreshes every body in full.
    changed: BTreeSet<flood::Col>,
    /// Refreshed by a patch since its last full refresh (a save refreshes
    /// it in full, as a load does).
    patched: bool,
    /// Its next refresh runs in full.
    full: bool,
    /// A sea's brick columns and the brick rows its water spans in each,
    /// for its outlets near the columns (`sea.rs`; derived at indexing).
    cols: BTreeMap<flood::Col, (i32, i32)>,
    /// The settle whose discovery found it ([`Bodies::settles`], 0: none or
    /// its water changed since): its first refresh checks its water is
    /// still a whole component instead of flooding it again (a tick or more
    /// later). Not saved.
    found_in: u64,
    /// A sea's frontier: the unloaded chunks its last full refresh's flood
    /// reached, less those loaded since, with those the floods of water
    /// joining it reached, in key order. While one is listed its water
    /// still reaches the frontier, so water joining it does not find it
    /// again (a sea under the cap was flooded whole at every chunk row it
    /// took in, up to 12.6 M voxels); empty, it is found again as before.
    /// Derived, not saved.
    frontier: Vec<IVec3>,
    /// Moves on at every indexing (its voxels or region may have
    /// changed): what its display levels were written for
    /// (`display.rs`). Derived, not saved.
    rev: u64,
    /// A sea's outlets near the columns as last listed (`sea.rs`).
    /// Derived, not saved.
    near_outlets: sea::NearOutlets,
}

impl Body {
    fn new(id: u32, seeds: Vec<IVec3>, volume: i64) -> Self {
        Self {
            id,
            volume,
            level: 0,
            infinite: false,
            seeds,
            owned: Cells::new(),
            written: 0,
            shape: Shape::default(),
            excess: 0,
            outlets: Vec::new(),
            outlets_revision: 0,
            outlet_count: 0,
            bricks: Vec::new(),
            restored: false,
            bed: false,
            join: false,
            parts_until: i64::MIN,
            displaced: 0,
            changed: BTreeSet::new(),
            patched: false,
            full: false,
            cols: BTreeMap::new(),
            found_in: 0,
            frontier: Vec::new(),
            rev: 0,
            near_outlets: sea::NearOutlets::default(),
        }
    }

    /// Stable id.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Fill units it holds (0 for a sea, whose volume is not kept).
    pub fn volume(&self) -> i64 {
        self.volume
    }

    /// Its level, fill units above `y = 0` (`FILL` per voxel): region
    /// voxels of layer `y` are water while `y * FILL < level`.
    pub fn level(&self) -> i64 {
        self.level
    }

    /// The first layer its level leaves dry (the voxel above the top of
    /// its water).
    pub fn surface_y(&self) -> i32 {
        (self.level + crate::water::FILL as i64 - 1).div_euclid(crate::water::FILL as i64) as i32
    }

    /// A sea: fixed level, unbounded volume.
    pub fn is_infinite(&self) -> bool {
        self.infinite
    }

    /// Moves on whenever it is indexed again (its water or region may have
    /// changed). Derived, not saved.
    pub fn revision(&self) -> u64 {
        self.rev
    }

    /// Water voxels of the world it owns.
    pub fn voxels(&self) -> u64 {
        self.written
    }

    /// Whether it owns the water voxel `v`.
    pub fn owns(&self, v: IVec3) -> bool {
        flood::has(&self.owned, v)
    }

    /// Whether the parts of its merge at a sill are kept: its level stands
    /// at the sill or inside the layer under it. A whole layer under the
    /// sill the parts are basins of their own, which its next full refresh
    /// splits (a lake draining under the sill it merged at was found again
    /// whole at every layer it lost, 17-21 ms each).
    pub(super) fn keeps_parts(&self) -> bool {
        let f = crate::water::FILL as i64;
        self.level <= self.parts_until && self.level > self.parts_until.saturating_sub(f)
    }

    /// Fill it holds outside its voxels: the partial top layer (negative)
    /// and any excess over its cap.
    pub fn balance(&self) -> i64 {
        if self.infinite {
            0
        } else {
            self.volume - self.written as i64 * crate::water::FILL as i64
        }
    }

    /// Fill its region holds up to its cap, and the held water.
    pub fn capacity(&self) -> i64 {
        self.shape.capacity() + self.held_voxels() as i64 * crate::water::FILL as i64
    }

    /// Voxels of held water (full tubes over a crest, flooded passages
    /// above their entry): they stay full while the body holds them.
    pub fn held_voxels(&self) -> u64 {
        self.shape.held_count()
    }

    /// Why its region stops where it does (`None` for a sea).
    pub fn cap(&self) -> Option<Cap> {
        self.shape.cap
    }

    /// Fill over its cap it could not place this tick (it waits there).
    pub fn excess(&self) -> i64 {
        self.excess
    }

    /// Openings under its level, in key order: where water leaves it into
    /// the columns.
    pub fn outlets(&self) -> &[Outlet] {
        &self.outlets
    }

    /// Revision of the outlet list, so unchanged column links can be reused.
    pub(crate) fn outlets_revision(&self) -> u64 {
        self.outlets_revision
    }

    /// Openings under its level, all of them.
    pub fn outlet_count(&self) -> u32 {
        self.outlet_count
    }

    /// Region voxels per layer, from layer [`Body::region_floor`]: the
    /// hypsometry.
    pub fn hypsometry(&self) -> &[u64] {
        &self.shape.counts
    }

    /// Where its excess spills over its rim, if it does (the stream from
    /// there is keyed by this voxel).
    pub(crate) fn spill_point(&self) -> Option<IVec3> {
        match self.shape.cap {
            Some(Cap::Spill { at }) => Some(at),
            _ => None,
        }
    }

    /// The lowest layer of its region.
    pub fn region_floor(&self) -> i32 {
        self.shape.y_lo
    }

    /// The volume a level `l` holds (the inverse of the level): region
    /// fill below `l` and the held water.
    pub fn volume_at(&self, l: i64) -> i64 {
        let f = crate::water::FILL as i64;
        let y = l.div_euclid(f) as i32;
        let n = self
            .shape
            .counts
            .get((y - self.shape.y_lo).max(0) as usize)
            .copied()
            .unwrap_or(0) as i64;
        let part = if y >= self.shape.y_lo && y < self.shape.cap_y() {
            n * l.rem_euclid(f)
        } else {
            0
        };
        self.shape.below(y) + part + self.held_voxels() as i64 * f
    }

    /// The level `volume` fill stands at (the inverse of
    /// [`Body::volume_at`]); a sea's is fixed.
    pub fn level_for(&self, volume: i64) -> i64 {
        if self.infinite {
            return self.level;
        }
        let held = self.held_voxels() as i64 * crate::water::FILL as i64;
        self.shape.level_of(volume - held).0
    }
}

/// Every body of one world and what links them to the voxels (see the
/// module docs).
#[derive(Debug, Default)]
pub(crate) struct Bodies {
    pub(crate) list: BTreeMap<u32, Body>,
    pub(crate) next: u32,
    /// Bricks to the bodies owning water or region voxels in them.
    index: BTreeMap<BKey, Vec<u32>>,
    /// Water of the world in no body yet (placed, streamed in).
    loose: Cells,
    /// The loose water a write placed (not streamed in): if it reaches no
    /// body it becomes columns.
    placed: Cells,
    /// Placed water that reached no body, for the columns to take.
    pub(crate) to_columns: Cells,
    /// Spill excess with nowhere to land, for the columns to take at the
    /// spill point: (open voxel, fill).
    pub(crate) spills: Vec<(IVec3, i64)>,
    /// Commands' writes in or beside a body's water since the last tick:
    /// (body, voxel), for the wake.
    pub(crate) woken_at: Vec<(u32, IVec3)>,
    /// Commands' writes that only placed water on or beside a body's water
    /// since the last tick: (body, voxel). The wake joins a small placement
    /// to its body or wakes the body there ([`Bodies::join_placed`]); taken
    /// in the tick that books them, so never saved.
    pub(crate) placed_at: Vec<(u32, IVec3)>,
    /// Bodies whose refresh found a held group with its intake surfaced,
    /// for the next wake. Not saved: a load refreshes every body, which
    /// finds them again.
    pub(crate) broken: BTreeSet<u32>,
    /// Bodies to refresh.
    dirty: BTreeSet<u32>,
    /// Bodies whose volume alone changed since their refresh (their level
    /// moves without a re-flood while it stays in its layer).
    levelled: BTreeSet<u32>,
    /// Chunks of the window whose water was taken in.
    scanned: BTreeSet<Key>,
    /// Chunks of the window not loaded or not taken in yet, in key order.
    unscanned: Vec<Key>,
    /// The same chunks nearest the anchors first (ties in key order), the
    /// order the scan looks at them in (a tick tests the front, not a 128 m
    /// reach's 147, 000 chunks).
    order: Vec<Key>,
    /// `order` lists other chunks than `unscanned` (listed again).
    order_stale: bool,
    /// The scratch the order is built in.
    sorter: nearest::Sorter,
    /// The scratch discovery's first-sight order is built in
    /// (`sight_order`).
    sight_buf: Vec<(i64, BKey)>,
    /// The window the chunks were listed for (`None`: list them again).
    window: Option<(IVec3, IVec3)>,
    /// The anchors the scan's order was made for.
    anchors: Vec<IVec3>,
    /// Refreshes run by the last step.
    pub(crate) refreshed: u32,
    /// Of them, bounded to the brick columns that changed (`patch.rs`).
    pub(crate) patched: u32,
    /// Voxels the last step's refreshes and discovery read (512 a brick
    /// read).
    pub(crate) visited: u64,
    /// A save's settle runs: every refresh runs in full until the next
    /// tick.
    settling: bool,
    /// Settles run (the serial [`Body::found_in`] names).
    settles: u64,
    /// A later round of this settle runs: a body it refreshes in full again
    /// waits for that round to find its outlets.
    more_rounds: bool,
    /// The voxels a finite body may hold, 0 for [`MAX_CELLS`] (tests
    /// lower it to make seas in small worlds).
    pub(crate) cap: u64,
    /// Bricks of a found sea it takes in a tick, 0 for
    /// [`join::JOIN_BRICKS_PER_TICK`] (tests lower it).
    pub(crate) join: usize,
    /// The voxels commands opened (brick, voxels), kept while water in no
    /// body is beside them: a body discovery finds beside one wakes there
    /// (`dug.rs`; derived, not saved: a save's settle finds all that
    /// water).
    commanded: Vec<(BKey, [u64; 8])>,
    /// Bodies discovery found whose first refresh waits for a tick with
    /// first-sight budget left ([`SIGHT_PER_TICK`]), in the order found.
    waiting: Vec<u32>,
    /// A discovery flood carried over ticks (derived, not saved: a save's
    /// settle runs it whole).
    partial: Option<partial::Partial>,
    /// Bricks that flood read this tick.
    flooded: u64,
    /// A found sea's water it has yet to take (`join.rs`).
    joining: Option<join::Joining>,
    /// Bricks of it joined this tick.
    joined: usize,
    /// The last tick's cost by stage (measured, not saved).
    pub(crate) cost: BodyStats,
    /// Bodies whose spill waits for the hole under it to fill (the core
    /// takes this tick's spills): refreshed again next tick
    /// (`Bodies::spill`).
    again: BTreeSet<u32>,
    /// First-sight work spent this tick ([`SIGHT_PER_TICK`]).
    spent: u64,
    /// The first-sight budget a tick, 0 for [`SIGHT_PER_TICK`] (tests
    /// lower it to spread small worlds).
    pub(crate) sight: u64,
    /// The stream-in's take-in a tick, 0 for [`TAKE_IN_PER_TICK`] (tests
    /// lower it to spread small worlds).
    pub(crate) take_in: usize,
    /// Loose water whose flood met water waiting to be taken in, or held
    /// water, and no body: a wall to floods and no seed until no chunk in
    /// `held_on` waits, then found in one flood (a sea streaming in is not
    /// flooded again on each of its 30 ticks).
    held_back: Cells,
    /// The waiting chunks whose water `held_back`'s floods met.
    held_on: BTreeSet<Key>,
    /// The display levels written per body (`display.rs`).
    shown: BTreeMap<u32, display::Shown>,
    /// The stray bodies' drying clocks (`dry.rs`; derived, not saved).
    dry: dry::Clocks,
    /// Still water no body holds, per chunk (`still.rs`; saved, hashed):
    /// what a chunk out of the world, or back and not yet found, keeps
    /// beyond its whole voxels.
    pub(crate) still: still::Still,
    /// Seas' bricks out of the world to let go of, per sea in id order
    /// ([`Bodies::let_go`]; derived from the window, not saved: a save's
    /// settle lets go of all).
    leaving: Vec<(u32, Vec<BKey>)>,
    /// The level 0 window the bodies last saw (chunks, inclusive).
    world_window: Option<(IVec3, IVec3)>,
    /// Bricks a sea lets go of a tick, 0 for
    /// [`still::LEAVE_BRICKS_PER_TICK`] (tests lower it).
    pub(crate) leave: usize,
    /// A large body's first refresh carried over ticks (`steps.rs`;
    /// derived, not saved: a save's settle runs it whole).
    steps: Option<steps::Steps>,
    /// Bodies whose first refresh in steps waits for the next tick: the
    /// one stepping and those waiting their turn (refreshed again then).
    step_wait: BTreeSet<u32>,
    /// A step of a first refresh ran this tick ([`steps::STEP_MIN_BRICKS`]).
    stepped: bool,
    /// The bricks from which a first refresh runs in steps, 0 for
    /// [`steps::STEP_MIN_BRICKS`] (tests lower it).
    pub(crate) step_min: usize,
    /// Tests: every refresh runs in full (the bounded refreshes' reference).
    #[cfg(test)]
    pub(crate) unbounded: bool,
}

/// Where the bodies run: the chunks of the level 0 window at least one
/// chunk from its faces ([`crate::state::window`], inclusive), and the
/// anchor chunks the stream-in takes water in nearest to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Reach<'a> {
    pub(crate) window: (IVec3, IVec3),
    pub(crate) anchors: &'a [IVec3],
}

impl Bodies {
    /// Forget everything (a load or reset).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// The voxels a finite body may hold (see [`Bodies::cap`]).
    fn cells_cap(&self) -> u64 {
        if self.cap == 0 { MAX_CELLS } else { self.cap }
    }

    /// The stream-in's take-in budget a tick, in bricks of water.
    fn take_in(&self) -> usize {
        if self.take_in == 0 {
            TAKE_IN_PER_TICK
        } else {
            self.take_in
        }
    }

    /// The first-sight budget a tick (see [`Bodies::sight`]).
    fn sight(&self) -> u64 {
        if self.sight == 0 {
            SIGHT_PER_TICK
        } else {
            self.sight
        }
    }

    /// A new id (ids are handed out in event order, which is key order).
    fn take_id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }

    /// Mark for a refresh every finite body with a brick in a column
    /// tile of `tiles` (tile keys (z, x), 4 x 4 bricks each): before a
    /// save, so their regions leave out the columns' room as it is now,
    /// as a load finds them.
    pub(crate) fn refresh_near(&mut self, tiles: &BTreeSet<(i32, i32)>) {
        self.refresh_patched();
        if tiles.is_empty() {
            return;
        }
        for b in self.list.values().filter(|b| !b.infinite) {
            if b.bricks
                .iter()
                .any(|k| tiles.contains(&(k.0.div_euclid(4), k.2.div_euclid(4))))
            {
                self.dirty.insert(b.id);
            }
        }
    }

    /// Mark for a full refresh every body a patch refreshed since its
    /// last full one: before a save, so the saved bodies are what a load
    /// finds (a load refreshes every body in full).
    pub(crate) fn refresh_patched(&mut self) {
        self.settling = true;
        for b in self.list.values_mut().filter(|b| b.patched) {
            b.full = true;
            self.dirty.insert(b.id);
        }
    }

    /// Mark the bodies a write of the voxels `changed` of brick `k` can
    /// change: those owning or holding in their region one of the voxels or
    /// a voxel beside one (a write elsewhere in their bricks, grass on a
    /// shore, leaves them asleep). A `command`'s write in or beside a
    /// body's water also wakes the water near it; a sea wakes only where
    /// the command left a voxel open, `opened` (it feeds what is dug beside
    /// it; water placed on it joins it, a solid displaces it). A command's
    /// write that only `placed` water there is kept apart (`placed_at`) for
    /// the wake to judge.
    fn touch(
        &mut self,
        k: BKey,
        changed: &[u64; 8],
        command: bool,
        placed: bool,
        opened: &[u64; 8],
    ) {
        const SIX: [IVec3; 6] = [
            IVec3::X,
            IVec3::NEG_X,
            IVec3::Y,
            IVec3::NEG_Y,
            IVec3::Z,
            IVec3::NEG_Z,
        ];
        if *changed == [0; 8] {
            return;
        }
        let gb = flood::unbkey(k);
        let keys: [BKey; 7] = std::array::from_fn(|i| {
            if i == 0 {
                k
            } else {
                flood::bkey(gb + SIX[i - 1])
            }
        });
        let mut near: Vec<u32> = Vec::new();
        for kk in &keys {
            if let Some(ids) = self.index.get(kk) {
                near.extend(
                    ids.iter()
                        .copied()
                        .filter(|i| command || !self.dirty.contains(i)),
                );
            }
        }
        near.sort_unstable();
        near.dedup();
        // Per body, word by word (a voxel and its six neighbours looked up
        // in its trees for each voxel a command changed, 37 ms of the dig's
        // 1, 600 m³): the changed voxels with one of the body's water
        // voxels (`owned`) or of its water or region voxels (`hit`) on or
        // beside them, the first of them in bit order as the voxel the wake
        // starts at.
        let first = |m: &[u64; 8]| {
            (0..8).find_map(|z| (m[z] != 0).then(|| cells::voxel_of(gb, z, m[z].trailing_zeros())))
        };
        let mut hits = Vec::new();
        for id in near {
            let Some(b) = self.list.get(&id) else {
                continue;
            };
            let own: [[u64; 8]; 7] =
                std::array::from_fn(|i| b.owned.get(&keys[i]).copied().unwrap_or([0; 8]));
            let owned = and(changed, &dilate(&own));
            if b.infinite {
                // A sea is booked by the journal and joined by discovery:
                // it is never re-flooded for a write, but a command that
                // opens a voxel in or beside its water wakes it there (a
                // dig beside a sea fills from it).
                if command && let Some(v) = first(&and(opened, &owned)) {
                    self.woken_at.push((id, v));
                }
                continue;
            }
            let all: [[u64; 8]; 7] = std::array::from_fn(|i| {
                let mut m = own[i];
                let (bz, by, bx) = keys[i];
                for ly in 0..8 {
                    let rows = b.shape.rows(by * 8 + ly);
                    if let Ok(j) = rows.binary_search_by_key(&(bz, bx), |r| r.0) {
                        flood::or_row(&mut m, ly, rows[j].1);
                    }
                }
                m
            });
            let Some(v) = first(&and(changed, &dilate(&all))) else {
                continue;
            };
            if command && (b.owns(v) || SIX.iter().any(|d| b.owns(v + *d))) {
                if placed {
                    self.placed_at.push((id, v));
                } else {
                    self.woken_at.push((id, v));
                }
            }
            self.dirty.insert(id);
            hits.push(id);
        }
        for id in hits {
            if let Some(b) = self.list.get_mut(&id) {
                b.changed.insert((k.0, k.2));
            }
        }
    }

    /// Fill held outside the voxels: every finite body's balance and the
    /// pieces of still water no body holds (`still.rs`).
    pub(crate) fn fill(&self) -> i64 {
        self.list.values().map(|b| b.balance()).sum::<i64>() + self.still.fill()
    }

    /// Whether any body is waiting for a refresh or water for a body.
    pub(crate) fn busy(&self) -> bool {
        !self.dirty.is_empty() || !self.levelled.is_empty() || !self.loose.is_empty()
    }

    /// Whether body `id`'s excess over its cap would wait there for good: a
    /// contact with water no body owns and none waits to be found (the
    /// columns' water touching it).
    pub(crate) fn excess_waits(&self, id: u32) -> bool {
        self.list.get(&id).is_some_and(|b| {
            matches!(b.shape.cap, Some(Cap::Contact { .. }))
                && self.owners_in(&b.shape.contacts, id).is_empty()
                && cells::both(&b.shape.contacts, &self.loose).is_empty()
        })
    }

    /// A digest of the bodies, in id order (id, volume, level, sea,
    /// seeds), the next id and the still water no body holds, by chunk
    /// (nothing while there is none): the voxels they own are the
    /// world's, hashed with it.
    pub(crate) fn digest(&self) -> u64 {
        use lithium_core::hash::mix64;
        if self.list.is_empty() && self.still.is_empty() {
            return 0;
        }
        let mut h = mix64(self.next as u64 ^ 0xB0D1E5);
        for b in self.list.values() {
            h = mix64(h ^ b.id as u64);
            h = mix64(h ^ b.volume as u64);
            h = mix64(h ^ b.level as u64);
            h = mix64(h ^ b.infinite as u64);
            for s in &b.seeds {
                let k = (s.x as u32 as u64) ^ (s.y as u32 as u64) << 21 ^ (s.z as u32 as u64) << 42;
                h = mix64(h ^ k);
            }
        }
        self.still.digest(h)
    }

    /// The body `id`.
    pub(crate) fn get(&self, id: u32) -> Option<&Body> {
        self.list.get(&id)
    }

    /// Add `fill` (negative: take) to body `id`'s volume; its level
    /// follows at the next refresh. Refused for a sea, an unknown body,
    /// or a take of more than it holds.
    pub(crate) fn add_fill(&mut self, id: u32, fill: i64) -> bool {
        let Some(b) = self.list.get_mut(&id) else {
            return false;
        };
        if b.infinite || b.volume + fill < 0 {
            return false;
        }
        b.volume += fill;
        self.levelled.insert(id);
        true
    }

    /// A new body with no water on the bed at open voxel `at` (a hollow):
    /// it is kept while dry and fills from [`Bodies::add_fill`].
    pub(crate) fn bed(&mut self, at: IVec3) -> u32 {
        let id = self.take_id();
        let mut b = Body::new(id, vec![at], 0);
        b.bed = true;
        self.dirty.insert(id);
        self.list.insert(id, b);
        id
    }

    /// The save record of every body, and of the still water per chunk:
    /// a finite body's volume is saved as the pieces of its water, chunk
    /// by chunk at its level (`still.rs`), beside the pieces no body holds
    /// (only nonzero pieces: a chunk at whole voxels keeps none).
    pub(crate) fn record(
        &self,
    ) -> (
        u32,
        Vec<lithium_core::BodyRecord>,
        Vec<lithium_core::StillRecord>,
    ) {
        let mut still = self.still.clone();
        let bodies = self
            .list
            .values()
            .map(|b| {
                if !b.infinite {
                    let pieces = still::pieces_of(b, &b.owned);
                    let whole: i64 = pieces.iter().map(|p| p.2).sum();
                    let mut rest = b.volume - whole;
                    for (seed, balance, _) in pieces {
                        still.put(seed, balance + std::mem::take(&mut rest));
                    }
                    // A body with no water (a bed) keeps its fill at its
                    // first seed.
                    match b.seeds.first() {
                        Some(&s) => still.put(s, rest),
                        None => debug_assert_eq!(rest, 0, "body {} with fill and no seed", b.id),
                    }
                }
                lithium_core::BodyRecord {
                    id: b.id,
                    level: b.level,
                    infinite: b.infinite,
                    bed: b.bed,
                    seeds: b.seeds.clone(),
                }
            })
            .collect();
        (self.next, bodies, still.record())
    }

    /// Take a save's bodies and still water: each body finds its water
    /// again from its seeds at its first refresh and holds a full voxel
    /// each plus the pieces whose seeds it finds (a body that finds none,
    /// its chunks not loaded yet, goes: its water's pieces wait for them).
    pub(crate) fn restore(
        &mut self,
        next: u32,
        records: &[lithium_core::BodyRecord],
        still: &[lithium_core::StillRecord],
    ) {
        self.clear();
        self.next = next;
        self.still.restore(still);
        for r in records {
            let mut b = Body::new(r.id, r.seeds.clone(), 0);
            b.level = r.level;
            b.infinite = r.infinite;
            b.restored = true;
            b.bed = r.bed;
            self.dirty.insert(r.id);
            self.list.insert(r.id, b);
        }
    }
}

/// `a & b`, word by word.
fn and(a: &[u64; 8], b: &[u64; 8]) -> [u64; 8] {
    std::array::from_fn(|z| a[z] & b[z])
}

/// Brick `k` and its six neighbours, in [`dilate`]'s order.
fn seven(k: BKey) -> [BKey; 7] {
    const SIX: [IVec3; 6] = [
        IVec3::X,
        IVec3::NEG_X,
        IVec3::Y,
        IVec3::NEG_Y,
        IVec3::Z,
        IVec3::NEG_Z,
    ];
    let gb = flood::unbkey(k);
    std::array::from_fn(|i| {
        if i == 0 {
            k
        } else {
            flood::bkey(gb + SIX[i - 1])
        }
    })
}

/// The voxels of a brick that are in or 6-adjacent to `m[0]` (the brick's
/// own mask) or to the masks of the bricks beside it, `m[1..]` at +x, -x,
/// +y, -y, +z, -z ([`Bodies::touch`]).
fn dilate(m: &[[u64; 8]; 7]) -> [u64; 8] {
    const X0: u64 = 0x0101_0101_0101_0101;
    const X7: u64 = 0x8080_8080_8080_8080;
    let mut g = flood::grow3(&m[0]);
    for (z, w) in g.iter_mut().enumerate() {
        *w |= (m[1][z] & X0) << 7;
        *w |= (m[2][z] & X7) >> 7;
        *w |= (m[3][z] & 0xFF) << 56;
        *w |= m[4][z] >> 56;
    }
    g[7] |= m[5][0];
    g[0] |= m[6][7];
    g
}
