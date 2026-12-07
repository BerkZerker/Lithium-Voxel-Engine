//! Phase: destruction reads stored grain. Plank floors split along the
//! grain their structure bytes store, crossing planks along their own
//! axes, debris splinters follow it, and wood without a byte keeps the
//! inferred axis (per voxel, in a brick that mixes both).

use glam::{IVec3, Vec3};

use super::DestroyCommand;
use super::debris::DebrisKind;
use super::grain::{GrainCache, VERTICAL, voxel_axis};
use super::region::Region;
use super::tables::FillTables;
use super::tests::{empty_world, outcome_sets, paint};
use crate::World;
use crate::attr::StructureByte;
use crate::testutil::mat::{PLANK, WOOD};

/// Grain byte of the x axis (`AXES[0]`).
const ALONG_X: u8 = 1;
/// Grain byte of the z axis (`AXES[2]`).
const ALONG_Z: u8 = 3;

/// Plank voxels `lo..hi` with grain byte `grain`: boards `width` voxels
/// wide across the grain, alternating piece colours `colours`, built.
fn planks(w: &mut World, lo: IVec3, hi: IVec3, grain: u8, colours: [u8; 2]) {
    paint(w, lo, hi, |_| PLANK);
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let across = if grain == ALONG_X { z } else { x };
                let colour = colours[across.div_euclid(4).rem_euclid(2) as usize];
                let byte = StructureByte::new(grain, colour, true).unwrap();
                w.set_structure(IVec3::new(x, y, z), byte).unwrap();
            }
        }
    }
}

fn explosive(origin: IVec3, force: f32) -> DestroyCommand {
    let tool = crate::testutil::tools::blast();
    tool.command(origin, Vec3::Y, force, 1)
}

/// The furthest broken voxel from `origin` along x and along z, among
/// broken voxels with `y` in `ys`.
fn reach(w: &World, cmd: &DestroyCommand, ys: std::ops::Range<i32>) -> (i32, i32) {
    let plan = w.plan_destroy(cmd).unwrap();
    let (broken, _) = outcome_sets(&plan);
    let o = cmd.origin;
    let inside = broken.iter().filter(|b| ys.contains(&b.1));
    let ext = |f: fn(&(i32, i32, i32)) -> i32, o: i32| {
        inside.clone().map(|b| (f(b) - o).abs()).max().unwrap_or(0)
    };
    (ext(|b| b.0, o.x), ext(|b| b.2, o.z))
}

#[test]
fn a_plank_floor_splits_along_its_stored_grain() {
    let (lo, hi) = (IVec3::new(-60, -2, -60), IVec3::new(60, 2, 60));
    for (grain, longer_x) in [(ALONG_X, true), (ALONG_Z, false)] {
        let mut w = empty_world();
        planks(&mut w, lo, hi, grain, [1, 2]);
        let (x, z) = reach(&w, &explosive(IVec3::ZERO, 2.5), -2..2);
        if longer_x {
            assert!(x > z + 3, "grain x: along {x} across {z}");
        } else {
            assert!(z > x + 3, "grain z: along {z} across {x}");
        }
    }
}

#[test]
fn crossing_planks_split_along_their_own_axes() {
    // Two layers laid at 90 degrees: the top along x, the bottom along z.
    // A charge in each layer reaches furthest along that layer's grain.
    let mut w = empty_world();
    planks(
        &mut w,
        IVec3::new(-60, 0, -60),
        IVec3::new(60, 4, 60),
        ALONG_X,
        [1, 2],
    );
    planks(
        &mut w,
        IVec3::new(-60, -4, -60),
        IVec3::new(60, 0, 60),
        ALONG_Z,
        [3, 4],
    );
    let (tx, tz) = reach(&w, &explosive(IVec3::new(0, 2, 0), 2.0), 0..4);
    let (bx, bz) = reach(&w, &explosive(IVec3::new(0, -2, 0), 2.0), -4..0);
    assert!(tx > tz + 2, "top layer: x {tx} z {tz}");
    assert!(bz > bx + 2, "bottom layer: x {bx} z {bz}");
}

#[test]
fn unstored_wood_keeps_the_inferred_axis() {
    // A long log along x: without bytes the inferred axis (x) leads; the
    // same log storing grain along z splits along z instead.
    let (lo, hi) = (IVec3::new(-100, -8, -8), IVec3::new(100, 8, 8));
    let mut w = empty_world();
    paint(&mut w, lo, hi, |_| PLANK);
    let cmd = explosive(IVec3::ZERO, 2.5);
    let (x, z) = reach(&w, &cmd, -8..8);
    assert!(x > z + 3, "inferred: along {x} across {z}");
    planks(&mut w, lo, hi, ALONG_Z, [1, 2]);
    let (x2, z2) = reach(&w, &cmd, -8..8);
    assert!(x2 + 3 < x && z2 >= z, "stored: x {x2} z {z2}");
}

#[test]
fn a_brick_mixing_stored_and_inferred_grain_works_per_voxel() {
    // A vertical trunk with a plank board storing x grain through the
    // same storage bricks: the board's voxels read x, the trunk's the
    // axis inferred from the trunk alone (the board stays out of it).
    let mut w = empty_world();
    paint(&mut w, IVec3::new(0, -40, 0), IVec3::new(6, 40, 6), |_| {
        WOOD
    });
    let mut bare = empty_world();
    paint(
        &mut bare,
        IVec3::new(0, -40, 0),
        IVec3::new(6, 40, 6),
        |_| WOOD,
    );
    planks(
        &mut w,
        IVec3::new(-30, 2, 6),
        IVec3::new(30, 4, 8),
        ALONG_X,
        [1, 2],
    );
    let (lo, hi) = (IVec3::new(-5, -5, -5), IVec3::new(4, 4, 4));
    let region = Region::capture(&w, lo, hi).unwrap();
    let plain = Region::capture(&bare, lo, hi).unwrap();
    let t = FillTables::new(&w.materials, &explosive(IVec3::ZERO, 1.0), lo * 8);
    let (mut a, mut b) = (GrainCache::default(), GrainCache::default());
    a.reset(region.slot_count());
    b.reset(plain.slot_count());
    // The storage brick holding trunk voxel (5, 2, 5) and board voxel
    // (5, 2, 6).
    let slot = region.slot_of(IVec3::new(0, 0, 0) - lo);
    let axis = a.axis(&region, slot, &t.grained);
    assert_eq!(axis, b.axis(&plain, slot, &t.grained));
    assert_eq!(axis, VERTICAL, "the trunk is vertical");
    let local = |v: IVec3| crate::consts::brick_index_v(((v - lo * 8) & 7).as_uvec3());
    assert_eq!(
        voxel_axis(&region, slot, local(IVec3::new(5, 2, 6)), axis),
        0
    );
    assert_eq!(
        voxel_axis(&region, slot, local(IVec3::new(5, 2, 5)), axis),
        VERTICAL
    );
}

#[test]
fn plank_splinters_follow_the_stored_grain() {
    // Brittle chunks of a plank block are longer along its stored grain.
    let mut out = Vec::new();
    for grain in [ALONG_X, ALONG_Z] {
        let mut w = empty_world();
        planks(
            &mut w,
            IVec3::new(-48, -48, -48),
            IVec3::new(48, 48, 48),
            grain,
            [1, 2],
        );
        let cmd = explosive(IVec3::ZERO, 4.0).with_serial(1);
        let plan = w.plan_destroy(&cmd).unwrap();
        let (mut ex, mut ez) = (0.0f32, 0.0f32);
        for p in plan.debris.iter().filter(|p| p.kind == DebrisKind::Chunk) {
            let lo = p.voxels.iter().fold(IVec3::MAX, |a, v| a.min(v.0));
            let hi = p.voxels.iter().fold(IVec3::MIN, |a, v| a.max(v.0));
            let e = (hi - lo + 1).as_vec3();
            ex += e.x;
            ez += e.z;
        }
        assert!(ex > 0.0, "grain {grain}: chunks were made");
        out.push(ex / ez);
    }
    assert!(out[0] > 1.2, "x grain: x/z {}", out[0]);
    assert!(out[1] < 1.0 / 1.2, "z grain: x/z {}", out[1]);
}
