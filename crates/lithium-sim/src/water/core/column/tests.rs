//! Column tests: a lake at rest stays exact, mass is exact, a dam break's
//! front against Ritter's solution, a thin wall holds, a one-voxel ditch
//! holds, a one-voxel gap flows, and the threads change nothing. Water goes
//! straight into the columns ([`Columns::take_in`]) over a world of stone
//! below `y = 0`.

use std::collections::BTreeMap;

use glam::{IVec3, UVec3};
use lithium_core::World;
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::materials::AIR;
use lithium_gen::ChunkBuilder;

use super::Columns;
use crate::water::core::body::Bodies;
use crate::water::core::body::flood::{Cells, insert};
use crate::water::core::fall::Streams;
use crate::water::core::fluid::{Fluid, FluidParams, Fluids};
use crate::water::{FILL, Ledger};

const F: i64 = FILL as i64;

pub(super) fn stone() -> u8 {
    lithium_core::testutil::id("stone")
}

pub(super) fn water() -> u8 {
    lithium_core::testutil::id("water")
}

/// A world of stone below `y = 0` and air above (x and z in -128..128,
/// y in -64..64), `boxes` painted in order (`lo..hi`), and columns.
pub(super) struct T {
    pub(super) w: World,
    pub(super) b: Bodies,
    pub(super) c: Columns,
    pub(super) ledger: Ledger,
    /// Water in the air and the water steps run.
    pub(super) streams: Streams,
    pub(super) step: u64,
    pub(super) fluid: Fluid,
    pool: rayon::ThreadPool,
    total: i64,
}

impl T {
    pub(super) fn new(boxes: &[(IVec3, IVec3, u8)], threads: usize, params: FluidParams) -> Self {
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::new(4, 2, 4),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        let mut cb = ChunkBuilder::new();
        for &c in &coords {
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
            w.insert_packed(0, c, &cb.pack()).expect("insert");
        }
        let mut fluid = Fluids::water(water())
            .iter()
            .next()
            .cloned()
            .expect("water is registered");
        fluid.params = params;
        Self {
            w,
            b: Bodies::default(),
            c: Columns::default(),
            ledger: Ledger::default(),
            streams: Streams::default(),
            step: 0,
            fluid,
            pool: rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .expect("a pool"),
            total: 0,
        }
    }

    /// Water in the open voxels of box `lo..hi`.
    pub(super) fn pour(&mut self, lo: IVec3, hi: IVec3) {
        let mut cells = Cells::new();
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let v = IVec3::new(x, y, z);
                    if self.w.get_voxel(0, v) == AIR {
                        insert(&mut cells, v);
                    }
                }
            }
        }
        let n = crate::water::core::body::flood::count(&cells) as i64;
        let w = crate::water::core::body::Woken {
            cells,
            top: None,
            fill: n * F,
        };
        let lost = self
            .c
            .take_in(&self.w, water(), &self.b, &w, &mut self.ledger);
        assert_eq!(lost, 0);
        self.total += n * F;
    }

    /// `n` water steps; the mass is checked after each.
    pub(super) fn run(&mut self, n: u32) {
        for _ in 0..n {
            self.c.tick(
                &self.w,
                water(),
                &mut self.b,
                &self.fluid,
                &self.pool,
                1,
                self.step,
                &mut self.streams,
                &[],
                &mut self.ledger,
            );
            self.step += 1;
            self.streams.upkeep(1);
            self.c.upkeep();
            assert_eq!(
                self.c.fill() + self.streams.fill() + self.ledger.total(),
                self.total,
                "mass"
            );
        }
    }

    /// The level of the span holding `v` (fill units; `v`'s floor when
    /// no tile holds it).
    pub(super) fn level(&self, v: IVec3) -> i64 {
        self.c.level_at(v).unwrap_or(v.y as i64 * F)
    }

    /// Fill held in spans whose cells' origins lie in `lo..hi` (x, z).
    pub(super) fn fill_in(&self, lo: (i32, i32), hi: (i32, i32)) -> i64 {
        let mut s = 0;
        for (k, t) in &self.c.tiles {
            for (c, spans) in t.cells.iter().enumerate() {
                let (x, z) = super::tile::origin(*k, c as u8);
                if x >= lo.0 && x < hi.0 && z >= lo.1 && z < hi.1 {
                    s += spans.iter().map(|s| s.volume).sum::<i64>();
                }
            }
        }
        s
    }

    /// The largest |flux| of any face.
    fn max_flux(&self) -> i64 {
        self.c
            .tiles
            .values()
            .flat_map(|t| t.links.iter().map(|l| l.flux.abs()))
            .chain(self.c.blinks.values().map(|l| l.flux.abs()))
            .max()
            .unwrap_or(0)
    }
}

pub(super) fn v(x: i32, y: i32, z: i32) -> IVec3 {
    IVec3::new(x, y, z)
}

/// Every span's fill, by key.
fn volumes(c: &Columns) -> BTreeMap<(super::tile::TKey, usize, usize), i64> {
    let mut out = BTreeMap::new();
    for (k, t) in &c.tiles {
        for (ci, spans) in t.cells.iter().enumerate() {
            for (i, s) in spans.iter().enumerate().filter(|(_, s)| s.volume != 0) {
                out.insert((*k, ci, i), s.volume);
            }
        }
    }
    out
}

#[test]
fn a_lake_at_rest_stays_exact() {
    // A basin off the cell grid with a stepped, uneven floor and a
    // pillar, water to y -3 everywhere in it.
    let air = (v(-21, -12, -17), v(19, 0, 15), AIR);
    let step = (v(-21, -12, -17), v(-3, -7, 15), stone());
    let pillar = (v(2, -12, 1), v(5, 0, 3), stone());
    let mut t = T::new(&[air, step, pillar], 2, FluidParams::default());
    t.pour(v(-21, -12, -17), v(19, -3, 15));
    let before = volumes(&t.c);
    t.run(300);
    assert_eq!(t.max_flux(), 0);
    assert_eq!(volumes(&t.c), before);
    assert_eq!(t.level(v(0, -5, 0)), -3 * F);
    assert_eq!(t.level(v(-10, -6, 0)), -3 * F);
}

#[test]
fn mass_is_exact_through_a_dam_break_in_a_box() {
    let air = (v(-40, -16, -10), v(40, 0, 10), AIR);
    let mut t = T::new(&[air], 4, FluidParams::default());
    t.pour(v(-40, -16, -10), v(-20, 0, 10));
    for s in 0..10 {
        t.run(30);
        let row: Vec<String> = (-40..40)
            .step_by(8)
            .map(|x| format!("{:.1}", (t.level(v(x, -16, 0)) + 16 * F) as f64 / F as f64))
            .collect();
        println!("box {s}s: {}", row.join(" "));
    }
    // It spread over the whole box and came to (nearly) one level.
    let (a, b) = (t.level(v(-38, -15, 0)), t.level(v(38, -15, 0)));
    assert!((a - b).abs() <= F, "{a} {b}");
    assert_eq!(t.c.fill() + t.ledger.total(), t.total);
    // Only the thin front's films evaporated.
    println!("evaporated {} of {}", t.ledger.evaporated, t.total);
    assert!(t.ledger.evaporated * 1000 < t.total, "{:?}", t.ledger);
}

/// Ritter (1892): a dam of depth `h0` released at `t = 0` on a dry flat
/// bed, frictionless; its tip runs at `2 c0` (`c0 = √(g h0)`), the depth at
/// `x` is `(2 c0 - x/t)² / 9g`, so the depth `h0/16` stands at `1.25 c0 t`
/// and the depth at the dam stays `4/9 h0`. The 1/16-depth front is
/// compared with that point (the test compared it with the tip, `2 c0 t`,
/// which the exact solution itself misses by 38 %; the front met it only
/// through spurious substeps).
#[test]
fn a_dam_break_front_runs_like_ritter() {
    let h0 = 16;
    let air = (v(-128, -16, -4), v(128, 0, 4), AIR);
    let mut t = T::new(&[air], 2, FluidParams::default());
    t.pour(v(-128, -16, -4), v(0, -16 + h0, 4));
    let c0 = (9.81f64 * h0 as f64 / 16.0).sqrt();
    let mut ks = Vec::new();
    for (steps, at) in [(15, 0.5f64), (15, 1.0)] {
        for _ in 0..steps {
            t.run(1);
            ks.push(t.c.stats.substeps);
        }
        // The front: the furthest cell holding at least 1/16 h0.
        let mut front = 0;
        for x in (0..128).step_by(4) {
            if t.level(v(x, -16, 0)) - (-16 * F) >= h0 as i64 * F / 16 {
                front = x + 4;
            }
        }
        let ritter = 1.25 * c0 * at * 16.0;
        let dam = (t.level(v(0, -16, 0)) + 16 * F) as f64 / F as f64;
        println!(
            "t {at}: front {front} voxels, Ritter {ritter:.1}; depth at the dam {dam:.2}, Ritter {:.2}; substeps {ks:?}",
            4.0 / 9.0 * h0 as f64
        );
        let err = (front as f64 - ritter).abs() / ritter;
        assert!(err < 0.25, "front {front} against {ritter:.1}");
    }
}

#[test]
fn a_thin_wall_inside_the_cells_holds() {
    // A tank with walls one voxel thick standing inside the water cells.
    let rim = (v(-18, -16, -14), v(17, 0, 13), AIR);
    let walls = (v(-14, -16, -10), v(13, 0, 9), stone());
    let inside = (v(-13, -16, -9), v(12, 0, 8), AIR);
    let mut t = T::new(&[rim, walls, inside], 2, FluidParams::default());
    t.pour(v(-13, -16, -9), v(12, -6, 8));
    // A heap on one side so it moves.
    t.pour(v(-13, -6, -9), v(-4, -2, 8));
    t.run(300);
    for x in [-18, -17, -16, -15, 13, 14, 15, 16] {
        for z in -14..13 {
            assert!(!t.c.is_wet(v(x, -16, z)), "wet outside at {x} {z}");
        }
    }
    for z in [-14, -13, -12, -11, 9, 10, 11, 12] {
        for x in -18..17 {
            assert!(!t.c.is_wet(v(x, -16, z)), "wet outside at {x} {z}");
        }
    }
    assert_eq!(t.c.fill(), t.total);
}

#[test]
fn a_one_voxel_ditch_holds() {
    // A ditch one voxel wide and 6 deep, off the cell grid, half full.
    let ditch = (v(-1, -6, -20), v(0, 0, 20), AIR);
    let mut t = T::new(&[ditch], 2, FluidParams::default());
    t.pour(v(-1, -6, -20), v(0, -3, 20));
    let before = volumes(&t.c);
    t.run(200);
    assert_eq!(t.level(v(-1, -6, 0)), -3 * F);
    assert_eq!(volumes(&t.c), before);
    assert_eq!(t.max_flux(), 0);
}

#[test]
fn a_one_voxel_gap_flows() {
    // Two basins split by a wall two voxels thick inside one water cell
    // (x 1..3), a slot one voxel wide cut through it.
    let basins = (v(-33, -32, -15), v(35, 0, 17), AIR);
    let wall = (v(1, -32, -15), v(3, 0, 17), stone());
    let slot = (v(1, -32, 2), v(3, 0, 3), AIR);
    let mut t = T::new(&[basins, wall, slot], 2, FluidParams::default());
    t.pour(v(-33, -32, -15), v(1, -8, 17));
    t.run(30);
    let right = t.fill_in((4, -16), (36, 20));
    assert!(right > 0, "water came through the slot");
    t.run(1800);
    let (l, r) = (t.level(v(-20, -32, 0)), t.level(v(20, -32, 0)));
    println!(
        "gap: left {} right {}",
        l as f64 / F as f64,
        r as f64 / F as f64
    );
    assert!((l - r).abs() <= F, "left {l} right {r}");
}

/// The seiche case (a 12 m channel, 0.5 m deep, a gate on 1.25 m
/// opened at one end) is quiet everywhere within about a seiche period. A
/// dead-band that stopped moving faces too left it a stair of one dead-band
/// a cell, 0.7 voxel out of level and quiet only at 22 s.
#[test]
fn a_seiche_in_a_channel_dies_within_a_period() {
    let p = FluidParams::default();
    let air = (v(-96, -24, -8), v(96, 0, 8), AIR);
    let mut t = T::new(&[air], 2, p);
    t.pour(v(-96, -24, -8), v(96, -16, 8));
    t.pour(v(-96, -16, -8), v(-72, -4, 8));
    let need = p.snap_quiet_ms * p.steps_per_second / 1000;
    let quiet = |t: &T| {
        let w = &t.c.work;
        (0..t.c.flat.spans()).all(|i| w.vol[i] <= 0 || w.quiet[i] >= need)
    };
    let mut at = None;
    for s in 0..20 {
        t.run(30);
        if at.is_none() && quiet(&t) {
            at = Some(s + 1);
        }
    }
    println!("channel quiet at {at:?} s");
    assert!(at.is_some_and(|s| s <= 12), "quiet at {at:?} s");
    // Level within half a voxel end to end (the snap then flattens it).
    let (a, b) = (t.level(v(-94, -24, 0)), t.level(v(94, -24, 0)));
    assert!((a - b).abs() <= F / 2, "{a} {b}");
}

/// Sheets up to 1/4 voxel settle into whole voxels rather than
/// evaporating: the last sheet on a shelf draining over its edge goes
/// quiet (the snap then gathers it into voxels) while it still runs at
/// a few mm/s by `|Q| / A`, and none of it evaporates. A sheet may stop
/// thicker when no lower ground lies within `local_depth * rest_reach`;
/// genuine sheets <= 1/4 voxel still gather cleanly.
#[test]
fn a_draining_sheet_on_a_shelf_goes_quiet_and_keeps_its_water() {
    let p = FluidParams::default();
    let air = (v(-32, 0, -8), v(32, 24, 8), AIR);
    let shelf = (v(-32, 0, -8), v(0, 8, 8), stone());
    let mut t = T::new(&[air, shelf], 2, p);
    t.pour(v(-32, 8, -8), v(0, 9, 8));
    // The weir law alone takes about 17 s to bring a voxel down to a
    // sheet over a 2 m shelf.
    t.run(900);
    assert!(t.fill_in((-32, -8), (0, 8)) > 0, "the shelf keeps a sheet");
    assert_eq!(t.ledger.evaporated, 0, "{:?}", t.ledger);
    let need = p.snap_quiet_ms * p.steps_per_second / 1000;
    let (f, w) = (&t.c.flat, &t.c.work);
    for i in 0..f.spans() {
        let (k, c, _) = f.keys[i];
        if super::tile::origin(k, c).0 < 0 && w.vol[i] > 0 && f.geo[i].floor == 8 {
            let depth = w.level[i] - 8 * F;
            assert!(
                depth <= p.settle_depth as i64
                    || (w.rest[i] && w.rest_d[i] as i64 * F > p.rest_reach as i64 * depth),
                "span {i}: a sheet {depth} deep without thin-sheet or local-depth rest"
            );
            assert!(w.quiet[i] >= need, "span {i} not quiet: {}", w.quiet[i]);
        }
    }
}

#[test]
fn columns_do_not_depend_on_threads() {
    let mut digests = Vec::new();
    for threads in [1, 2, 4, 8] {
        let air = (v(-60, -16, -30), v(60, 0, 30), AIR);
        let post = (v(-5, -16, -5), v(5, 0, 5), stone());
        let mut t = T::new(&[air, post], threads, FluidParams::default());
        t.pour(v(-60, -16, -30), v(-30, 0, 30));
        t.run(90);
        digests.push((t.c.digest(), t.c.fill()));
    }
    assert!(digests.windows(2).all(|d| d[0] == d[1]), "{digests:?}");
}

/// Deep still water (2.5 m, the top of one substep's band) in a basin on
/// the cell grid and off it (a one-voxel strip and corner at one side), a
/// bump in one corner: it comes to rest. Without the wave cap the q-centred
/// step grew a checkerboard there (levels voxels apart, never quiet).
#[test]
fn deep_water_on_and_off_the_grid_comes_to_rest() {
    for x0 in [0, 3] {
        let (lo, hi) = (v(x0, -44, x0), v(x0 + 48, 0, x0 + 48));
        let mut t = T::new(&[(lo, hi, AIR)], 2, FluidParams::default());
        t.pour(lo, v(hi.x, -4, hi.z));
        t.pour(v(lo.x, -4, lo.z), v(lo.x + 6, -3, lo.z + 6));
        t.run(600);
        let mut lv = Vec::new();
        for z in (lo.z..hi.z).step_by(4) {
            for x in (lo.x..hi.x).step_by(4) {
                lv.push(t.level(v(x, -43, z)));
            }
        }
        let spread = lv.iter().max().unwrap_or(&0) - lv.iter().min().unwrap_or(&0);
        // Within the snap's band, every face slower than a few mm/s.
        assert!(spread <= F / 8, "x0 {x0}: spread {spread}");
        assert!(t.max_flux() < 1000, "x0 {x0}: flux {}", t.max_flux());
    }
}

/// The floor search a brick word at a time finds what the search a voxel at
/// a time finds, over ledges, slabs and open drops.
#[test]
fn the_floor_search_by_brick_words_finds_the_voxel_search_floor() {
    let boxes = [
        (v(-40, -30, -40), v(40, 0, 40), AIR),
        (v(-20, -12, -20), v(-4, -9, 30), stone()),
        (v(3, 17, -7), v(9, 18, 11), stone()),
        (v(-33, 40, 5), v(-30, 63, 9), stone()),
        (v(10, -30, 10), v(12, -1, 12), stone()),
    ];
    let t = T::new(&boxes, 1, FluidParams::default());
    let mut rd = crate::water::core::body::flood::Reader::new(&t.w, water());
    for z in (-41..41).step_by(3) {
        for x in (-41..41).step_by(2) {
            for y in [-64, -31, -30, -13, -9, -8, 0, 1, 17, 18, 19, 40, 63, 64, 70] {
                let p = v(x, y, z);
                let mut want = p.y;
                while want > p.y - super::FLOOR_SEARCH
                    && !super::is_solid(&mut rd, IVec3::new(p.x, want - 1, p.z))
                {
                    want -= 1;
                }
                assert_eq!(super::floor_under(&mut rd, p), want, "{p}");
            }
        }
    }
}

/// Reference voxel-at-a-time [`Columns::take_in`] implementation: per span
/// the fill added, and the fill no
/// span took.
fn take_by_voxel(
    c: &Columns,
    w: &crate::water::core::body::Woken,
) -> (BTreeMap<(super::tile::TKey, usize, usize), i64>, i64) {
    use super::tile::{cell_of, sub_of, tile_of};
    let mut voxels = Vec::new();
    for (k, m) in &w.cells {
        let gb = crate::water::core::body::flood::unbkey(*k);
        for (z, &row) in m.iter().enumerate() {
            let mut bits = row;
            while bits != 0 {
                let b = bits.trailing_zeros();
                bits &= bits - 1;
                voxels.push(gb * 8 + IVec3::new((b & 7) as i32, (b >> 3) as i32, z as i32));
            }
        }
    }
    let each = |v: &IVec3| match w.top {
        Some((y, part)) if v.y == y => part,
        _ => F,
    };
    let mut short = voxels.iter().map(each).sum::<i64>() - w.fill;
    let n = voxels.len().max(1) as i64;
    let (per, rest) = if short < 0 {
        (-short / n, (-short % n) as usize)
    } else {
        (0, 0)
    };
    let (mut out, mut lost) = (BTreeMap::new(), 0);
    for (i, v) in voxels.iter().enumerate().rev() {
        let mut f = each(v) + per + (i < rest) as i64;
        if short > 0 {
            let cut = short.min(f);
            f -= cut;
            short -= cut;
        }
        let k = tile_of(*v);
        let (bit, ci) = (sub_of(*v), cell_of(*v) as usize);
        let j = c
            .tiles
            .get(&k)
            .and_then(|t| t.cells.get(ci))
            .and_then(|s| s.iter().position(|s| s.has(bit, v.y)));
        match j {
            Some(j) => *out.entry((k, ci, j)).or_insert(0) += f,
            None => lost += f,
        }
    }
    (out, lost)
}

/// The fill taken in by runs of a cell row is the fill a voxel at a time
/// takes, span by span, for woken sets with a top layer, more fill than
/// their voxels and less, over thin walls, ledges and voxels no span holds.
#[test]
fn water_taken_in_by_runs_is_what_a_voxel_at_a_time_takes() {
    let boxes = [
        (v(-40, -24, -40), v(40, 0, 40), AIR),
        (v(-13, -24, -40), v(-12, -6, 40), stone()),
        (v(5, -24, -9), v(31, -14, -8), stone()),
        (v(-30, -12, 10), v(-2, -11, 30), stone()),
        (v(17, -24, 17), v(19, 0, 19), stone()),
    ];
    let mut t = T::new(&boxes, 1, FluidParams::default());
    t.pour(v(-40, -24, -40), v(40, -20, 40));
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = |n: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    for case in 0..24 {
        let (lo, hi) = (
            v(
                -42 + rnd(40) as i32,
                -26 + rnd(16) as i32,
                -42 + rnd(40) as i32,
            ),
            v(2 + rnd(40) as i32, -8 + rnd(10) as i32, 2 + rnd(40) as i32),
        );
        let keep = 1 + rnd(4);
        let mut cells = Cells::new();
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let p = v(x, y, z);
                    if rnd(keep) == 0 && (t.w.get_voxel(0, p) == AIR || rnd(8) == 0) {
                        insert(&mut cells, p);
                    }
                }
            }
        }
        let n = crate::water::core::body::flood::count(&cells) as i64;
        let top = (case % 3 != 0).then(|| (lo.y + rnd(8) as i32, 1 + rnd(F as u64) as i64));
        let held = n * F;
        let fill = match case % 4 {
            0 => held,
            1 => held + rnd(3 * n as u64 + 7) as i64,
            2 => (held - rnd(held as u64 / 3 + 1) as i64).max(0),
            _ => (held - 5 * F - rnd(F as u64) as i64).max(0),
        };
        let w = crate::water::core::body::Woken { cells, top, fill };
        let (want, want_lost) = take_by_voxel(&t.c, &w);
        let before = volumes(&t.c);
        let lost = t.c.add_woken(&w);
        let after = volumes(&t.c);
        let mut got = BTreeMap::new();
        for (k, a) in &after {
            let d = a - before.get(k).copied().unwrap_or(0);
            if d != 0 {
                got.insert(*k, d);
            }
        }
        for (k, b) in &before {
            if !after.contains_key(k) {
                got.insert(*k, -b);
            }
        }
        let want: BTreeMap<_, _> = want.into_iter().filter(|e| e.1 != 0).collect();
        assert_eq!(lost, want_lost, "case {case}: lost");
        assert_eq!(got, want, "case {case}");
    }
}
