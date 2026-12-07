//! Hand-off tests: quiet column water snaps to a body, a body wakes where a
//! command edits it or water lands on it, a settle leaves no water in the
//! columns, films evaporate, and the threads change nothing. The whole core
//! runs (`WaterCore::tick`) over a world of stone below `y = 0`; the mass
//! (water voxels, the core's fill and the ledger) is checked after every
//! tick.

use glam::{IVec3, UVec3};
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::journal::BrickChange;
use lithium_core::materials::AIR;
use lithium_core::refs::{BrickRefKind, ChunkRefKind};
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_gen::ChunkBuilder;

use super::WaterCore;
use crate::state::{SimConfig, SimState};
use crate::water::FILL;

pub(crate) const F: i64 = FILL as i64;

pub(crate) fn stone() -> u8 {
    lithium_core::testutil::id("stone")
}

pub(crate) fn water() -> u8 {
    lithium_core::testutil::id("water")
}

pub(crate) fn v(x: i32, y: i32, z: i32) -> IVec3 {
    IVec3::new(x, y, z)
}

/// Chunk `c` of the world [`T::new`] builds from `boxes`.
pub(crate) fn chunk(c: IVec3, boxes: &[(IVec3, IVec3, u8)]) -> lithium_core::PackedChunk {
    let mut cb = ChunkBuilder::new();
    let (clo, chi) = (c * 64, c * 64 + 64);
    cb.fill(if clo.y < 0 { stone() } else { AIR });
    for &(lo, hi, m) in boxes {
        let (lo, hi) = (lo.max(clo) - clo, hi.min(chi) - clo);
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    cb.set(x as u32, y as u32, z as u32, m);
                }
            }
        }
    }
    cb.pack()
}

/// A chunk base of [`chunk`]'s boxes (a world that streams).
struct Boxes(Vec<(IVec3, IVec3, u8)>);

impl lithium_core::ChunkBase for Boxes {
    fn base_chunk(&self, _lod: u8, c: IVec3, out: &mut lithium_core::PackedChunk) {
        *out = chunk(c, &self.0);
    }
}

/// A world of stone below `y = 0` and air above (x and z in -128..128,
/// y in -64..64), `boxes` painted in order, and the whole core.
pub(crate) struct T {
    pub(crate) w: World,
    pub(crate) core: WaterCore,
    state: SimState,
    pool: rayon::ThreadPool,
    journal: Vec<BrickChange>,
    pub(crate) t: u64,
    mass: i64,
    /// The fill the columns soaked into porous ground so far (the ground
    /// stores' part of the mass; none unless the test sets a porous
    /// table).
    pub(crate) soaked: i64,
    /// Chunks unloaded by [`T::evict`] or [`T::shift`], as they left (the
    /// edited store's copy), with their water voxels: still the world's
    /// water while away.
    away: std::collections::BTreeMap<(i32, i32, i32), (lithium_core::PackedChunk, i64)>,
}

impl T {
    pub(crate) fn new(boxes: &[(IVec3, IVec3, u8)], threads: usize) -> Self {
        Self::sized(UVec3::new(4, 2, 4), boxes, threads, IVec3::ZERO)
    }

    /// [`T::new`] over a level 0 window of `dims` chunks (centred on the
    /// origin), the simulation anchored at chunk `anchor`.
    pub(crate) fn sized(
        dims: UVec3,
        boxes: &[(IVec3, IVec3, u8)],
        threads: usize,
        anchor: IVec3,
    ) -> Self {
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims,
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for &c in &coords {
            w.insert_packed(0, c, &chunk(c, boxes)).expect("insert");
        }
        w.changes.enable();
        let mut state = SimState::new(SimConfig::default(), crate::rule::RuleRegistry::new());
        state.anchors = vec![anchor];
        let mut t = Self {
            w,
            core: WaterCore::new(water()),
            state,
            pool: rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .expect("a pool"),
            journal: Vec::new(),
            t: 0,
            mass: 0,
            soaked: 0,
            away: Default::default(),
        };
        t.mass = t.total();
        t
    }

    /// [`T::sized`] in a world that streams (a chunk base, `boxes`): the
    /// bodies run inside the window's outer ring of chunks.
    pub(crate) fn streamed(dims: UVec3, boxes: &[(IVec3, IVec3, u8)], threads: usize) -> Self {
        let mut t = Self::sized(dims, boxes, threads, IVec3::ZERO);
        t.w.set_chunk_base(std::sync::Arc::new(Boxes(boxes.to_vec())));
        t
    }

    /// Water voxels in the window.
    pub(crate) fn voxels(&self) -> i64 {
        self.w.levels[0]
            .window_coords()
            .map(|c| self.chunk_voxels(c))
            .sum()
    }

    /// Water voxels of loaded chunk `c`.
    fn chunk_voxels(&self, c: IVec3) -> i64 {
        // The id once: a registry lookup per voxel made the mass check
        // 200 ms a tick.
        let wm = water();
        let mut n = 0i64;
        match self.w.chunk_ref(0, c).kind() {
            ChunkRefKind::Uniform(m) if m == wm => n += 64 * 64 * 64,
            ChunkRefKind::Pool(ci) => {
                for r in &self.w.chunks.get(ci).bricks {
                    match r.kind() {
                        BrickRefKind::Uniform(m) if m == wm => n += 512,
                        BrickRefKind::Pool(i) => {
                            n += self
                                .w
                                .bricks
                                .get(i)
                                .voxels
                                .iter()
                                .filter(|&&x| x == wm)
                                .count() as i64
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        n
    }

    /// The conserved total: water voxels (those of chunks away too), the
    /// core's fill (still pieces included), the ledger.
    pub(crate) fn total(&self) -> i64 {
        let away: i64 = self.away.values().map(|a| a.1).sum();
        (self.voxels() + away) * F + self.core.fill() + self.core.ledger().total() + self.soaked
    }

    /// One tick; the mass is checked.
    pub(crate) fn tick(&mut self) {
        self.tick_after(|_, _| {});
    }

    /// One tick whose `rules` write the world (and book the water they
    /// change) after the journal is taken and before the water runs, as
    /// the simulation's rules do; the mass is checked.
    pub(crate) fn tick_after(&mut self, rules: impl FnOnce(&mut World, &mut WaterCore)) {
        self.w.changes.take_into(&mut self.journal);
        rules(&mut self.w, &mut self.core);
        let mut changed = Vec::new();
        self.core.tick(
            &mut self.w,
            &self.state,
            &self.journal,
            &self.pool,
            self.t,
            6,
            &mut changed,
        );
        self.t += 1;
        self.soaked += self.core.soaked();
        assert_eq!(self.total(), self.mass, "mass at tick {}", self.t);
    }

    /// Settle as the app saves; with `load`, record the core and take the
    /// record into a fresh core (the ledger carried over). The mass is
    /// checked.
    pub(crate) fn save(&mut self, load: bool) {
        let mut changed = Vec::new();
        self.core.settle(&mut self.w, &mut changed);
        if load {
            let mut r = lithium_core::WaterRecord::default();
            self.core.record(&mut r);
            let ledger = *self.core.ledger();
            self.core = WaterCore::new(water());
            *self.core.ledger_mut() = ledger;
            self.core.restore(&mut self.w, &r);
        }
        assert_eq!(self.total(), self.mass, "mass through the save");
    }

    /// Unload chunk `c` inside the window (streaming, the pool full): its
    /// voxels leave the world as they are (the edited store keeps them),
    /// still counted as the world's water.
    pub(crate) fn evict(&mut self, c: IVec3) {
        self.keep_away(c);
        self.w.evict_chunk(0, c);
    }

    /// Pack chunk `c` as it is into the chunks away.
    fn keep_away(&mut self, c: IVec3) {
        if let Some(p) = self.w.pack_chunk(0, c) {
            let n = self.chunk_voxels(c);
            self.away.insert((c.z, c.y, c.x), (p, n));
        }
    }

    /// Load chunk `c` again as it left (or as `boxes` build it if it never
    /// left).
    pub(crate) fn reload(&mut self, c: IVec3, boxes: &[(IVec3, IVec3, u8)]) {
        let p = match self.away.remove(&(c.z, c.y, c.x)) {
            Some((p, _)) => p,
            None => chunk(c, boxes),
        };
        self.w.insert_packed(0, c, &p).expect("insert");
    }

    /// Move the level 0 window by `d` chunks (streaming): the chunks that
    /// leave it are kept away as they are, those that enter it are loaded
    /// as they left or as `boxes` build them.
    pub(crate) fn shift(&mut self, d: IVec3, boxes: &[(IVec3, IVec3, u8)]) {
        let l = &self.w.levels[0];
        let (origin, dims) = (l.origin, l.dims.as_ivec3());
        let leaving: Vec<IVec3> = l
            .window_coords()
            .filter(|c| !(c.cmpge(origin + d).all() && c.cmplt(origin + d + dims).all()))
            .collect();
        for c in leaving {
            self.keep_away(c);
        }
        let mut delta = lithium_core::RecenterDelta::default();
        let centre = origin + dims / 2 + d;
        self.w
            .recenter_level(0, centre, &mut delta)
            .expect("recenter");
        assert_eq!(self.w.levels[0].origin, origin + d, "the window moved by d");
        for c in delta.required.clone() {
            self.reload(c, boxes);
        }
    }

    /// Ticks until the columns are empty (at most `max`); how many ran.
    pub(crate) fn until_rest(&mut self, max: u32) -> u32 {
        for i in 0..max {
            self.tick();
            if self.core.column_fill() == 0 {
                return i + 1;
            }
        }
        max
    }

    /// A command box of `m` over `lo..hi` (the core books what it adds
    /// or takes as `commands`, so the total stays).
    pub(crate) fn edit(&mut self, lo: IVec3, hi: IVec3, m: u8) {
        let e = Edit::Box {
            min: lo.as_dvec3() / 16.0,
            max: hi.as_dvec3() / 16.0,
            material: m,
        };
        self.w
            .issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
            .expect("edit");
    }

    /// Whether voxel `p` holds water (still or moving).
    pub(crate) fn wet(&self, p: IVec3) -> bool {
        self.w.get_voxel(0, p) == water() || self.core.is_moving(p)
    }

    /// Wet voxels in `lo..hi`.
    pub(crate) fn wet_in(&self, lo: IVec3, hi: IVec3) -> u32 {
        let wm = water();
        let mut n = 0;
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let p = v(x, y, z);
                    n += (self.w.get_voxel(0, p) == wm || self.core.is_moving(p)) as u32;
                }
            }
        }
        n
    }
}

/// A box dug 16 deep, 128 x 32, water 16 deep behind a stone gate at its
/// low-x end.
fn gate_box() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-64, -16, -16), v(64, 0, 16), AIR),
        (v(-64, -16, -16), v(-40, 0, 16), water()),
        (v(-40, -16, -16), v(-38, 0, 16), stone()),
    ]
}

/// The gate's removal wakes the water behind it; it runs down the box
/// and, quiet, snaps back to one body at one level: the columns empty,
/// the mass exact all along.
#[test]
fn a_gate_opened_in_a_box_runs_and_snaps_to_one_level() {
    let mut t = T::new(&gate_box(), 2);
    t.tick();
    assert_eq!(t.core.bodies().count(), 1);
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    t.tick();
    assert!(t.core.stats().columns.woken > 0, "the edit woke the water");
    assert!(t.core.column_fill() > 0);
    t.tick();
    assert!(t.wet_in(v(-38, -16, -16), v(-30, -12, 16)) > 0, "it runs");
    let ticks = t.until_rest(1200);
    assert!(ticks < 1200, "still moving after 60 s");
    println!("at rest after {} s", ticks as f32 / 20.0);
    let bodies: Vec<_> = t.core.bodies().collect();
    assert_eq!(bodies.len(), 1, "one body");
    // 24 x 32 x 16 voxels over the box's 130 x 32: 2.95 voxels deep.
    assert_eq!(
        bodies[0].volume(),
        24 * 32 * 16 * F - t.core.ledger().evaporated
    );
    assert_eq!(bodies[0].surface_y(), -13);
    for x in [-60, 0, 60] {
        assert!(
            t.wet(v(x, -14, 0)) && !t.wet(v(x, -12, 0)),
            "level at x {x}"
        );
    }
}

/// A command digging beside one end of a long lake wakes the water near
/// it only: the far end stays a body while the near end runs.
#[test]
fn a_dig_beside_a_long_lake_wakes_only_the_water_near_it() {
    let mut t = T::new(
        &[
            (v(-120, -16, -16), v(120, 0, 16), AIR),
            (v(-120, -16, -16), v(120, -8, 16), water()),
        ],
        2,
    );
    t.tick();
    t.edit(v(100, -24, -16), v(120, -16, 16), AIR);
    t.tick();
    t.tick();
    assert!(t.core.column_fill() > 0, "the near end runs");
    assert!(t.core.is_moving(v(110, -12, 0)) || t.wet(v(110, -20, 0)));
    let far = t
        .core
        .body_at(v(-110, -12, 0))
        .expect("the far end is a body");
    assert!(!t.core.is_moving(v(-110, -12, 0)));
    assert!(far.voxels() > 0);
    let ticks = t.until_rest(1200);
    assert!(ticks < 1200, "still moving after 60 s");
    println!("at rest after {} s", ticks as f32 / 20.0);
    let bodies: Vec<_> = t.core.bodies().collect();
    assert_eq!(bodies.len(), 1, "one body again");
    // 240 x 32 x 8 voxels, the pit's 20 x 32 x 8 filled first: 7.33
    // voxels over the lake's bed.
    assert_eq!(
        bodies[0].volume(),
        240 * 32 * 8 * F - t.core.ledger().evaporated
    );
    assert_eq!(bodies[0].surface_y(), -8);
    assert!(t.wet(v(-110, -9, 0)) && !t.wet(v(-110, -8, 0)));
}

/// A ball of water dropped into a tank with one-voxel walls inside the
/// water cells wakes it where it lands; none of it leaves the tank, and
/// the tank comes to rest as one body.
#[test]
fn a_ball_dropped_into_a_thin_walled_tank_stays_in_it() {
    let mut t = T::new(
        &[
            (v(-34, 0, -34), v(34, 16, 34), stone()),
            (v(-33, 0, -33), v(33, 16, 33), AIR),
            (v(-33, 0, -33), v(33, 8, 33), water()),
        ],
        2,
    );
    t.tick();
    t.edit(v(-6, 30, -6), v(6, 40, 6), water());
    let mut woke = false;
    for i in 0..60 {
        t.tick();
        woke |= t.core.stats().columns.woken > 0;
        let out = t.wet_in(v(34, 0, -40), v(40, 16, 40))
            + t.wet_in(v(-40, 0, -40), v(-34, 16, 40))
            + t.wet_in(v(-34, 0, 34), v(34, 16, 40))
            + t.wet_in(v(-34, 0, -40), v(34, 16, -34));
        assert_eq!(out, 0, "water outside the tank at tick {i}");
    }
    assert!(woke, "the landing woke the tank");
    let ticks = t.until_rest(1200);
    assert!(ticks < 1200, "still moving after 60 s");
    assert_eq!(t.core.bodies().count(), 1);
}

/// A save in the middle of a dam break keeps the moving water in the
/// columns (format 25): the settle moves none of it, a fresh core restored
/// from the record holds the same, and the straight and the loaded run go
/// on alike (digest and world hash every tick) to rest.
#[test]
fn a_save_mid_flow_keeps_the_columns() {
    let run = |load: bool| {
        let mut t = T::new(&gate_box(), 2);
        t.tick();
        t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
        for _ in 0..10 {
            t.tick();
        }
        let before = t.core.column_fill();
        assert!(before > 0);
        t.save(load);
        assert_eq!(t.core.column_fill(), before, "the save moved water");
        let mut out = Vec::new();
        for _ in 0..1200 {
            t.tick();
            out.push((t.core.digest(), t.w.state_hash()));
            if t.core.column_fill() == 0 {
                break;
            }
        }
        out
    };
    let straight = run(false);
    let loaded = run(true);
    assert!(straight.len() < 1200, "still moving after 60 s");
    let first = straight.iter().zip(&loaded).position(|(a, b)| a != b);
    assert_eq!(first, None, "the loaded run differs");
    assert_eq!(straight.len(), loaded.len());
}

/// The flow sampler sees the columns as the core does: every voxel under a
/// wet span's level holds moving water of the core's liquid, the surge runs
/// down the box (+x) behind the opened gate, and the world's flow reads it
/// there.
#[test]
fn the_flow_sampler_reads_the_columns() {
    use lithium_core::flow::FlowSampler;
    let mut t = T::new(&gate_box(), 2);
    t.tick();
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    for _ in 0..10 {
        t.tick();
    }
    let flow = t.core.flow();
    let (spans, _) = flow.counts();
    assert!(spans > 0, "no wet span published");
    let mut fastest = 0f32;
    let mut wet = 0;
    for x in -64..64 {
        for y in -16..0 {
            let p = v(x, y, 0);
            let moving = t.core.columns.is_wet(p);
            assert_eq!(flow.is_moving(p), moving, "at {p}");
            assert_eq!(
                flow.moving_liquid(&t.w, p),
                moving.then_some(water()),
                "at {p}"
            );
            if moving {
                wet += 1;
                let u = flow.velocity_at(p).expect("a velocity in moving water");
                fastest = fastest.max(u.x);
            }
        }
    }
    assert!(wet > 0, "no moving water along the box");
    assert!(fastest > 0.3, "the surge runs at {fastest} m/s");
    let at = (v(-30, -14, 0).as_dvec3() + 0.5) / 16.0;
    assert!(flow.velocity(&t.w, at).is_some_and(|u| u.x > 0.0));
}

/// The sampler's box test (buoyancy's dry check) says "maybe" for every
/// box holding moving water and "no" far from it, so skipping the boxes
/// it clears changes no sample.
#[test]
fn the_flow_sampler_box_test_never_misses_moving_water() {
    use lithium_core::flow::FlowSampler;
    let mut t = T::new(&gate_box(), 2);
    t.tick();
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    for _ in 0..10 {
        t.tick();
    }
    let flow = t.core.flow();
    let mut cleared = 0;
    for x in (-72..72).step_by(5) {
        for y in (-24..8).step_by(3) {
            for z in (-24..24).step_by(7) {
                let (lo, hi) = (v(x, y, z), v(x + 4, y + 2, z + 6));
                if flow.may_hold_moving_liquid(&t.w, lo, hi) {
                    continue;
                }
                cleared += 1;
                for vx in lo.x..=hi.x {
                    for vy in lo.y..=hi.y {
                        for vz in lo.z..=hi.z {
                            assert!(!flow.is_moving(v(vx, vy, vz)), "missed at {vx},{vy},{vz}");
                        }
                    }
                }
            }
        }
    }
    assert!(cleared > 0, "no box cleared");
    assert!(flow.may_hold_moving_liquid(&t.w, v(-64, -16, -4), v(64, 0, 4)));
    assert!(!flow.may_hold_moving_liquid(&t.w, v(500, 0, 500), v(510, 8, 510)));
}

/// A thin sheet spread on a wide flat floor settles into whole voxels
/// (sheets up to 1/4 voxel gather rather than evaporate): nothing is
/// booked evaporated and the 64 voxels placed stand as 64 voxels again.
#[test]
fn a_sheet_on_a_wide_floor_settles_into_voxels() {
    let mut t = T::new(&[], 2);
    t.edit(v(-4, 0, -4), v(4, 1, 4), water());
    t.tick();
    assert!(
        t.core.column_fill() > 0,
        "placed water touching no body moves"
    );
    let ticks = t.until_rest(1200);
    assert!(ticks < 1200, "still moving after 60 s");
    assert_eq!(t.core.ledger().evaporated, 0, "{:?}", t.core.ledger());
    assert_eq!(t.voxels(), 64, "the sheet's water as whole voxels");
}

/// A sheet spread beside a brim-full pool and over it settles into as many
/// voxels as its water fills. The pool kept 8 voxels of the sheet as excess
/// at rest (88 voxels shown for 96): the sheet's spans on its water gave it
/// more than its region holds.
#[test]
fn a_sheet_beside_a_pool_settles_into_voxels() {
    let mut t = T::new(
        &[
            (v(-14, -2, -2), v(-10, 0, 2), AIR),
            (v(-14, -2, -2), v(-10, 0, 2), water()),
        ],
        2,
    );
    t.tick();
    let pool = t.voxels();
    assert_eq!(pool, 32);
    t.edit(v(-4, 0, -4), v(4, 1, 4), water());
    let ticks = t.until_rest(1200);
    assert!(ticks < 1200, "still moving after 60 s");
    assert_eq!(t.core.ledger().evaporated, 0, "{:?}", t.core.ledger());
    assert!(
        t.core.bodies().all(|b| b.excess() == 0),
        "no excess at rest"
    );
    assert_eq!(t.voxels(), pool + 64, "the sheet's water as whole voxels");
}

/// A block written into a pouring lip's voxel mid-flight: the stream's
/// water goes back behind the lip and the water comes to rest. The arc
/// traced again from a shut lip landed nowhere, and its water waited in
/// flight for good (grass grown into the meadow's lips).
#[test]
fn a_lip_shut_mid_flight_comes_to_rest() {
    let mut t = T::new(&[(v(-40, 0, -8), v(0, 8, 8), stone())], 2);
    t.tick();
    t.edit(v(-12, 8, -4), v(-4, 10, 4), water());
    let mut lip = None;
    for _ in 0..200 {
        t.tick();
        lip = t
            .core
            .streams()
            .into_iter()
            .find(|s| s.1 == 0 && s.2 > 0)
            .map(|s| s.0);
        if lip.is_some() {
            break;
        }
    }
    let lip = lip.expect("the ledge pours off its edge");
    t.edit(lip, lip + IVec3::ONE, stone());
    let mut ticks = 0;
    while ticks < 1200 && !(t.core.is_at_rest() && t.core.stream_fill() == 0) {
        t.tick();
        ticks += 1;
    }
    assert!(
        ticks < 1200,
        "still moving after 60 s: {} in the columns, streams {:?}",
        t.core.column_fill(),
        t.core.streams()
    );
    // Depth-rested fractional sheets are kept in frozen columns.
    // Its storage need not be empty, but it must have no live work.
    assert!(
        t.core.column_fill() == 0 || t.core.baked().iter().any(|b| b.0 > 0),
        "remaining column water is baked"
    );
    t.tick(); // Book any final hand-off before checking the stable state.
    // The bake clock keeps advancing in its digest; compare the water's
    // physical state separately from that scheduling metadata.
    let physical = |t: &T| {
        (
            t.core.columns.digest(),
            t.core.bodies.digest(),
            t.core.streams.digest(),
            t.w.state_hash(),
        )
    };
    let settled = physical(&t);
    for _ in 0..20 {
        t.tick(); // T also verifies exact mass on every tick.
        let s = t.core.stats();
        assert!(t.core.is_at_rest());
        assert_eq!(
            t.core.stream_fill(),
            0,
            "the shut lip holds no water in flight"
        );
        assert_eq!(
            (
                s.columns.work,
                s.columns.woken,
                s.columns.snapped,
                s.refreshed,
                s.traced
            ),
            (0, 0, 0, 0, 0),
            "settled water does no simulation work"
        );
        assert_eq!(physical(&t), settled);
    }
}

/// The hand-offs on 1, 2, 4 and 8 threads: the same digest, world hash
/// and ledger.
#[test]
fn hand_offs_do_not_depend_on_threads() {
    let mut out = Vec::new();
    for threads in [1, 2, 4, 8] {
        let mut t = T::new(&gate_box(), threads);
        t.tick();
        t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
        for _ in 0..200 {
            t.tick();
        }
        out.push((
            t.core.digest(),
            t.w.state_hash(),
            t.core.ledger().total(),
            t.core.stats().columns.snapped,
        ));
    }
    assert!(out.windows(2).all(|w| w[0] == w[1]), "{out:?}");
}

/// Probe: a roof tank drained through a plug into a channel over a drop
/// (the reservoir's), levels and fluxes along the plug line.
#[test]
#[ignore]
fn reservoir_probe() {
    let mut t = T::new(
        &[
            (v(-104, 0, -36), v(-32, 48, 36), stone()),
            (v(-100, 16, -32), v(-36, 48, 32), AIR),
            (v(-100, 16, -32), v(-36, 30, 32), water()),
            (v(-32, 0, -8), v(0, 24, 8), stone()),
            (v(-32, 16, -6), v(0, 24, 6), AIR),
            (v(0, -32, -40), v(64, 0, 40), AIR),
        ],
        4,
    );
    t.tick();
    t.edit(v(-36, 16, -6), v(-32, 48, 6), AIR);
    for s in 0..240 {
        for _ in 0..20 {
            t.tick();
        }
        if s % 10 == 9 {
            let row = t.core.columns.probe_row(0, 16);
            let b: Vec<_> = t
                .core
                .bodies()
                .map(|b| (b.id(), b.volume(), b.level() - 16 * F, b.outlet_count()))
                .collect();
            println!(
                "{} s: cols {} bodies {b:?} k {}",
                s + 1,
                t.core.column_fill(),
                t.core.stats().columns.substeps
            );
            let s: Vec<String> = row
                .iter()
                .filter(|r| r.0 < 8)
                .map(|r| format!("{}:{}/{}", r.0, r.1, r.2))
                .collect();
            println!("   {}", s.join(" "));
        }
    }
}
