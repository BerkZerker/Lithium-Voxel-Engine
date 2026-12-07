//! Anchors: the places that need simulation or detail
//! (networking-readiness constraint 13).
//!
//! The world keeps one window per level centred on one point, which a
//! server with several players cannot use. New APIs therefore take a list
//! of anchors instead of "the camera", so that a multi-anchor level 0
//! map would change their implementation, not their callers. The
//! streamer still takes the camera position (the one known exception);
//! recordings keep an anchor track so a replay streams in the terrain
//! the original run had around it.

use glam::{DVec3, IVec3};

use crate::coords::world_to_chunk;
use crate::refs::ChunkRef;
use crate::world::World;

/// A point that needs the world loaded and simulated within `radius`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    /// Centre, world metres.
    pub pos: DVec3,
    /// Radius in metres.
    pub radius: f32,
}

impl Anchor {
    /// An anchor at `pos` with `radius` metres.
    pub const fn new(pos: DVec3, radius: f32) -> Self {
        Self { pos, radius }
    }

    /// Whether `p` is within the anchor's radius.
    pub fn contains(&self, p: DVec3) -> bool {
        p.distance_squared(self.pos) <= (self.radius as f64) * (self.radius as f64)
    }
}

impl World {
    /// Whether every level 0 chunk within each anchor's radius is in the
    /// window and loaded: what commands near the anchors need before they
    /// can apply (a replay waits for it).
    pub fn level0_loaded_around(&self, anchors: &[Anchor]) -> bool {
        let level = &self.levels[0];
        anchors.iter().all(|a| {
            let r = DVec3::splat(a.radius as f64);
            let lo = world_to_chunk((a.pos - r).as_vec3(), 0);
            let hi = world_to_chunk((a.pos + r).as_vec3(), 0);
            (lo.z..=hi.z).all(|z| {
                (lo.y..=hi.y).all(|y| {
                    (lo.x..=hi.x).all(|x| {
                        let c = IVec3::new(x, y, z);
                        level.contains(c) && level.chunk_ref(c) != ChunkRef::UNLOADED
                    })
                })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PackedChunk;
    use crate::config::{LevelConfig, WorldConfig};
    use glam::UVec3;

    #[test]
    fn anchors_need_their_level0_chunks() {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        let a = [Anchor::new(DVec3::new(1.0, 1.0, 1.0), 3.0)];
        assert!(!w.level0_loaded_around(&a));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            w.insert_packed(0, c, &PackedChunk::empty()).unwrap();
        }
        assert!(w.level0_loaded_around(&a));
        assert!(!w.level0_loaded_around(&[Anchor::new(DVec3::splat(20.0), 1.0)]));
        assert!(a[0].contains(DVec3::new(3.0, 1.0, 2.0)));
    }
}
