//! Body tests: level and volume are exact inverses, U-tubes, spill, merge,
//! split, siphons, puddle beds, displacement and the journal's bookkeeping.
//! Mass is checked everywhere: water voxels, the bodies' balances and the
//! ledger never change their sum.

use glam::{IVec3, UVec3};
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::journal::BrickChange;
use lithium_core::materials::AIR;
use lithium_core::refs::{BrickRefKind, ChunkRefKind};
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_gen::ChunkBuilder;

use super::{Bodies, Body, Cap};
use crate::water::{FILL, Ledger};

const F: i64 = FILL as i64;

pub(super) fn stone() -> u8 {
    lithium_core::testutil::id("stone")
}

pub(super) fn water() -> u8 {
    lithium_core::testutil::id("water")
}

/// A world of stone below `y = 0` and air above, then `boxes` painted in
/// order (`lo..hi`, exclusive), and a body tracker with every chunk in
/// reach.
pub(super) struct T {
    pub(super) w: World,
    pub(super) b: Bodies,
    pub(super) ledger: Ledger,
    journal: Vec<BrickChange>,
}

impl T {
    pub(super) fn new(boxes: &[(IVec3, IVec3, u8)]) -> Self {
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
        w.changes.enable();
        Self {
            w,
            b: Bodies::default(),
            ledger: Ledger::default(),
            journal: Vec::new(),
        }
    }

    pub(super) fn tick(&mut self) {
        self.w.changes.take_into(&mut self.journal);
        let mut changed = Vec::new();
        let reach = super::Reach {
            window: crate::state::window(&self.w),
            anchors: &[IVec3::ZERO],
        };
        self.b.step(
            &mut self.w,
            water(),
            reach,
            &self.journal,
            &mut self.ledger,
            &mut changed,
        );
    }

    /// Water voxels in the window.
    fn voxels(&self) -> i64 {
        let mut n = 0i64;
        for c in self.w.levels[0].window_coords() {
            match self.w.chunk_ref(0, c).kind() {
                ChunkRefKind::Uniform(m) if m == water() => n += 64 * 64 * 64,
                ChunkRefKind::Pool(ci) => {
                    for r in &self.w.chunks.get(ci).bricks {
                        match r.kind() {
                            BrickRefKind::Uniform(m) if m == water() => n += 512,
                            BrickRefKind::Pool(i) => {
                                n += self
                                    .w
                                    .bricks
                                    .get(i)
                                    .voxels
                                    .iter()
                                    .filter(|&&v| v == water())
                                    .count() as i64
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        n
    }

    /// The conserved total (spill excess waiting for the core's fall
    /// streams counted).
    pub(super) fn mass(&self) -> i64 {
        self.voxels() * F + self.b.fill() + self.ledger.total() + self.spilled()
    }

    /// Spill excess handed to the core's fall streams.
    pub(super) fn spilled(&self) -> i64 {
        self.b.spills.iter().map(|s| s.1).sum()
    }

    pub(super) fn at(&self, v: IVec3) -> u8 {
        self.w.get_voxel(0, v)
    }

    pub(super) fn body_at(&self, v: IVec3) -> &Body {
        let id = self
            .b
            .owner(v)
            .unwrap_or_else(|| panic!("no body owns {v}"));
        self.b.get(id).expect("listed")
    }

    /// A command box of `m` over `lo..hi`.
    pub(super) fn edit(&mut self, lo: IVec3, hi: IVec3, m: u8) {
        let e = Edit::Box {
            min: lo.as_dvec3() / 16.0,
            max: hi.as_dvec3() / 16.0,
            material: m,
        };
        self.w
            .issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
            .expect("edit");
    }

    /// Add `fill` to the body owning `v`, booked as a source.
    pub(super) fn pour(&mut self, v: IVec3, fill: i64) {
        let id = self.b.owner(v).expect("a body");
        assert!(self.b.add_fill(id, fill));
        self.ledger.commands -= fill;
    }

    /// The top water voxel's height in column (x, z) between `y0..y1`.
    fn top(&self, x: i32, z: i32, y0: i32, y1: i32) -> Option<i32> {
        (y0..y1)
            .rev()
            .find(|&y| self.at(IVec3::new(x, y, z)) == water())
    }
}

pub(super) fn v(x: i32, y: i32, z: i32) -> IVec3 {
    IVec3::new(x, y, z)
}

/// A 32 x 32 pit dug 12 deep, water to 4 below the ground.
fn pit() -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-16, -12, -16), v(16, 0, 16), AIR),
        (v(-16, -12, -16), v(16, -4, 16), water()),
    ]
}

#[test]
fn a_lake_is_found_at_rest_with_its_level_and_volume() {
    let mut t = T::new(&pit());
    let m0 = t.mass();
    t.tick();
    assert_eq!(t.b.list.len(), 1);
    let b = t.body_at(v(0, -5, 0));
    assert_eq!(b.volume(), 32 * 32 * 8 * F);
    assert_eq!(b.level(), -4 * F);
    assert_eq!(b.surface_y(), -4);
    assert_eq!(b.outlet_count(), 0);
    assert_eq!(b.excess(), 0);
    assert_eq!(b.balance(), 0);
    assert_eq!(t.mass(), m0);
    // A quiet tick changes nothing.
    let level = b.level();
    t.tick();
    assert_eq!(t.body_at(v(0, -5, 0)).level(), level);
    assert_eq!(t.mass(), m0);
}

#[test]
fn a_write_away_from_the_water_leaves_a_lake_asleep() {
    let mut t = T::new(&pit());
    t.tick();
    // On the ground beside the pit, in the lake's bricks but not by its
    // water or its region.
    t.edit(v(18, 0, 0), v(19, 2, 1), stone());
    t.tick();
    assert_eq!(t.b.refreshed, 0);
    // Beside the water: refreshed.
    t.edit(v(-16, -4, 0), v(-15, -3, 1), stone());
    t.tick();
    assert_eq!(t.b.refreshed, 1);
}

#[test]
fn level_and_volume_are_exact_inverses() {
    let mut t = T::new(&pit());
    t.tick();
    let m0 = t.mass();
    let area = 32 * 32;
    for fill in [1, F - 1, 777, area * F * 3 + 5, -(area * F * 2 + 999), -1] {
        t.pour(v(0, -5, 0), fill);
        t.tick();
        let b = t.body_at(v(0, -12, 0));
        let level = b.level();
        // The level is the largest whose volume is at most the body's.
        assert!(b.volume_at(level) <= b.volume(), "{fill}");
        assert!(b.volume_at(level + 1) > b.volume(), "{fill}");
        // Its voxels: every layer the level is in is water, none above.
        let wet = (level + F - 1).div_euclid(F) as i32;
        assert_eq!(t.top(0, 0, -12, 0), Some(wet - 1), "{fill}");
        assert_eq!(t.top(15, -16, -12, 0), Some(wet - 1), "{fill}");
        assert_eq!(b.voxels() as i64, area * (wet + 12) as i64);
        assert_eq!(t.mass(), m0, "{fill}");
    }
}

/// Two 8 x 8 shafts 40 deep joined at the bottom by a tube under a
/// block, both holding water to `left` and `right`.
fn utube(left: i32, right: i32) -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-24, -48, -4), v(-16, 0, 4), AIR),
        (v(16, -48, -4), v(24, 0, 4), AIR),
        (v(-24, -48, -4), v(24, -40, 4), AIR),
        (v(-24, -48, -4), v(24, -40, 4), water()),
        (v(-24, -40, -4), v(-16, left, 4), water()),
        (v(16, -40, -4), v(24, right, 4), water()),
    ]
}

#[test]
fn a_u_tube_is_one_body_with_one_level() {
    let mut t = T::new(&utube(-20, -20));
    t.tick();
    assert_eq!(t.b.list.len(), 1);
    let m0 = t.mass();
    t.pour(v(-20, -30, 0), 2 * 128 * F + 64 * F);
    t.tick();
    // 2.5 layers over two 8 x 8 shafts: both rise to the same voxel.
    assert_eq!(t.top(-20, 0, -48, 0), t.top(20, 0, -48, 0));
    assert_eq!(t.top(-20, 0, -48, 0), Some(-18));
    assert_eq!(t.mass(), m0);
}

#[test]
fn unequal_arms_of_a_u_tube_come_to_one_level() {
    let mut t = T::new(&utube(-8, -32));
    let m0 = t.mass();
    t.tick();
    assert_eq!(t.b.list.len(), 1);
    // (-8 + -32) / 2: both arms at -20.
    assert_eq!(t.top(-20, 0, -48, 0), Some(-21));
    assert_eq!(t.top(20, 0, -48, 0), Some(-21));
    assert_eq!(t.mass(), m0);
}

/// Basin A (x -32..0) and basin B (x 4..36), 16 deep, split by a wall up
/// to `sill`; A holds water to `a`, B to `b` (B's floor is 8 lower).
fn pair(sill: i32, a: i32, b: i32) -> Vec<(IVec3, IVec3, u8)> {
    let mut boxes = vec![
        (v(-32, -16, -8), v(36, 0, 8), AIR),
        (v(0, -24, -8), v(36, -16, 8), AIR),
        (v(0, -24, -8), v(4, sill, 8), stone()),
    ];
    if a > -16 {
        boxes.push((v(-32, -16, -8), v(0, a, 8), water()));
    }
    if b > -24 {
        boxes.push((v(4, -24, -8), v(36, b, 8), water()));
    }
    boxes
}

#[test]
fn a_full_basin_spills_into_its_neighbour() {
    let mut t = T::new(&pair(-6, -6, -24));
    t.tick();
    assert_eq!(t.b.list.len(), 1);
    let m0 = t.mass();
    let a = t.body_at(v(-10, -10, 0)).id();
    assert!(matches!(
        t.b.get(a).and_then(|b| b.cap()),
        Some(Cap::Spill { .. })
    ));
    // Ten layers' worth over A: A stays at its sill and the excess
    // leaves at the spill point (the core's fall stream carries it into
    // B: `a_full_basin_spills_through_a_fall_into_its_neighbour`).
    t.pour(v(-10, -10, 0), 10 * 32 * 16 * F);
    for _ in 0..4 {
        t.tick();
    }
    assert_eq!(t.top(-10, 0, -24, 0), Some(-7));
    assert_eq!(t.spilled(), 10 * 32 * 16 * F);
    assert_eq!(t.mass(), m0);
}

#[test]
fn two_basins_merge_at_their_sill_and_split_below_it() {
    let mut t = T::new(&pair(-6, -6, -7));
    t.tick();
    assert_eq!(t.b.list.len(), 2);
    let m0 = t.mass();
    // B rises to the sill: one body over both.
    t.pour(v(20, -10, 0), 2 * 32 * 16 * F);
    for _ in 0..4 {
        t.tick();
    }
    assert_eq!(t.b.list.len(), 1);
    let one = t.body_at(v(-10, -10, 0)).id();
    assert_eq!(t.body_at(v(20, -10, 0)).id(), one);
    let (ta, tb) = (t.top(-10, 0, -24, 0), t.top(20, 0, -24, 0));
    assert_eq!(ta, tb);
    assert_eq!(t.mass(), m0);
    // Drain below the sill: two bodies again, both at the sill.
    let all = t.b.get(one).map(|b| b.volume()).unwrap_or(0);
    let above = all - (32 * 10 + 32 * 18) * 16 * F;
    t.pour(v(-10, -10, 0), -(above + 3 * 16 * F));
    for _ in 0..4 {
        t.tick();
    }
    assert_eq!(
        t.b.list.len(),
        2,
        "{:?}",
        t.b.list.keys().collect::<Vec<_>>()
    );
    assert_ne!(
        t.body_at(v(-10, -10, 0)).id(),
        t.body_at(v(20, -10, 0)).id()
    );
    assert_eq!(t.mass(), m0);
}

#[test]
fn a_merge_keeps_its_parts_only_inside_the_layer_under_its_sill() {
    // Kept at the sill and inside the layer under it; a whole layer under
    // it (a lake draining past the sill it merged at) they are not, and
    // nothing is kept without a merge.
    let f = FILL as i64;
    let mut b = Body::new(1, Vec::new(), 0);
    let sill = 40 * f;
    assert!(!b.keeps_parts(), "no merge");
    b.parts_until = sill;
    for (level, keeps) in [
        (sill + 1, false),
        (sill, true),
        (sill - f + 1, true),
        (sill - f, false),
        (sill - 5 * f, false),
    ] {
        b.level = level;
        assert_eq!(b.keeps_parts(), keeps, "level {level} under sill {sill}");
    }
}

/// A tank (x -40..-8, water to `level`) and a primed 2 x 2 tube from an
/// intake low in its wall (y -36..-34) up over a crest (y -2..0) and
/// down to an outlet at y -60 (open when `open`).
fn siphon(level: i32, open: bool) -> Vec<(IVec3, IVec3, u8)> {
    let mut boxes = vec![
        (v(-40, -40, -8), v(-8, 0, 8), AIR),
        (v(-40, -40, -8), v(-8, level, 8), water()),
        // Intake, up leg, crest, down leg.
        (v(-8, -36, -1), v(-4, -34, 1), water()),
        (v(-6, -36, -1), v(-4, -1, 1), water()),
        (v(-6, -3, -1), v(6, -1, 1), water()),
        (v(4, -60, -1), v(6, -1, 1), water()),
    ];
    if open {
        boxes.push((v(6, -60, -1), v(20, -50, 1), AIR));
    }
    boxes
}

#[test]
fn a_siphon_runs_through_its_outlet_and_breaks_at_its_intake() {
    let mut t = T::new(&siphon(-10, true));
    let m0 = t.mass();
    t.tick();
    let tank = t.body_at(v(-20, -20, 0)).id();
    // The tube is part of the tank's body and held full; its open end is
    // an outlet far under the level, so the siphon runs.
    assert_eq!(t.body_at(v(5, -40, 0)).id(), tank);
    let b = t.b.get(tank).expect("tank");
    assert!(b.held_voxels() > 0);
    assert!(
        b.outlets().iter().any(|o| o.open.x == 6 && o.head > 40 * F),
        "{:?}",
        b.outlets()
    );
    assert!(super::orifice_flow(b.outlets()[0].head, 30) > 0);
    // Drain it (as the outlet would) a layer at a time: the tube stays
    // full until the tank falls to its intake, then leaves the tank.
    let layer = 32 * 16 * F;
    let mut broke = None;
    for i in 0..30 {
        t.pour(v(-20, -38, 0), -layer);
        t.tick();
        t.tick();
        assert_eq!(t.at(v(5, -40, 0)), water(), "the tube stays full");

        if t.b.owner(v(5, -40, 0)) != Some(tank) {
            broke = Some(i);
            break;
        }
    }
    let i = broke.expect("the siphon breaks");
    // The intake's top layer (-35) dried: the tank stops just under it.
    assert_eq!(i, 25);
    assert_eq!(t.top(-20, 0, -40, 0), Some(-36), "after {i} layers");
    assert_eq!(t.b.get(tank).map(|b| b.outlet_count()), Some(0));
    // The tube is a body of its own, still full (its outlets report).
    let tube = t.body_at(v(5, -40, 0));
    assert!(tube.outlet_count() > 0);
    assert_eq!(t.mass(), m0);
}

#[test]
fn a_puddle_bed_fills_and_dries() {
    let mut t = T::new(&[(v(-2, -1, -2), v(2, 0, 2), AIR)]);
    t.tick();
    assert!(t.b.list.is_empty());
    let id = t.b.bed(v(0, -1, 0));
    t.tick();
    assert_eq!(t.b.get(id).map(|b| b.voxels()), Some(0));
    let m0 = t.mass();
    assert!(t.b.add_fill(id, 10 * F + 3));
    t.ledger.commands -= 10 * F + 3;
    t.tick();
    let b = t.b.get(id).expect("the puddle");
    assert_eq!(b.voxels(), 16);
    assert_eq!(b.level(), -F + (10 * F + 3) / 16);
    assert_eq!(t.at(v(1, -1, 1)), water());
    assert_eq!(t.mass(), m0);
    assert!(t.b.add_fill(id, -(10 * F + 3)));
    t.ledger.commands += 10 * F + 3;
    t.tick();
    let b = t.b.get(id).expect("the bed stays");
    assert_eq!((b.voxels(), b.volume()), (0, 0));
    assert_eq!(t.at(v(1, -1, 1)), AIR);
    assert_eq!(t.mass(), m0);
}

#[test]
fn a_solid_placed_in_a_lake_displaces_its_water() {
    let mut t = T::new(&pit());
    t.tick();
    let m0 = t.mass();
    let vol = t.body_at(v(0, -5, 0)).volume();
    // 8 x 8 x 8 of stone on the bed: 512 voxels, half a layer of 1024.
    t.edit(v(-4, -12, -4), v(4, -4, 4), stone());
    t.tick();
    let b = t.body_at(v(10, -5, 10));
    assert_eq!(b.volume(), vol);
    assert_eq!(b.level(), -4 * F + 512 * F / (32 * 32));
    assert_eq!(t.top(10, 10, -12, 0), Some(-4));
    assert_eq!(t.ledger.total(), 0);
    assert_eq!(t.mass(), m0);
}

#[test]
fn a_solid_placed_in_a_full_basin_spills_what_it_displaces() {
    let mut t = T::new(&pair(-6, -6, -24));
    t.tick();
    let m0 = t.mass();
    t.edit(v(-24, -16, -4), v(-16, -8, 4), stone());
    for _ in 0..4 {
        t.tick();
    }
    assert_eq!(t.top(-10, 0, -24, 0), Some(-7));
    assert_eq!(t.spilled(), 8 * 8 * 8 * F);
    assert_eq!(t.mass(), m0);
}

/// A sealed chamber 16 x 16 x 8 inside the stone, water to `top`.
fn chamber(top: i32) -> Vec<(IVec3, IVec3, u8)> {
    vec![
        (v(-8, -24, -8), v(8, -16, 8), AIR),
        (v(-8, -24, -8), v(8, top, 8), water()),
    ]
}

#[test]
fn a_solid_placed_in_a_sealed_chamber_rises_then_removes_only_what_has_no_room() {
    // One layer of air under the roof: a stone of three layers' volume
    // raises the water to the roof and the other two layers are removed.
    let mut t = T::new(&chamber(-17));
    t.tick();
    let m0 = t.mass();
    let vol = t.body_at(v(0, -20, 0)).volume();
    t.edit(v(-8, -24, -8), v(8, -21, 8), stone());
    t.tick();
    let layer = 16 * 16 * F;
    let b = t.body_at(v(0, -20, 0));
    assert_eq!(b.cap(), Some(Cap::Sealed));
    assert_eq!(b.volume(), vol - 2 * layer);
    assert_eq!(t.ledger.displaced, 2 * layer);
    assert_eq!(t.at(v(0, -17, 0)), water(), "full to the roof");
    assert_eq!(t.at(v(0, -22, 0)), stone(), "the solid is placed");
    assert_eq!(t.mass(), m0);
    // Full: another stone removes exactly what it displaces.
    t.edit(v(-8, -21, -8), v(-4, -20, 8), stone());
    t.tick();
    assert_eq!(t.ledger.displaced, 2 * layer + 4 * 16 * F);
    assert_eq!(t.mass(), m0);
}

#[test]
fn water_a_command_digs_out_or_places_is_booked() {
    let mut t = T::new(&pit());
    t.tick();
    let m0 = t.mass();
    let vol = t.body_at(v(0, -5, 0)).volume();
    t.edit(v(-16, -6, -16), v(16, -4, 16), AIR);
    t.tick();
    assert_eq!(t.body_at(v(0, -7, 0)).volume(), vol - 2 * 32 * 32 * F);
    assert_eq!(t.ledger.commands, 2 * 32 * 32 * F);
    assert_eq!(t.mass(), m0);
    t.edit(v(-4, -6, -4), v(4, -2, 4), water());
    t.tick();
    let b = t.body_at(v(0, -7, 0));
    assert_eq!(b.volume(), vol - 2 * 32 * 32 * F + 4 * 64 * F);
    assert_eq!(t.mass(), m0);
}

#[test]
fn a_rising_level_fills_an_enclosed_pocket() {
    // A pocket in the pit's wall over the water, roofed at -1, reached by
    // a passage two voxels high: a rising level shuts the air in.
    let mut boxes = pit();
    boxes.push((v(16, -4, -2), v(17, -2, 2), AIR));
    boxes.push((v(17, -4, -2), v(21, -1, 2), AIR));
    let mut t = T::new(&boxes);
    t.tick();
    let m0 = t.mass();
    t.pour(v(0, -5, 0), 3 * 32 * 32 * F);
    t.tick();
    // The level passes the roof: no air stays trapped.
    assert_eq!(t.at(v(18, -2, 0)), water());
    assert_eq!(t.mass(), m0);
}

#[test]
fn water_at_the_frontier_is_a_sea() {
    // A trench to the window's edge.
    let mut t = T::new(&[
        (v(-128, -8, -4), v(0, 0, 4), AIR),
        (v(-128, -8, -4), v(0, -2, 4), water()),
    ]);
    let m0 = t.mass();
    t.tick();
    let b = t.body_at(v(-10, -4, 0));
    assert!(b.is_infinite());
    assert_eq!(b.level(), -2 * F);
    // It lists the unloaded chunks its water reaches (water joining it
    // finds it again only when they have all loaded).
    assert!(!b.frontier.is_empty());
    assert!(b.frontier.iter().all(|c| !crate::state::loaded(&t.w, *c)));
    assert!(
        b.frontier
            .windows(2)
            .all(|p| (p[0].z, p[0].y, p[0].x) < (p[1].z, p[1].y, p[1].x))
    );
    let sea = b.id();
    assert_eq!(t.mass(), m0);
    // Water placed on it joins it, water dug out is booked, a stone in it
    // goes to the sea's account; none of it re-floods the sea.
    t.edit(v(-20, -2, -2), v(-16, 0, 2), water());
    t.edit(v(-40, -4, -2), v(-36, -2, 2), AIR);
    t.edit(v(-60, -8, -2), v(-56, -4, 2), stone());
    t.tick();
    assert_eq!(t.b.refreshed, 0);
    assert_eq!(t.b.owner(v(-18, -1, 0)), Some(sea));
    assert_eq!(t.ledger.commands, 0);
    assert_eq!(t.ledger.sea, 64 * F);
    assert_eq!(t.mass(), m0);
}
