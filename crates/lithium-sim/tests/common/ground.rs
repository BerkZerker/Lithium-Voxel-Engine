//! A stone ground under air, the built-in simulation over it, and a load
//! of a save made on it (the foliage and delta tests).

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::AIR;
use lithium_core::testutil::mat::*;
use lithium_core::{Anchor, World};
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

use super::save::identity;
use super::{empty_world, meadow_generator, paint};

/// Top of the stone ground.
pub const GROUND: i32 = -100;

/// Stone ground under air, 6 x 6 x 6 chunks around the origin.
pub fn ground() -> World {
    let mut w = empty_world(UVec3::new(6, 6, 6));
    paint(&mut w, |v| if v.y <= GROUND { STONE } else { AIR });
    w
}

/// The built-in simulation on `threads` workers, anchored just above the
/// ground.
pub fn ground_sim(w: &mut World, threads: usize) -> Simulation {
    let config = SimConfig::default();
    let growth = TerrainGrowth::new(Arc::new(meadow_generator(config.seed)));
    let mut s = super::builtin_sim(config, w, Arc::new(growth), threads).expect("simulation");
    s.set_anchors(&[Anchor::new(DVec3::new(0.0, -6.0, 0.0), 48.0)]);
    s
}

/// Load `path` into a fresh stone-ground world and simulation.
pub fn load(path: &std::path::Path) -> (World, Simulation) {
    let mut w = empty_world(UVec3::new(6, 6, 6));
    let mut s = ground_sim(&mut w, 2);
    let mut save = w.read_save(path).expect("read");
    save.check_identity(&identity()).expect("identity");
    save.map_rules(&s.rule_table()).expect("rules");
    let hash = save.sim().expect("a simulation").hash;
    let water = save.sim().expect("a simulation").water.clone();
    w.apply_save(save).expect("apply");
    // Stored chunks back from the edited store, the rest painted.
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    let mut b = lithium_gen::ChunkBuilder::new();
    for c in coords {
        if let Some(r) = w.restore_stored(0, c) {
            r.expect("restore");
            continue;
        }
        b.clear();
        if c.y * 64 <= GROUND {
            for z in 0..64 {
                for y in 0..64 {
                    for x in 0..64 {
                        if c.y * 64 + y as i32 <= GROUND {
                            b.set(x, y, z, STONE);
                        }
                    }
                }
            }
        }
        w.insert_packed(0, c, &b.pack()).expect("insert");
    }
    s.reset(&mut w, hash);
    s.load_water(&mut w, &water);
    (w, s)
}
