//! Aggregation (verification): a leaf block gives one emitter in its
//! quadrant with energy falling with distance; two clusters give two; a
//! moving listener moves the emitters smoothly without identity swaps;
//! edits patch the map.

mod common;

use common::*;
use glam::{IVec3, UVec3, Vec3};
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_core::{
    materials::AIR,
    testutil::mat::{LEAVES, STONE},
};

const GROUND_Y: i32 = 16;

/// A stone floor at y < 1 m, a 2 m block of leaves centred at each of
/// `blocks` (metres, 3 m up).
fn world(blocks: &[Vec3]) -> World {
    let mut w = empty_world(UVec3::new(10, 4, 10), IVec3::new(0, 0, 0));
    let boxes: Vec<(IVec3, IVec3)> = blocks
        .iter()
        .map(|b| (vox(*b - Vec3::ONE), vox(*b + Vec3::ONE)))
        .collect();
    paint(&mut w, |v| {
        if v.y < GROUND_Y {
            STONE
        } else if boxes
            .iter()
            .any(|(lo, hi)| v.cmpge(*lo).all() && v.cmplt(*hi).all())
        {
            LEAVES
        } else {
            AIR
        }
    });
    w
}

const EYE: Vec3 = Vec3::new(0.0, 2.7, 0.0);

#[test]
fn a_leaf_block_is_one_emitter_in_its_quadrant() {
    // North-east: +x, -z.
    let at = |d: f32| EYE + Vec3::new(d, 1.5, -d) * std::f32::consts::FRAC_1_SQRT_2;
    let mut w = world(&[at(10.0)]);
    let mut e = engine(&mut w);
    frame(&mut e, &mut w, EYE, 0.0);
    let ne = energy(&e, "leaves.ne");
    assert!(ne > 0.0, "the north-east emitter is silent");
    for q in ["nw", "sw", "se"] {
        let other = energy(&e, &format!("leaves.{q}"));
        assert!(other < ne * 0.02, "leaves.{q} has {other} of {ne}");
    }
    let p = position(&e, "leaves.ne");
    assert!(
        p.distance(at(10.0)) < 0.5,
        "emitter at {p}, block at {}",
        at(10.0)
    );
    // Farther away: less energy.
    let mut far = world(&[at(20.0)]);
    let mut e2 = engine(&mut far);
    frame(&mut e2, &mut far, EYE, 0.0);
    let ne_far = energy(&e2, "leaves.ne");
    assert!(ne_far < ne * 0.5, "{ne_far} at 20 m vs {ne} at 10 m");
}

#[test]
fn two_clusters_are_two_emitters() {
    let a = EYE + Vec3::new(8.0, 1.5, -8.0);
    let b = EYE + Vec3::new(-8.0, 1.5, 8.0);
    let mut w = world(&[a, b]);
    let mut e = engine(&mut w);
    frame(&mut e, &mut w, EYE, 0.0);
    let (ne, sw) = (energy(&e, "leaves.ne"), energy(&e, "leaves.sw"));
    assert!(ne > 0.0 && sw > 0.0);
    assert!(
        (ne / sw - 1.0).abs() < 0.05,
        "symmetric clusters: {ne} vs {sw}"
    );
    assert!(position(&e, "leaves.ne").distance(a) < 0.5);
    assert!(position(&e, "leaves.sw").distance(b) < 0.5);
}

#[test]
fn a_moving_listener_moves_emitters_smoothly() {
    let a = Vec3::new(6.0, 4.0, -6.0);
    let b = Vec3::new(-6.0, 4.0, 6.0);
    let mut w = world(&[a, b]);
    let mut e = engine(&mut w);
    let names = ["leaves.ne", "leaves.nw", "leaves.sw", "leaves.se"];
    let mut last: Vec<(Vec3, f32)> = Vec::new();
    // Walk 16 m through both quadrant boundaries in 10 cm steps.
    for i in 0..160 {
        let p = Vec3::new(-8.0 + i as f32 * 0.1, 2.7, -8.0 + i as f32 * 0.1);
        frame(&mut e, &mut w, p, i as f64 / 60.0);
        let now: Vec<(Vec3, f32)> = names
            .iter()
            .map(|n| (position(&e, n), energy(&e, n)))
            .collect();
        if !last.is_empty() {
            for (k, n) in names.iter().enumerate() {
                // An emitter that was silent appears where its sound is;
                // one that was sounding glides.
                if now[k].1 > 0.0 && last[k].1 > 0.0 {
                    let step = now[k].0.distance(last[k].0);
                    assert!(step < 0.5, "{n} jumped {step} m at step {i}");
                }
            }
        }
        last = now;
    }
}

#[test]
fn edits_patch_the_map() {
    let at = EYE + Vec3::new(7.0, 1.5, -7.0);
    let mut w = world(&[at]);
    let mut e = engine(&mut w);
    frame(&mut e, &mut w, EYE, 0.0);
    assert!(energy(&e, "leaves.ne") > 0.0);
    let cut = Edit::Box {
        min: (at - Vec3::splat(1.1)).as_dvec3(),
        max: (at + Vec3::splat(1.1)).as_dvec3(),
        material: AIR,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&cut)))
        .expect("cut");
    frame(&mut e, &mut w, EYE, 0.1);
    assert_eq!(energy(&e, "leaves.ne"), 0.0, "removed leaves still sound");
    // Placing them back brings the sound back.
    let place = Edit::Box {
        min: (at - Vec3::ONE).as_dvec3(),
        max: (at + Vec3::ONE).as_dvec3(),
        material: LEAVES,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&place)))
        .expect("place");
    frame(&mut e, &mut w, EYE, 0.2);
    assert!(energy(&e, "leaves.ne") > 0.0);
}

#[test]
fn many_edits_in_one_frame_patch_the_map_as_a_fresh_count() {
    let mut w = world(&[
        EYE + Vec3::new(7.0, 1.5, -7.0),
        EYE + Vec3::new(-6.0, 1.5, 5.0),
    ]);
    let mut e = engine(&mut w);
    frame(&mut e, &mut w, EYE, 0.0);
    // Overlapping boxes from the ground up, so bricks are written more
    // than once and over bricks written in the same frame.
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n) as f32
    };
    for _ in 0..60 {
        let c = EYE + Vec3::new(next(160) / 10.0 - 8.0, 0.0, next(160) / 10.0 - 8.0);
        let c = Vec3::new(c.x, 0.5 + next(35) / 10.0, c.z);
        let h = Vec3::splat(0.1 + next(50) / 100.0);
        let material = [AIR, LEAVES, STONE][next(3) as usize];
        let edit = Edit::Box {
            min: (c - h).as_dvec3(),
            max: (c + h).as_dvec3(),
            material,
        };
        w.issue(CommandKind::Edit(FixedEdit::from_edit(&edit)))
            .expect("edit");
    }
    frame(&mut e, &mut w, EYE, 0.1);
    assert!(e.map().stats.patched > 100, "{:?}", e.map().stats);
    let mut fresh = engine(&mut w);
    frame(&mut fresh, &mut w, EYE, 0.1);
    assert_eq!(e.map().chunk_map(), fresh.map().chunk_map());
}
