//! The fixed-point obligation (simulation-math §14): generated terrain
//! never changes under any rule.

mod common;

use glam::{IVec3, UVec3, Vec3};
use lithium_core::World;
use lithium_core::coords::world_to_chunk;
use lithium_gen::GeneratorPipeline;
use lithium_sim::rng::SimRng;
use lithium_sim::{Cause, ChangeSink, FixedPoint, MaterialSet, SimConfig, SimView};

use common::*;

const SEED: u64 = 3;

/// The generated window around the surface at `(x, z)` (metres), and its
/// centre chunk (the one whose neighbours are all loaded).
fn region(g: &GeneratorPipeline, x: f32, z: f32) -> (World, IVec3) {
    let y = g.height_at(x, z);
    let centre = world_to_chunk(Vec3::new(x, y, z), 0);
    (generated_world(g, UVec3::new(3, 3, 3), centre), centre)
}

/// Every material in chunk `c`.
fn materials_in(w: &World, c: IVec3) -> MaterialSet {
    let mut s = MaterialSet::EMPTY;
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                s.insert(w.get_voxel(0, c * 64 + IVec3::new(x, y, z)));
            }
        }
    }
    s
}

/// The places tested: the origin's meadow and forest edge, and the
/// highest point within 600 m (snow, rock).
fn places(g: &GeneratorPipeline) -> Vec<(f32, f32)> {
    let mut best = (f32::MIN, 0.0, 0.0);
    for i in -30..=30 {
        for j in -30..=30 {
            let (x, z) = (i as f32 * 20.0, j as f32 * 20.0);
            let h = g.height_at(x, z);
            if h > best.0 {
                best = (h, x, z);
            }
        }
    }
    vec![(0.0, 0.0), (best.1, best.2)]
}

/// No rule produces anything on a generated voxel even with every draw
/// passing, and no generated material is in a rule's foreign set.
#[test]
fn fixed_point_rules() {
    let g = lithium_gen::testutil::world_pipeline(SEED);
    let mut generated = MaterialSet::EMPTY;
    for (x, z) in places(&g) {
        let (mut w, c) = region(&g, x, z);
        let s = sim(&mut w, SimConfig::default(), 1);
        let found = materials_in(&w, c);
        generated = generated.union(&found);
        let view = SimView::new(&w, 100, 0x1234);
        let mut sink = ChangeSink::default();
        let rules: Vec<_> = s.state().rules().rules().cloned().collect();
        for rule in rules {
            if rule.fixed_point() == FixedPoint::Triggered {
                continue;
            }
            let triggers = rule.triggers();
            for z in 0..64 {
                for y in 0..64 {
                    for x in 0..64 {
                        let v = c * 64 + IVec3::new(x, y, z);
                        if !triggers.contains(w.get_voxel(0, v)) {
                            continue;
                        }
                        rule.tick(&view, v, Cause::Probe, SimRng::ZERO, &mut sink);
                        assert!(sink.is_empty(), "{} acted on generated {v}", rule.name());
                    }
                }
            }
        }
    }
    // The generator's own materials (scanned here and named by its
    // stages) are disjoint from every foreign set.
    let g_mats = {
        use lithium_core::testutil::mat::*;
        MaterialSet::of(&[
            STONE,
            DIRT,
            GRASS,
            SAND,
            WOOD,
            LEAVES,
            SNOW,
            FLOWER_RED,
            FLOWER_YELLOW,
            GRAVEL,
            GRASS_BLADE,
            DARK_LEAVES,
            GRASS_BLADE_LIGHT,
            DRY_GRASS,
            MUSHROOM,
            MUSHROOM_STEM,
            BARK,
            WATER,
        ])
    };
    let all = generated.union(&g_mats);
    let mut w = empty_world(UVec3::ONE);
    let s = sim(&mut w, SimConfig::default(), 1);
    for rule in s.state().rules().rules() {
        if let FixedPoint::NeedsForeign(f) = rule.fixed_point() {
            assert!(
                !f.intersects(&all),
                "{} needs a generated material",
                rule.name()
            );
        }
    }
}

/// A generated region with every brick forced awake (and never asleep)
/// for 10,000 ticks stays bit-identical: no voxel, no edited chunk, no
/// pending entry.
#[test]
fn generated_region_is_bit_identical_after_10000_ticks() {
    let g = lithium_gen::testutil::world_pipeline(SEED);
    for (x, z) in places(&g) {
        let (mut w, c) = region(&g, x, z);
        let before: Vec<u8> = (0..64 * 64 * 64)
            .map(|i| w.get_voxel(0, c * 64 + IVec3::new(i % 64, (i / 64) % 64, i / 4096)))
            .collect();
        let config = SimConfig {
            seed: SEED,
            never_sleep: true,
            ..Default::default()
        };
        let mut s = sim(&mut w, config, 8);
        let at = (c * 64 + 32).as_dvec3() / 16.0;
        s.set_anchors(&[lithium_core::Anchor::new(at, 48.0)]);
        let woke = s.wake_bricks(&mut w, c * 8, c * 8 + 8);
        assert_eq!(woke, 512);
        run(&mut w, &mut s, 10_000);
        assert_eq!(s.state().awake_bricks(), 512);
        assert_eq!(s.state().pending(), 0);
        assert_eq!(w.edited.live_count(), 0, "nothing was written");
        let after: Vec<u8> = (0..64 * 64 * 64)
            .map(|i| w.get_voxel(0, c * 64 + IVec3::new(i % 64, (i / 64) % 64, i / 4096)))
            .collect();
        assert!(before == after);
    }
}
