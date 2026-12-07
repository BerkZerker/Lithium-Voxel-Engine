//! The engine far from the world origin: every position it keeps is in
//! metres from a lattice point near the listener
//! ([`lithium_audio::AudioFrame`]), so 1,000 km out it places the
//! emitters exactly as at the origin, and they do not jump when the
//! listener crosses into the next lattice cell.

mod common;

use common::*;
use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_audio::AudioEngine;
use lithium_core::World;
use lithium_core::coords::ANCHOR_LATTICE_VOXELS;
use lithium_core::{
    materials::AIR,
    testutil::mat::{LEAVES, STONE},
};

const GROUND_Y: i32 = 16;

/// A stone floor and two 2 m blocks of leaves at `a` and `b` (metres
/// from `shift`, a voxel), in a window around `shift`.
fn world(shift: IVec3, a: Vec3, b: Vec3) -> World {
    let mut w = empty_world(UVec3::new(10, 4, 10), shift / 64);
    let boxes: Vec<(IVec3, IVec3)> = [a, b]
        .iter()
        .map(|p| (vox(*p - Vec3::ONE), vox(*p + Vec3::ONE)))
        .collect();
    paint(&mut w, |g| {
        let v = g - shift;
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

/// Each emitter's position (world metres) and energy.
fn emitters(e: &AudioEngine) -> Vec<(DVec3, f32)> {
    let f = e.frame();
    e.aggregator()
        .emitters
        .iter()
        .map(|m| (f.to_world(m.position), m.energy))
        .collect()
}

/// Walk 16 m past two leaf blocks from `shift` (a voxel): per frame, the
/// emitters' positions in the engine's frame and their energies.
fn walk(shift: IVec3) -> Vec<Vec<(Vec3, f32)>> {
    let (a, b) = (Vec3::new(6.0, 4.0, -6.0), Vec3::new(-6.0, 4.0, 6.0));
    let mut w = world(shift, a, b);
    let mut e = engine(&mut w);
    let base = shift.as_dvec3() / 16.0;
    (0..160)
        .map(|i| {
            let p = Vec3::new(-8.0 + i as f32 * 0.1, 2.7, -8.0 + i as f32 * 0.1);
            frame_at(&mut e, &mut w, base + p.as_dvec3(), i as f64 / 60.0);
            e.aggregator()
                .emitters
                .iter()
                .map(|m| (m.position, m.energy))
                .collect()
        })
        .collect()
}

#[test]
fn a_thousand_km_out_the_emitters_are_placed_as_at_the_origin() {
    let near = walk(IVec3::ZERO);
    assert!(near.iter().flatten().any(|(_, en)| *en > 0.0), "silent");
    let l = ANCHOR_LATTICE_VOXELS;
    let far = walk(IVec3::new(977 * l, 0, -459 * l));
    for (i, (n, f)) in near.iter().zip(&far).enumerate() {
        assert!(
            n == f,
            "the emitters differ 1,000 km out at step {i}: {n:?} vs {f:?}"
        );
    }
}

#[test]
fn emitters_glide_across_a_lattice_cell_edge() {
    // The lattice cell edge at x = 512 m: the frame moves 1,024 m there.
    let shift = IVec3::new(512 * 16, 0, 0);
    let (a, b) = (Vec3::new(3.0, 4.0, -6.0), Vec3::new(-3.0, 4.0, 6.0));
    let mut w = world(shift, a, b);
    let mut e = engine(&mut w);
    let mut last: Option<Vec<(DVec3, f32)>> = None;
    let mut anchors = std::collections::BTreeSet::new();
    for i in 0..80 {
        let p = DVec3::new(508.0 + i as f64 * 0.1, 2.7, 0.0);
        frame_at(&mut e, &mut w, p, i as f64 / 60.0);
        anchors.insert(e.frame().anchor.x);
        let now = emitters(&e);
        if let Some(last) = &last {
            for (k, (n, l)) in now.iter().zip(last).enumerate() {
                if n.1 > 0.0 && l.1 > 0.0 {
                    let step = n.0.distance(l.0);
                    assert!(step < 0.5, "emitter {k} jumped {step} m at step {i}");
                }
            }
        }
        last = Some(now);
    }
    assert_eq!(anchors.len(), 2, "the walk crossed no lattice edge");
}
