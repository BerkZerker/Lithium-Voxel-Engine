//! Hits tools (`destruction.md` "Hits to break"): a voxel breaks on the
//! hit that brings its wear to its toughness, two tools of one force but
//! different power break the same volume, the wrong tool takes more hits
//! on a smaller area, and wear fades a stage at a time, through the
//! command path, the stale check and the state hash.

use glam::{IVec3, Vec3};

use super::tests::{empty_world, paint};
use super::*;
use crate::EditHistory;
use crate::testutil::mat::*;

/// Stone below y = 0 (toughness 48: four hits of power 12), dirt from
/// x = 32 on (toughness 24).
fn ground() -> crate::World {
    let mut w = empty_world();
    w.materials.set_toughness(STONE, 48);
    w.materials.set_toughness(DIRT, 24);
    w.materials.set_toughness(WOOD, 36);
    paint(
        &mut w,
        IVec3::new(-64, -64, -64),
        IVec3::new(64, 0, 64),
        |v| if v.x >= 32 { DIRT } else { STONE },
    );
    w
}

/// A pickaxe of `power` at `force`, its wear healing a stage a second.
fn pick(power: u8, force: f32) -> ToolPreset {
    let mut t = ToolPreset::new("pick", force, 2.0);
    t.power = power;
    t.heal_s = 1.0;
    t.strength[ToolClass::Wood.index()] = 0.5;
    t
}

/// Strike `tool` at `at` (straight down) with seed `seed` through the
/// history; the voxels it broke.
fn hit(w: &mut crate::World, h: &mut EditHistory, tool: &ToolPreset, at: IVec3, seed: u32) -> u32 {
    let cmd = tool.command(at, Vec3::NEG_Y, tool.force, seed);
    let plan = w.plan_destroy(&cmd).expect("loaded");
    h.destroy(w, plan).expect("applies").broken
}

/// The solid voxels of the box around the origin.
fn solid(w: &crate::World) -> Vec<IVec3> {
    let mut out = Vec::new();
    for z in -16..16 {
        for y in -16..0 {
            for x in -16..16 {
                let v = IVec3::new(x, y, z);
                if w.get_voxel(0, v) != 0 {
                    out.push(v);
                }
            }
        }
    }
    out
}

#[test]
fn stone_breaks_on_the_hit_that_reaches_its_toughness() {
    let at = IVec3::new(0, -1, 0);
    for (power, hits) in [(12u8, 4u32), (16, 3), (24, 2), (48, 1)] {
        let mut w = ground();
        let mut h = EditHistory::default();
        let tool = pick(power, 0.35);
        for k in 1..hits {
            assert_eq!(
                hit(&mut w, &mut h, &tool, at, 7),
                0,
                "power {power}: hit {k}"
            );
            assert!(w.wear_of(at) > 0, "power {power}: hit {k} wore the face");
            assert_eq!(w.get_voxel(0, at), STONE, "wear keeps the material");
        }
        let broken = hit(&mut w, &mut h, &tool, at, 7);
        assert!(broken > 30, "power {power}: hit {hits} broke {broken}");
        assert_eq!(w.get_voxel(0, at), 0);
        assert_eq!(w.wear_of(at), 0, "a broken voxel keeps no wear");
    }
}

#[test]
fn two_powers_of_one_force_break_the_same_volume() {
    let at = IVec3::new(0, -1, 0);
    let mut sets = Vec::new();
    for (power, hits) in [(12u8, 4), (24, 2)] {
        let mut w = ground();
        let mut h = EditHistory::default();
        let tool = pick(power, 0.35);
        for _ in 0..hits {
            hit(&mut w, &mut h, &tool, at, 7);
        }
        sets.push(solid(&w));
    }
    assert_eq!(sets[0], sets[1]);
}

#[test]
fn a_swing_breaks_the_same_voxels_in_dirt_as_in_stone() {
    // One hit that just breaks either breaks the same volume: the
    // swing's reach, edge and noise do not depend on the
    // material (`HITS_NOISE`), only its hits do.
    let tool = pick(48, 0.35);
    let at = IVec3::new(0, -1, 0);
    let mut sets = Vec::new();
    for m in [STONE, DIRT] {
        let mut w = ground();
        w.materials.set_toughness(DIRT, 48);
        paint(
            &mut w,
            IVec3::new(-64, -64, -64),
            IVec3::new(64, 0, 64),
            |_| m,
        );
        // The plan's report: dirt's granular settle moves what is left.
        let cmd = tool.command(at, Vec3::NEG_Y, tool.force, 7);
        let r = w.plan_destroy(&cmd).unwrap().report;
        assert!(r.broken > 30, "{m}: {}", r.broken);
        sets.push((r.broken, r.damaged, r.pops));
    }
    assert_eq!(sets[0], sets[1]);
}

#[test]
fn the_wrong_tool_takes_more_hits_on_a_smaller_area() {
    // Stone (toughness 48): a strength of 1 takes 4 hits of 12, half the
    // strength 8 hits of 6, and covers less.
    let at = IVec3::new(0, -1, 0);
    let mut out = Vec::new();
    for strength in [1.0f32, 0.5] {
        let mut w = ground();
        let mut h = EditHistory::default();
        let mut tool = pick(12, 0.35);
        tool.strength[ToolClass::Stone.index()] = strength;
        let mut k = 0;
        let broken = loop {
            k += 1;
            let b = hit(&mut w, &mut h, &tool, at, 7);
            if b > 0 || k == 20 {
                break b;
            }
        };
        out.push((k, broken));
    }
    assert_eq!(out[0].0, 4, "{out:?}");
    assert_eq!(out[1].0, 8, "{out:?}");
    assert!(out[1].1 < out[0].1, "{out:?}");
}

#[test]
fn wear_fades_a_stage_at_a_time_and_a_new_hit_restarts_it() {
    let at = IVec3::new(0, -1, 0);
    let mut w = ground();
    let mut h = EditHistory::default();
    let tool = pick(12, 0.35);
    for _ in 0..3 {
        hit(&mut w, &mut h, &tool, at, 7);
    }
    assert_eq!(w.wear_of(at), 36);
    let hash = w.state_hash();
    let fade = tool.params().fade as u64;
    // Not yet due.
    let early = w.clock.step + fade * 9 / 10 - 1;
    assert_eq!(w.step_wear(early).faded, 0);
    // A stage down each fade (to the top of the second: 32, of the
    // first: 16), then gone; the voxel stays stone throughout.
    let mut due = w.clock.step + fade * 11 / 10;
    for left in [32, 16, 0] {
        w.step_wear(due);
        assert_eq!(w.wear_of(at), left);
        assert_eq!(w.get_voxel(0, at), STONE);
        assert_ne!(w.state_hash(), hash);
        due += fade * 11 / 10;
    }
    // Everything healed: the layer is empty.
    w.step_wear(due + 10 * fade);
    assert!(w.wear.is_empty(), "{} left", w.wear.len());
}

#[test]
fn a_plan_whose_wear_faded_is_recomputed() {
    let at = IVec3::new(0, -1, 0);
    let mut w = ground();
    let mut h = EditHistory::default();
    let tool = pick(12, 0.35);
    hit(&mut w, &mut h, &tool, at, 7);
    let cmd = tool.command(at, Vec3::NEG_Y, tool.force, 8);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert!(w.destroy_plan_current(&plan));
    w.step_wear(w.clock.step + 10 * tool.params().fade as u64);
    assert!(!w.destroy_plan_current(&plan), "a fade changes the region");
}

#[test]
fn painting_over_a_worn_voxel_drops_its_wear() {
    let at = IVec3::new(0, -1, 0);
    let mut w = ground();
    let mut h = EditHistory::default();
    let tool = pick(12, 0.35);
    hit(&mut w, &mut h, &tool, at, 7);
    assert!(w.wear_of(at) > 0);
    paint(&mut w, at, at + 1, |_| SAND);
    assert_eq!(w.wear_of(at), 0);
    paint(&mut w, at + IVec3::X, at + IVec3::X + 1, |_| 0);
    assert_eq!(w.wear_of(at + IVec3::X), 0);
}

#[test]
fn undo_takes_the_wear_back() {
    let at = IVec3::new(0, -1, 0);
    let mut w = ground();
    let mut h = EditHistory::default();
    let tool = pick(12, 0.35);
    hit(&mut w, &mut h, &tool, at, 7);
    assert!(w.wear_of(at) > 0);
    h.undo(&mut w).expect("undo");
    assert_eq!(w.wear_of(at), 0);
    assert_eq!(w.get_voxel(0, at), STONE);
}

#[test]
fn a_force_tool_wears_whole_stages() {
    let at = IVec3::new(0, -1, 0);
    let mut w = ground();
    let mut h = EditHistory::default();
    let tool = pick(0, 0.6);
    hit(&mut w, &mut h, &tool, at, 7);
    assert!(!w.wear.is_empty(), "the force wears what it does not break");
    for v in solid(&w) {
        let t = w.materials.physics(w.get_voxel(0, v)).toughness;
        let worn = w.wear_of(v);
        assert!(
            worn == 0 || (1..WEAR_STAGES).any(|s| worn == s * t / WEAR_STAGES),
            "{v}: wear {worn} of {t}"
        );
    }
}

#[test]
fn the_gpu_copy_shows_the_wear_share_and_clears_when_it_heals() {
    let at = IVec3::new(0, -1, 0);
    let mut w = ground();
    assert_eq!(w.wear_gpu_layer(), None, "nothing worn: no layer");
    let mut h = EditHistory::default();
    let tool = pick(12, 0.35);
    hit(&mut w, &mut h, &tool, at, 7);
    let layer = w.wear_gpu_layer().expect("registered on the first wear");
    assert_eq!(w.attribute(layer, at), Some(wear_share(12, 48)));
    hit(&mut w, &mut h, &tool, at, 7);
    assert_eq!(w.attribute(layer, at), Some(wear_share(24, 48)));
    let fade = tool.params().fade as u64;
    for k in 1..=WEAR_STAGES as u64 {
        w.step_wear(w.clock.step + 2 * k * fade);
    }
    assert!(w.wear.is_empty());
    assert_eq!(w.attribute(layer, at), Some(0), "healed: cleared");
}
