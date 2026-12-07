//! Debris through the world: objects from cut-loose pieces, undo and redo
//! with objects, nothing small left floating, throw.

use glam::{IVec3, Vec3};

use super::connect::ConnectScratch;
use super::mask::{self, Mask};
use super::props::PostTables;
use super::region::Region;
use super::tests::{empty_world, paint, random_command, random_world};
use super::work::Work;
use super::*;
use crate::EditHistory;
use crate::materials::*;
use crate::testutil::Rng;
use crate::testutil::mat::*;

fn tool(name: &str) -> ToolPreset {
    crate::testutil::tools::registry()
        .get(name)
        .unwrap()
        .clone()
}

/// Ground of dirt over stone (top voxel y = -1), a dirt pillar 2x2 from
/// y 0 to 8 and a stone cap 12x4x12 on it.
fn mushroom_world() -> World {
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |v| {
            if v.y > -12 { DIRT } else { STONE }
        },
    );
    paint(&mut w, IVec3::new(0, 0, 0), IVec3::new(2, 8, 2), |_| DIRT);
    paint(&mut w, IVec3::new(-5, 8, -5), IVec3::new(7, 12, 7), |_| {
        STONE
    });
    w
}

fn voxels(w: &World, lo: IVec3, hi: IVec3) -> Vec<u8> {
    let mut out = Vec::new();
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                out.push(w.get_voxel(0, IVec3::new(x, y, z)));
            }
        }
    }
    out
}

/// Every object as (serial, voxel count, position bits, velocity bits).
fn objects(w: &World) -> Vec<(u64, u32, [u64; 3], [u32; 3])> {
    let mut v: Vec<_> = w
        .objects
        .iter()
        .map(|(_, o)| {
            (
                o.serial,
                o.shape.voxel_count,
                o.state.position.to_array().map(f64::to_bits),
                o.state.velocity.to_array().map(f32::to_bits),
            )
        })
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn a_cut_loose_piece_becomes_an_object_and_undo_takes_it_back() {
    let mut w = mushroom_world();
    let (lo, hi) = (IVec3::new(-16, -16, -16), IVec3::new(16, 16, 16));
    let before = voxels(&w, lo, hi);
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let cmd = tool("pickaxe")
        .command(IVec3::new(0, 3, 0), Vec3::X, 1.0, 5)
        .with_serial(serial);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert_eq!(plan.report.floating, 1, "{:?}", plan.report);
    assert_eq!(plan.debris.len(), 1);
    let piece = plan.debris[0].clone();
    assert_eq!(piece.kind, DebrisKind::Floating);
    // The cap and the pillar above the cut, at rest (a pickaxe throws
    // nothing).
    assert!(piece.voxels.len() >= 12 * 4 * 12);
    assert_eq!(piece.velocity, IVec3::ZERO);
    let mut h = EditHistory::default();
    let report = h.destroy(&mut w, plan).unwrap();
    assert_eq!(report.objects, 1);
    let id = w.objects.find(serial).expect("the cap is an object");
    assert_eq!(
        w.objects.get(id).unwrap().shape.voxel_count as usize,
        piece.voxels.len()
    );
    // Its voxels left the world.
    assert_eq!(w.get_voxel(0, IVec3::new(0, 10, 0)), AIR);
    let after = voxels(&w, lo, hi);
    let after_objects = objects(&w);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(voxels(&w, lo, hi), before);
    assert!(w.objects.is_empty(), "undo deletes the debris");
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(voxels(&w, lo, hi), after);
    assert_eq!(objects(&w), after_objects, "redo recreates it as it was");
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(voxels(&w, lo, hi), before);
    assert!(w.objects.is_empty());
}

#[test]
fn without_serials_pieces_are_deleted_not_kept() {
    let mut w = mushroom_world();
    let cmd = tool("pickaxe").command(IVec3::new(0, 3, 0), Vec3::X, 1.0, 5);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert!(plan.debris.is_empty());
    assert!(plan.report.deleted >= 12 * 4 * 12);
    EditHistory::default().destroy(&mut w, plan).unwrap();
    assert!(w.objects.is_empty());
    assert_eq!(w.get_voxel(0, IVec3::new(0, 10, 0)), AIR);
}

#[test]
fn explosives_throw_chunks_outward() {
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |_| STONE,
    );
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let o = IVec3::new(0, -2, 0);
    let cmd = crate::testutil::tools::blast()
        .command(o, Vec3::NEG_Y, 4.0, 3)
        .with_serial(serial);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert!(plan.report.broken > 2000, "{:?}", plan.report.broken);
    assert!(!plan.debris.is_empty() && plan.debris.len() <= MAX_DEBRIS_OBJECTS);
    assert_eq!(plan.report.chunks as usize, plan.debris.len());
    for p in &plan.debris {
        assert_eq!(p.kind, DebrisKind::Chunk);
        assert!(p.voxels.len() as u32 >= ORPHAN_VOXELS);
        // Up, and away from the charge sideways (the ejecta cone never
        // throws down, `debris::throw_of`).
        let c = p
            .voxels
            .iter()
            .fold(IVec3::ZERO, |a, (v, _)| a + *v)
            .as_vec3()
            / p.voxels.len() as f32;
        let out = (c - o.as_vec3()).normalize_or_zero();
        let v = p.velocity.as_vec3();
        assert!(
            v.y > 0.0 && v.x * out.x + v.z * out.z >= 0.0,
            "{v} vs {out}"
        );
        assert!(p.velocity.as_vec3().length() / 4096.0 <= 20.0 + 1e-3);
        let lo = p.voxels.iter().fold(IVec3::MAX, |a, (v, _)| a.min(*v));
        let hi = p.voxels.iter().fold(IVec3::MIN, |a, (v, _)| a.max(*v));
        assert!((hi - lo).cmplt(IVec3::splat(64)).all());
        assert!(
            p.voxels.iter().all(|(_, m)| *m == STONE),
            "variants map to base"
        );
    }
    let n = plan.debris.len();
    EditHistory::default().destroy(&mut w, plan).unwrap();
    assert_eq!(w.objects.len(), n);
    let id = w.objects.find(serial).unwrap();
    assert!(w.objects.get(id).unwrap().state.velocity.length() > 0.5);
}

/// The removed sets of a plan as per-slot masks of a region.
fn removed_in(region: &Region, plan: &DestroyPlan) -> Vec<(usize, Mask)> {
    let mut out: Vec<(usize, Mask)> = plan
        .removed
        .iter()
        .filter_map(|(gb, m)| {
            let b = *gb - region.min_brick;
            (b.cmpge(IVec3::ZERO).all() && b.cmplt(region.dims).all())
                .then(|| (region.slot_of(b), *m))
        })
        .collect();
    out.sort_unstable_by_key(|e| e.0);
    out
}

#[test]
fn nothing_small_is_left_floating() {
    // I7: after an event, a search from its removed voxels finds no
    // floating piece (they became objects, deposits or air).
    let mut checked = 0;
    for seed in 0..6u64 {
        let mut w = random_world(40 + seed, 24);
        let mut rng = Rng(seed * 3 + 1);
        for _ in 0..3 {
            let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
            let cmd = random_command(&w, &mut rng, 3.0).with_serial(serial);
            let plan = w.plan_destroy(&cmd).unwrap();
            let floating = plan.report.floating;
            let (slo, shi) = cmd.search_box();
            let removed = plan.removed.clone();
            let check = DestroyPlan {
                removed,
                ..plan.clone()
            };
            let mut h = EditHistory::default();
            h.destroy(&mut w, plan).unwrap();
            let (flo, fhi) = cmd.brick_box();
            let region = Region::capture_around(&w, slo, shi, flo, fhi).unwrap();
            let mut work = Work::default();
            work.reset(&region);
            let t = PostTables::new(&w.materials);
            let mut c = ConnectScratch::default();
            c.run(&region, &work, &t, &removed_in(&region, &check));
            assert!(
                c.floating.is_empty(),
                "seed {seed}: {} left after {floating}",
                c.floating.len()
            );
            checked += floating;
        }
    }
    assert!(checked > 0, "the cases cut something loose");
    let _ = mask::NONE;
}
