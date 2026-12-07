//! Digging tools ([`BrokenAs::Particles`], `destruction.md` "Tools"):
//! what they break is removed and sampled for chips, never made into
//! debris; what they only cut loose still falls; the event is as
//! deterministic and as undoable as a chunks tool's.

use glam::{IVec3, Vec3};

use super::debris::DebrisKind;
use super::tests::{empty_world, paint, random_command, random_world};
use super::*;
use crate::EditHistory;
use crate::testutil::Rng;
use crate::testutil::mat::*;

/// Stone below y = 0.
fn stone_ground() -> crate::World {
    let mut w = empty_world();
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |_| STONE,
    );
    w
}

fn pickaxe() -> ToolPreset {
    crate::testutil::tools::pickaxe()
}

#[test]
fn the_digging_tools_break_into_particles() {
    for t in crate::testutil::tools::dig().iter() {
        assert_eq!(t.broken, BrokenAs::Particles, "{}", t.name);
    }
    assert_eq!(
        crate::testutil::tools::blast().params().broken,
        BrokenAs::Chunks
    );
}

#[test]
fn a_dig_removes_what_it_breaks_without_debris() {
    // A hard pick into stone: as chunks it throws brittle rubble, as
    // particles the same voxels go and no object is made.
    let mut w = stone_ground();
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let dig = pickaxe()
        .command(IVec3::new(0, -1, 0), Vec3::NEG_Y, 3.0, 9)
        .with_serial(serial);
    let mut chunky = dig;
    chunky.tool.broken = BrokenAs::Chunks;
    let a = w.plan_destroy(&dig).unwrap();
    let b = w.plan_destroy(&chunky).unwrap();
    assert!(a.report.broken > 100, "{:?}", a.report);
    assert!(b.report.chunks > 0, "the chunk path makes chunks here");
    // The same voxels change either way: the chunks were broken voxels.
    assert_eq!(a.writes, b.writes);
    assert_eq!(a.wear, b.wear);
    assert_eq!(a.remnants, b.remnants);
    assert_eq!(a.report.chunks, 0);
    assert!(a.debris.iter().all(|p| p.kind != DebrisKind::Chunk));
    assert!(b.chips.is_empty(), "a chunks tool samples no chips");
    // The chips are a sample of the broken voxels, ascending, base
    // materials.
    assert!(!a.chips.is_empty() && a.chips.len() <= MAX_PLAN_CHIPS);
    assert!(
        a.chips
            .windows(2)
            .all(|p| (p[0].0.z, p[0].0.y, p[0].0.x) < (p[1].0.z, p[1].0.y, p[1].0.x))
    );
    for &(v, m) in &a.chips {
        assert_eq!(w.get_voxel(0, v), STONE, "chip {v} was solid");
        assert_eq!(m, STONE);
    }
    let before = w.state_hash();
    let objects = w.objects.len();
    let mut h = EditHistory::default();
    let report = h.destroy(&mut w, a.clone()).unwrap();
    assert_eq!(report.broken, a.report.broken);
    assert_eq!(w.objects.len(), objects, "no debris objects");
    for &(v, _) in &a.chips {
        assert_eq!(w.get_voxel(0, v), 0, "chip {v} is gone from the world");
    }
    // One click, one undo step.
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(w.state_hash(), before);
    assert!(!h.undo(&mut w).unwrap());
}

#[test]
fn cracks_still_come_before_breaks() {
    // A plain pickaxe hit on stone cracks and breaks nothing: no chips;
    // the second hit breaks and chips.
    let mut w = stone_ground();
    let p = pickaxe();
    let cmd = p.command(IVec3::new(0, -1, 0), Vec3::NEG_Y, p.force, 4);
    let mut h = EditHistory::default();
    let first = w.plan_destroy(&cmd).unwrap();
    assert_eq!(first.report.broken, 0);
    assert!(first.report.damaged > 0);
    assert!(first.chips.is_empty());
    h.destroy(&mut w, first).unwrap();
    let second = w.plan_destroy(&cmd).unwrap();
    assert!(second.report.broken > 0);
    assert!(!second.chips.is_empty());
    // Cracked stone chips as stone.
    assert!(second.chips.iter().all(|&(_, m)| m == STONE));
}

#[test]
fn what_a_dig_cuts_loose_still_falls() {
    // A stone slab on a thin dirt post: a pick through the post breaks
    // the post's voxels into chips and the slab, cut loose but unbroken,
    // falls as an object.
    let mut w = stone_ground();
    paint(&mut w, IVec3::new(0, 0, 0), IVec3::new(2, 16, 2), |_| DIRT);
    paint(&mut w, IVec3::new(-5, 16, -5), IVec3::new(7, 20, 7), |_| {
        STONE
    });
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let p = pickaxe();
    let cmd = p
        .command(IVec3::new(0, 4, 0), Vec3::Z, p.force, 3)
        .with_serial(serial);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert!(plan.report.floating > 0, "{:?}", plan.report);
    let slab = plan
        .debris
        .iter()
        .find(|p| p.voxels.iter().any(|&(v, _)| v == IVec3::new(0, 18, 0)))
        .expect("the slab is a debris object");
    assert_eq!(slab.kind, DebrisKind::Floating);
    assert!(slab.voxels.len() >= 12 * 12 * 4);
    assert!(plan.debris.iter().all(|p| p.kind != DebrisKind::Chunk));
    assert!(!plan.chips.is_empty());
    let objects = w.objects.len();
    EditHistory::default().destroy(&mut w, plan).unwrap();
    assert!(w.objects.len() > objects, "the slab became an object");
    assert_eq!(w.get_voxel(0, IVec3::new(0, 18, 0)), 0);
}

#[test]
fn chips_are_a_pure_function_of_the_job() {
    // Random digs: the same plan (chips too) from fresh and warm scratch,
    // and the chips only ever name voxels the fill broke (the settle may
    // slide sand into their place afterwards).
    for seed in 1..=4u64 {
        let w = random_world(seed, 24);
        let mut rng = Rng(seed * 7 + 1);
        for _ in 0..4 {
            let mut cmd = random_command(&w, &mut rng, 2.0);
            cmd.tool.broken = BrokenAs::Particles;
            let job = w.destroy_job(&cmd).unwrap();
            let mut warm = DestroyScratch::default();
            let _ = job.run(&mut warm);
            let a = job.run(&mut warm);
            let b = job.run(&mut DestroyScratch::default());
            assert_eq!(a.chips, b.chips);
            assert_eq!(a.writes, b.writes);
            assert_eq!(a.chips.is_empty(), a.report.broken == 0);
            for &(v, _) in &a.chips {
                let gb = v >> 3;
                let (_, mask) = a
                    .removed
                    .iter()
                    .find(|(b, _)| *b == gb)
                    .expect("a chip's brick broke");
                let i = crate::consts::brick_index_v((v & 7).as_uvec3());
                assert!(mask[i >> 6] >> (i & 63) & 1 == 1, "chip {v} broke");
            }
        }
    }
}
