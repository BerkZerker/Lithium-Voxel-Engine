//! Columns: moving water on floors and in caves (water.md "Columns",
//! water-math §23).
//!
//! The columns hold the water that moves, as sim-only state (not world
//! voxels): per 0.25 m water cell a short list of spans
//! ([`geom`]), each with its fill and its subgrid tables, in tiles of 8 x
//! 8 cells ([`tile`]) built from the world over one vertical window and
//! rebuilt when the world changes in them. Faces between spans of
//! neighbouring cells carry fluxes moved by the fluid's
//! [`FluxLaw`](super::FluxLaw) ([`law`] for water) and the three-pass
//! limiter ([`solve`]), on the flat form ([`layout`]).
//!
//! Hand-offs with the bodies:
//! water placed into open air (it reaches no body) becomes columns; a
//! body's outlets feed the spans beside and below them by the face law
//! (both ways: a column above the body's level flows back), and column
//! water over a body's surface joins the body. Columns that stop moving
//! stay columns until they snap into bodies.
//!
//! Integer fill, fixed-point fluxes, tiles in key order, every pass Jacobi.

mod body_links;
#[cfg(test)]
mod body_links_tests;
mod by_cell;
mod classes;
mod faces;
mod fall;
pub(crate) mod flow;
mod form;
mod frozen;
mod gather;
pub(crate) mod geom;
mod intake;
mod job;
mod kick;
mod law;
mod layout;
mod link_state;
mod openings;
mod park;
mod placed;
mod rebuild;
mod report;
pub(super) mod rest;
mod rested;
mod save;
mod settle;
pub(crate) mod snap;
mod snap_group;
mod soak;
mod solve;
#[cfg(test)]
mod spill_tests;
mod step_end;
mod take;
#[cfg(test)]
mod tests;
pub(crate) mod tile;
mod wake;
mod wave_cap;
#[cfg(test)]
mod window_tests;
mod work;

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;
use rayon::prelude::*;

use super::body::Bodies;
use super::body::flood::Reader;
use super::budget::far_wake_waits;
use super::fall::arc;
use super::fall::impulse::{Impulse, Splash};
use super::fluid::FluidParams;
use crate::water::FILL;
use crate::water::Ledger;
use geom::SpanGeom;
pub(crate) use job::Step;
use layout::{BKey2, BLink, Flat};
use solve::Work;
use tile::{TKey, Tile, cell_of, sub_of, tile_of};

const F: i64 = FILL as i64;
/// Water steps a tile stays dry before it goes.
const DRY_STEPS: u32 = 60;
/// Layers the window may cover at most.
const MAX_WINDOW: i32 = 1024;
/// Voxels a floor is looked for under new water.
const FLOOR_SEARCH: i32 = 256;
/// Fewest floor searches a pool task takes ([`Columns::reach_each`]).
const REACH_GRAIN: usize = 512;
/// The fill a sea node starts a step with (it never runs dry).
const SEA: i64 = 1 << 50;

/// What the columns' last tick did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ColumnStats {
    /// Tiles built.
    pub tiles: u32,
    /// Spans of the flat form.
    pub spans: u32,
    /// Faces of the flat form (body links included).
    pub links: u32,
    /// Tiles holding water.
    pub wet_tiles: u32,
    /// Water steps run.
    pub steps: u32,
    /// Substeps run (the CFL count per step, summed).
    pub substeps: u32,
    /// Groups snapped to bodies.
    pub snapped: u32,
    /// Wakes run (body water back to columns).
    pub woken: u32,
    /// Body voxels the tick's wakes turned into column water (at most
    /// [`crate::water::core::WAKE_PER_TICK`] past the first tile).
    pub woken_voxels: u64,
    /// Spans holding water.
    pub wet_spans: u32,
    /// Spans holding water quiet for the snap time.
    pub ready: u32,
    /// Span-substeps the solver ran (each span counts its class's
    /// substeps): the work the budget measures.
    pub work: u32,
    /// Wet spans the budget held, summed over the tick's water steps (far
    /// groups waiting their turn).
    pub held: u32,
    /// Tiles asleep at the last water step (time classes).
    pub asleep: u32,
}

/// Wall milliseconds of the stages of the core's last tick: the cost
/// breakdown the scene tables print (measured, never state).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StageMs {
    /// Bodies: stream-in, the journal, refreshes and discovery.
    pub bodies: f32,
    /// Wakes, placed water and spills into the columns.
    pub intake: f32,
    /// Tile rebuilds.
    pub rebuild: f32,
    /// Body links from the outlets.
    pub links: f32,
    /// The flat form built again.
    pub layout: f32,
    /// Tiles to the solver's arrays and back.
    pub copy: f32,
    /// The water steps.
    pub solve: f32,
    /// Window, tiles added and dropped, stats.
    pub upkeep: f32,
    /// Snaps to bodies, their writes and the bodies made.
    pub snap: f32,
    /// The flow snapshot the consumers read.
    pub flow: f32,
    /// Parking moving water at the window's edge (`park.rs`), part of
    /// `intake`.
    pub park: f32,
    /// The seas' outlets listed where the columns hold water
    /// (`Bodies::sea_outlets`), part of `intake`.
    pub sea: f32,
}

/// Milliseconds since `*t`, and `*t` now.
pub(crate) fn lap(t: &mut std::time::Instant) -> f32 {
    let now = std::time::Instant::now();
    let ms = (now - *t).as_secs_f32() * 1000.0;
    *t = now;
    ms
}

/// The columns of one world (see the module docs).
#[derive(Debug, Default)]
pub(crate) struct Columns {
    /// The tiles, each built over its own window ([`Tile::bands`]).
    tiles: BTreeMap<TKey, Tile>,
    blinks: BTreeMap<BKey2, BLink>,
    /// Derived body-link dependencies, retained while outlet topology stands.
    body_links: BTreeMap<u32, body_links::Dependencies>,
    /// Outlet tiles rebuilt or dropped since links were last updated.
    link_tiles: BTreeSet<TKey>,
    /// Outlets examined by incremental relinks (work-count regression tests).
    #[cfg(test)]
    link_outlets: usize,
    pub(crate) flat: Flat,
    pub(crate) work: Work,
    /// Tiles to build or rebuild before the next step.
    pending: BTreeSet<TKey>,
    /// Exact solid/ownership inputs of cached tile geometry. Derived,
    /// bounded by resident tiles and discarded on restore.
    geometry_inputs: BTreeMap<TKey, tile::GeometryInputs>,
    /// The brick columns (bit `bx + 4 bz`) of each tile the world wrote in
    /// since its last build (the others keep their solids).
    touched_cols: BTreeMap<TKey, u16>,
    stale: bool,
    /// Wet spans quiet for the snap time after the last tick.
    ready: u32,
    /// Spans full to their ceiling after the last tick (they join the body
    /// they touch).
    full: u32,
    /// Looks for groups to snap so far (they run every few ticks).
    look: u32,
    /// Actual intake points indexed by fine cell for snap checks (reused).
    snap_feeding: Vec<((TKey, u8), u32, i32)>,
    /// The body tiles to wake, in key order: those within the wake's
    /// reach of where the last steps' water stood on or beside a body
    /// past the wake head, and those a wake left for its budget (body,
    /// tile; `handoff.rs`).
    pub(crate) wakes: Vec<(u32, TKey)>,
    /// Tiles whose water all rested after the last step (`rested.rs`), for
    /// the bake check; derived, cleared by a settle.
    pub(crate) rested: Vec<TKey>,
    /// Frozen tiles water reached in the last step (`rested.rs`): their
    /// still bakes thaw; derived, cleared by a settle.
    pub(crate) reached: Vec<TKey>,
    /// The last tick's splashes (impulses, landings that woke a body; for
    /// the sound).
    pub(crate) splashes: Vec<Splash>,
    /// One water step's lips (reused).
    pours: Vec<fall::Pour>,
    pub(crate) stats: ColumnStats,
    pub(crate) ms: StageMs,
    /// The porous rate of every material (empty: no soaking), the clock
    /// steps of the tick and the fill it soaked.
    pub(crate) porous: std::sync::Arc<[u16]>,
    pub(crate) clock_steps: u64,
    pub(crate) soaked: i64,
    /// Whether stray water dries (the fluid's `dry_ms`): the floors note
    /// their sealed ground. The fill the last step dried (to the ledger at
    /// [`Columns::finish`]) and dried or soaked under the budget.
    pub(crate) dries: bool,
    evaporated: i64,
    pub(crate) dried: i64,
    /// The frozen tiles, in key order, and which of their spans soak
    /// (`soak.rs`; derived).
    frozen_soak: (Vec<TKey>, BTreeSet<tile::SKey>),
    /// The last step's landing splashes, for [`Columns::finish`];
    /// whether it ran the solver (its body nodes moved fill).
    landed: Vec<Splash>,
    ran: bool,
    /// The time classes of the water step (`classes.rs`; reused).
    classes: classes::Classes,
    /// The voxels a full build of the form asks the owner of (copied at
    /// the tick), kept for the next tick's list.
    form_probes: Vec<IVec3>,
    /// The bodies' next id when the form last read the owners of the voxels
    /// its spans rest on.
    form_next: u32,
    /// Relinks this core ran, each checked against a full build (tests,
    /// counted per core so a test sees only its own).
    #[cfg(test)]
    pub(crate) relinks: u32,
    /// Ticks this core kept its form, each checked against a full build
    /// (tests).
    #[cfg(test)]
    pub(crate) kept_forms: u32,
}

impl Columns {
    /// Forget everything but the porous table and the drying.
    pub(crate) fn clear(&mut self) {
        let porous = std::mem::take(&mut self.porous);
        *self = Self {
            porous,
            dries: self.dries,
            ..Self::default()
        };
    }

    /// Fill the columns hold.
    pub(crate) fn fill(&self) -> i64 {
        self.spans().map(|s| s.volume).sum()
    }

    fn spans(&self) -> impl Iterator<Item = &SpanGeom> {
        self.tiles.values().flat_map(|t| t.cells.iter().flatten())
    }

    /// The span holding open voxel `v`.
    fn span_at(&self, v: IVec3) -> Option<&SpanGeom> {
        let t = self.tiles.get(&tile_of(v))?;
        let bit = sub_of(v);
        t.cells
            .get(cell_of(v) as usize)?
            .iter()
            .find(|s| s.has(bit, v.y))
    }

    /// The level of the span holding open voxel `v` (fill units above
    /// `y = 0`), if a tile holds it.
    pub(crate) fn level_at(&self, v: IVec3) -> Option<i64> {
        self.span_at(v).map(|s| s.level)
    }

    /// Whether open voxel `v` is under its span's level.
    pub(crate) fn is_wet(&self, v: IVec3) -> bool {
        self.span_at(v)
            .is_some_and(|s| s.volume > 0 && (v.y as i64) * F < s.level)
    }

    /// A digest of the state: per tile in key order, its spans' fill and
    /// its faces' fluxes, then the body links.
    pub(crate) fn digest(&self) -> u64 {
        use lithium_core::hash::mix64;
        if self.tiles.is_empty() {
            return 0;
        }
        // A wrapping sum of a mix per tile and per body link, each seeded
        // with its key: no order is folded in, so the tiles are mixed on
        // the pool.
        let tile = |(k, t): (&TKey, &Tile)| {
            let mut h = mix64(0xC01_0E5 ^ (k.0 as u32 as u64) << 32 ^ k.1 as u32 as u64);
            if t.frozen {
                h = mix64(h ^ 0xF20E);
            }
            for s in t.cells.iter().flatten() {
                h = mix64(h ^ s.volume as u64 ^ (s.floor as u32 as u64) << 40);
            }
            for l in &t.links {
                h = mix64(h ^ l.flux as u64 ^ (l.carry as u64) << 32);
                h = mix64(h ^ l.area.0 as u64 ^ (l.area.1 as u64) << 48);
            }
            h
        };
        let tiles = self
            .tiles
            .par_iter()
            .map(tile)
            .reduce(|| 0, u64::wrapping_add);
        let links = self.blinks.iter().fold(0u64, |acc, (k, l)| {
            let ((tz, tx), c, axis) = k.1;
            let h = mix64(0x000B_114C ^ (k.0 as u64) << 32 ^ k.2 as u64);
            let h = mix64(h ^ (tz as u32 as u64) << 32 ^ tx as u32 as u64);
            let h = mix64(h ^ (c as u64) << 8 ^ axis as u64 ^ l.flux as u64);
            let h = mix64(h ^ (l.carry as u64) << 32 ^ l.area.0 as u64 ^ (l.area.1 as u64) << 48);
            acc.wrapping_add(h)
        });
        mix64(tiles ^ links.rotate_left(23) ^ self.tiles.len() as u64) | 1
    }

    /// Mark the tiles the level 0 bricks `bricks` lie in for a rebuild.
    pub(crate) fn touch(&mut self, bricks: impl IntoIterator<Item = IVec3>) {
        for gb in bricks {
            if let Some(k) = self.note(gb) {
                self.pending.insert(k);
            }
        }
    }

    /// Note that the world wrote level 0 bricks `bricks` other than by
    /// moving water between water and air: their brick columns' solids are
    /// read again at their tiles' next build, whichever rebuild comes
    /// first, and no tile is marked for one.
    pub(crate) fn note_writes(&mut self, bricks: impl IntoIterator<Item = IVec3>) {
        for gb in bricks {
            self.note(gb);
        }
    }

    /// The built tile brick `gb` lies in within its window, its brick
    /// column noted as written.
    fn note(&mut self, gb: IVec3) -> Option<TKey> {
        let y = gb.y * 8;
        let k = tile_of(gb * 8);
        // The layer under a band is read too.
        if !self
            .tiles
            .get(&k)?
            .bands
            .iter()
            .any(|&(y0, y1)| y + 8 >= y0 && y < y1)
        {
            return None;
        }
        let (bx, bz) = (gb.x - k.1 * 4, gb.z - k.0 * 4);
        *self.touched_cols.entry(k).or_default() |= 1 << (bx + 4 * bz);
        Some(k)
    }

    /// Make tile `k` (made if missing) cover layers `[lo, hi)` (whole
    /// bricks): the band holding them grows, or a band of their own starts
    /// when that one would grow over [`MAX_WINDOW`]; no band ever shrinks.
    /// The tile is rebuilt when its window changes (one window shared by
    /// every tile rebuilt all 1, 400 of a flood's tiles at each change,
    /// 145-240 ms).
    fn cover(&mut self, k: TKey, lo: i32, hi: i32) {
        let (lo, hi) = (lo.div_euclid(8) * 8, (hi + 7).div_euclid(8) * 8);
        let t = match self.tiles.entry(k) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                self.pending.insert(k);
                e.insert(Tile::default())
            }
        };
        if t.bands.iter().any(|&(y0, y1)| y0 <= lo && hi <= y1) {
            return;
        }
        let mut want = t.bands.clone();
        want.push((lo, hi));
        self.set_bands(k, want);
    }

    /// Cover the water of `rows` in tile `k` (per brick layer, its lowest
    /// and highest voxel layer), each run of adjacent brick layers with the
    /// room over its top (one hull over water placed far apart made bands
    /// of the empty layers between). When everything fits one band this is
    /// the cover of the hull.
    fn cover_rows(&mut self, k: TKey, rows: &BTreeMap<i32, (i32, i32)>) {
        let mut run: Option<(i32, i32, i32)> = None;
        for (&by, &(lo, hi)) in rows {
            run = match run {
                Some((last, rlo, rhi)) if by <= last + 1 => Some((by, rlo.min(lo), rhi.max(hi))),
                Some((_, rlo, rhi)) => {
                    self.cover(k, rlo, rhi + 2);
                    Some((by, lo, hi))
                }
                None => Some((by, lo, hi)),
            };
        }
        if let Some((_, lo, hi)) = run {
            self.cover(k, lo, hi + 2);
        }
    }

    /// Tile `k`'s window to the bands covering every range of `want`
    /// ([`bands`]); the tile is rebuilt when it changes.
    fn set_bands(&mut self, k: TKey, want: Vec<(i32, i32)>) {
        let next = bands(want);
        if let Some(t) = self.tiles.get_mut(&k)
            && t.bands != next
        {
            t.bands = next;
            self.pending.insert(k);
        }
    }

    /// Make a tile hold voxel `v` in its window, with the floor under it.
    fn reach(&mut self, rd: &mut Reader<'_>, v: IVec3) {
        let y = floor_under(rd, v);
        self.cover(tile_of(v), y - 1, v.y + 2);
    }

    /// [`Columns::reach`] each of `vs` in order, their floors found on the
    /// current rayon pool (a box of placed water's 73, 728 voxel columns
    /// searched down one at a time for 49 ms of one tick).
    fn reach_each(&mut self, world: &World, water: u8, vs: &[IVec3]) {
        let floors: Vec<i32> = vs
            .par_iter()
            .with_min_len(REACH_GRAIN)
            .map_init(|| Reader::new(world, water), |rd, &v| floor_under(rd, v))
            .collect();
        for (&v, y) in vs.iter().zip(floors) {
            self.cover(tile_of(v), y - 1, v.y + 2);
        }
    }

    /// Every tile's window (tests).
    #[cfg(test)]
    pub(crate) fn tile_bands(&self) -> Vec<(TKey, Vec<(i32, i32)>)> {
        self.tiles
            .iter()
            .map(|(k, t)| (*k, t.bands.clone()))
            .collect()
    }

    /// Make the built tiles a stream from voxel `from` to open landing
    /// voxel `to` runs over cover it, from under its landing to over its
    /// lip (with a window of its own, the lip's tile ended over the drop it
    /// pours into and its jet left as a short spill; one shared window took
    /// the landing's layers everywhere).
    fn cover_stream(&mut self, from: IVec3, to: IVec3) {
        let (lo, hi) = (to.y - 1, from.y.max(to.y) + 2);
        let n = (from.x - to.x).abs().max((from.z - to.z).abs()) / 8 + 1;
        let mut last = None;
        for i in 0..=n {
            let x = from.x + (to.x - from.x) * i / n;
            let z = from.z + (to.z - from.z) * i / n;
            let k = tile_of(IVec3::new(x, 0, z));
            if last != Some(k) && self.tiles.contains_key(&k) {
                self.cover(k, lo, hi);
            }
            last = Some(k);
        }
    }

    /// The most bands a tile's window has.
    #[cfg(test)]
    pub(crate) fn most_bands(&self) -> usize {
        self.tiles
            .values()
            .map(|t| t.bands.len())
            .max()
            .unwrap_or(0)
    }

    /// Probes: the fill of the spans with a voxel at `x >= x_lo`.
    #[cfg(test)]
    pub(crate) fn fill_from_x(&self, x_lo: i32) -> i64 {
        let mut n = 0;
        for (k, t) in &self.tiles {
            for (c, spans) in t.cells.iter().enumerate() {
                let (x0, _) = tile::origin(*k, c as u8);
                for s in spans {
                    let any = s.masks.iter().fold(0u16, |o, m| o | m);
                    if (0..4).any(|sx| x0 + sx >= x_lo && any & (0x1111 << sx) != 0) {
                        n += s.volume;
                    }
                }
            }
        }
        n
    }

    /// Probes: along the row of cells at `z`, per x-face (low cell x,
    /// layer y): the low span's level and the face's flux.
    #[cfg(test)]
    pub(crate) fn probe_row(&self, z: i32, y: i32) -> Vec<(i32, i64, i64)> {
        let mut out = Vec::new();
        for (k, t) in &self.tiles {
            for l in t.links.iter().filter(|l| !l.z_axis) {
                let (x, zz) = tile::origin(*k, l.a.0);
                if zz != z.div_euclid(4) * 4 {
                    continue;
                }
                let s = &t.cells[l.a.0 as usize][l.a.1 as usize];
                if !s.has(sub_of(IVec3::new(x, y, z)), y) {
                    continue;
                }
                out.push((x, s.level - y as i64 * F, l.flux));
            }
        }
        out.sort_unstable();
        out
    }

    /// After a tick and its snaps: grow the window, add and drop tiles.
    pub(crate) fn upkeep(&mut self) {
        let mut t0 = std::time::Instant::now();
        self.maintain();
        self.ms.upkeep = lap(&mut t0);
    }

    /// The state into the solver's arrays.
    fn load(&mut self, bodies: &Bodies) {
        let ids = &self.flat.bodies;
        let volumes: Vec<i64> = ids
            .iter()
            .map(|id| {
                bodies
                    .get(*id)
                    .map_or(SEA, |b| if b.is_infinite() { SEA } else { b.volume() })
            })
            .collect();
        self.load_with(|j| volumes[j]);
    }

    /// [`Columns::load`] with body node `j`'s volume `volume(j)` (`SEA`
    /// for a sea or a gone body).
    fn load_with(&mut self, volume: impl Fn(usize) -> i64) {
        let n = self.flat.spans();
        // The flat form's spans are the awake tiles' in order (it is
        // fresh).
        let w = &mut self.work;
        each_span(&mut self.tiles, n, |i, s| {
            w.vol[i] = s.volume;
            w.prev[i] = s.anchor;
            w.quiet[i] = s.quiet;
            w.fed[i] = s.fed;
            w.joined[i] = 0;
        });
        for j in 0..self.flat.bodies.len() {
            self.work.vol[n + j] = volume(j);
        }
        link_state::load(&self.flat, &self.tiles, &self.blinks, &mut self.work);
    }

    /// The solver's arrays back into the tiles; the spans ready to snap
    /// counted.
    fn store(&mut self, p: &FluidParams) {
        let need = p.quiet_steps();
        self.ready = 0;
        self.full = 0;
        self.stats.wet_spans = 0;
        let n = self.flat.spans();
        let (w, f) = (&self.work, &self.flat);
        let (mut ready, mut full, mut wet) = (0, 0, 0);
        each_span(&mut self.tiles, n, |i, s| {
            s.volume = w.vol[i];
            s.level = w.level[i];
            s.quiet = w.quiet[i];
            s.anchor = w.prev[i];
            s.fed = w.fed[i];
            ready += (s.volume > 0 && s.quiet >= need) as u32;
            let g = &f.geo[i];
            full += (s.volume > 0
                && !g.open_above
                && f.parent[i] == geom::NONE
                && s.volume >= g.capacity()) as u32;
            wet += (s.volume > 0) as u32;
        });
        (self.ready, self.full, self.stats.wet_spans) = (ready, full, wet);
        self.stats.ready = self.ready;
        link_state::store(&self.flat, &mut self.tiles, &mut self.blinks, &self.work);
    }

    /// After a tick: grow each tile's window where its wet spans reach
    /// its ends, make the tiles beside wet edge cells cover that water
    /// (made if missing), drop tiles dry for a while.
    fn maintain(&mut self) {
        if self.tiles.is_empty() {
            return;
        }
        let mut gone: Vec<TKey> = Vec::new();
        let linked: BTreeSet<TKey> = self.blinks.keys().map(|k| k.1.0).collect();
        let steps = self.stats.steps;
        // Per tile on the pool (a slope's 19, 000 spans cost 0.3 ms on one
        // thread), in key order.
        let mut tiles: Vec<(&TKey, &mut Tile)> =
            self.tiles.iter_mut().filter(|(_, t)| !t.frozen).collect();
        let each = |(k, t): &mut (&TKey, &mut Tile)| (**k, upkeep_tile(t, steps));
        let kept: Vec<(TKey, Upkept)> = if tiles.len() >= PAR_UPKEEP {
            tiles.par_iter_mut().with_min_len(8).map(each).collect()
        } else {
            tiles.iter_mut().map(each).collect()
        };
        drop(tiles);
        // The layers each tile must cover for the water beside it.
        let mut want: BTreeMap<TKey, Vec<(i32, i32)>> = BTreeMap::new();
        for (k, u) in &kept {
            for (side, nk) in u.sides.iter().zip(beside(*k)) {
                if let Some(r) = side {
                    want.entry(nk).or_default().push(*r);
                }
            }
        }
        for (k, t) in self.tiles.iter().filter(|(_, t)| !t.frozen) {
            if t.dry > DRY_STEPS && !linked.contains(k) {
                gone.push(*k);
            }
        }
        // A dry tile a wet edge needs stays (it was dropped and built again
        // at once, every few seconds).
        gone.retain(|k| !want.contains_key(k));
        for k in &gone {
            self.tiles.remove(k);
            self.geometry_inputs.remove(k);
            self.touched_cols.remove(k);
            self.link_tiles.insert(*k);
            self.pending.extend([(k.0, k.1 - 1), (k.0 - 1, k.1)]);
            self.pending.retain(|p| self.tiles.contains_key(p));
            self.stale = true;
        }
        for (k, u) in kept {
            if let Some(g) = u.grow {
                self.set_bands(k, g);
            }
        }
        for (k, ranges) in want {
            for (lo, hi) in ranges {
                self.cover(k, lo, hi);
            }
        }
        self.stats.tiles = self.tiles.len() as u32;
        self.stats.spans = self.flat.spans() as u32;
        self.stats.links = self.flat.links.len() as u32;
        self.stats.wet_tiles = self
            .tiles
            .values()
            .filter(|t| !t.frozen && t.cells.iter().flatten().any(|s| s.volume > 0))
            .count() as u32;
    }
}

/// What [`Columns::maintain`]'s pass over one awake tile found: its
/// window grown (`None` when it stands), and per side (-x, +x, -z, +z)
/// the layers the tile there must cover for the water at its edge.
struct Upkept {
    grow: Option<Vec<(i32, i32)>>,
    sides: [Option<(i32, i32)>; 4],
}

/// Tiles from which the upkeep's pass over them runs on the pool.
const PAR_UPKEEP: usize = 32;

/// The tiles beside tile `k`, in [`Upkept::sides`] order.
fn beside(k: TKey) -> [TKey; 4] {
    [
        (k.0, k.1 - 1),
        (k.0, k.1 + 1),
        (k.0 - 1, k.1),
        (k.0 + 1, k.1),
    ]
}

/// [`Columns::maintain`]'s pass over awake tile `t`: its wet spans grow
/// its window's bands and want the tiles beside its wet edge cells to
/// cover their water; its dry clock runs on `steps` while it is dry.
fn upkeep_tile(t: &mut Tile, steps: u32) -> Upkept {
    let mut grow: Option<Vec<(i32, i32)>> = None;
    let mut sides = [None; 4];
    let mut wet = false;
    for (c, spans) in t.cells.iter().enumerate() {
        let (cx, cz) = (c as i32 % 8, c as i32 / 8);
        let edges = [cx == 0, cx == 7, cz == 0, cz == 7];
        for s in spans.iter().filter(|s| s.volume > 0) {
            wet = true;
            // The room a free level needs at once (8 layers a tick chasing
            // a high level rebuilt every tile at each step).
            let need = s.level.div_euclid(F) as i32 + 9;
            // The band holding it (a span lies in one).
            let band = t
                .bands
                .iter()
                .position(|&(y0, y1)| y0 <= s.floor && s.floor < y1);
            if let Some(b) = band {
                let (y0, y1) = t.bands[b];
                let (mut lo, mut hi) = (y0, y1);
                if s.open_below {
                    lo = grown_bottom(y0, y1);
                }
                if s.open_above && s.level > (y1 as i64 - 8) * F {
                    // Never past the tallest band over the bottom it has
                    // (that would cut the floor off every column under a
                    // pile).
                    hi = (y1 + 8).max(need.min(y0 + MAX_WINDOW));
                }
                if (lo, hi) != (y0, y1) {
                    let g = grow.get_or_insert_with(|| t.bands.clone());
                    g[b] = (g[b].0.min(lo), g[b].1.max(hi));
                }
            }
            // Its layers from its band's bottom (the water may fall that
            // deep beside it: ledges otherwise ran off as short spills when
            // the tile beside began over their drops) to the room over a
            // free level (the tiles beside share faces only where both
            // windows reach).
            if edges.contains(&true) {
                let lo = band.map_or(s.floor, |b| t.bands[b].0.min(s.floor));
                let top = if s.open_above {
                    need
                } else {
                    need.min(s.top())
                };
                let r = (lo, top.min(lo + MAX_WINDOW).max(s.floor + 1));
                for (side, edge) in sides.iter_mut().zip(edges) {
                    if edge {
                        *side =
                            Some(side.map_or(r, |(lo, hi): (i32, i32)| (lo.min(r.0), hi.max(r.1))));
                    }
                }
            }
        }
    }
    if let Some(g) = grow.as_mut() {
        // A band grows within [`MAX_WINDOW`] over its own bottom and never
        // down past it (the old window kept its top and cut its bottom: the
        // water there was lost).
        for (g, &(y0, y1)) in g.iter_mut().zip(&t.bands) {
            // Whole bricks, as `cover` takes them (`tile::build`).
            g.1 = (g.1 + 7).div_euclid(8) * 8;
            if g.1 - g.0 > MAX_WINDOW {
                *g = (y0, g.1.min(y0 + MAX_WINDOW).max(y1));
            }
        }
    }
    t.dry = if wet { 0 } else { t.dry + steps };
    Upkept { grow, sides }
}

/// The bottom band `(y0, y1)` grows to when water reaches it with open voxels
/// under it: half its height at once, whole bricks, as far as [`MAX_WINDOW`]
/// allows and a brick at least (a brick at a time, water running down a slope
/// rebuilt every tile 40 times in 30 s; a geometric step makes that a few times,
/// for at most half again the layers read).
fn grown_bottom(y0: i32, y1: i32) -> i32 {
    let step = ((y1 - y0) / 2).max(8) / 8 * 8;
    (y0 - step).max(y1 - MAX_WINDOW).min(y0 - 8)
}

/// Visit the flat form's spans in node order (`n` of them): the awake
/// column tiles' spans.
fn each_span(tiles: &mut BTreeMap<TKey, Tile>, n: usize, mut f: impl FnMut(usize, &mut SpanGeom)) {
    let mut i = 0;
    for t in tiles.values_mut().filter(|t| !t.frozen) {
        for s in t.cells.iter_mut().flatten() {
            if i >= n {
                return;
            }
            f(i, s);
            i += 1;
        }
    }
}

/// The bands covering every range of `want` (whole bricks): in order,
/// disjoint, each at most [`MAX_WINDOW`] layers; a range merges into the
/// band below it while their hull fits, else starts a band over it. One
/// band that fits is the hull, as the single window was.
fn bands(mut want: Vec<(i32, i32)>) -> Vec<(i32, i32)> {
    want.sort_unstable();
    let mut out: Vec<(i32, i32)> = Vec::with_capacity(want.len());
    for (mut lo, hi) in want {
        if let Some(last) = out.last_mut() {
            if hi.max(last.1) - last.0 <= MAX_WINDOW {
                last.1 = last.1.max(hi);
                continue;
            }
            lo = lo.max(last.1);
        }
        while lo < hi {
            let top = (lo + MAX_WINDOW).min(hi);
            out.push((lo, top));
            lo = top;
        }
    }
    out
}

/// Whether voxel `v` is solid for the columns (unloaded reads solid). The
/// lowest layer of the open run down from voxel `v` (the layer over the
/// first solid voxel under it), at most [`FLOOR_SEARCH`] down: a brick's
/// column word at a time (a voxel read a layer cost 11 ms for the flood's
/// 18, 000 placed columns).
fn floor_under(rd: &mut Reader<'_>, v: IVec3) -> i32 {
    let lowest = v.y - FLOOR_SEARCH;
    let (x, z) = (v.x & 7, (v.z & 7) as usize);
    let mut s = v.y - 1;
    while s >= lowest {
        let by = s >> 3;
        let word = rd.solid_row(IVec3::new(v.x >> 3, by, v.z >> 3), z);
        // This column's bits (bit `x + 8 y`) at layers lowest..=s.
        let (top, bot) = (s & 7, if lowest >> 3 == by { lowest & 7 } else { 0 });
        let mut col = 0u8;
        for ly in bot..=top {
            col |= (((word >> (x + 8 * ly)) & 1) as u8) << ly;
        }
        if col != 0 {
            return by * 8 + (7 - col.leading_zeros() as i32) + 1;
        }
        s = by * 8 - 1;
    }
    lowest
}

#[cfg(test)]
fn is_solid(rd: &mut Reader<'_>, v: IVec3) -> bool {
    let (w, b) = super::body::flood::bit_of(v);
    (rd.brick(v >> 3).solid[w] >> b) & 1 != 0
}
