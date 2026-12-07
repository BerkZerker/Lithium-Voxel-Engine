//! Unit b: with cubic windows the level a point is read from depends only
//! on its distance from the camera, in every direction.

use glam::{DVec3, Vec3};

use crate::config::{DEFAULT_WINDOW, LevelConfig, WorldConfig};
use crate::refs::ChunkRef;
use crate::testutil::Rng;
use crate::world::World;

/// A world of the default cube windows centred on `cam`, every chunk
/// loaded (empty).
fn loaded_world(cam: DVec3) -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(LevelConfig::cubes(
        4,
        DEFAULT_WINDOW,
    )));
    let mut deltas = Vec::new();
    w.recenter_all(cam, &mut deltas);
    for l in &mut w.levels {
        l.table.fill(ChunkRef::EMPTY);
    }
    w
}

/// The level by distance alone: the first whose trace distance reaches
/// `t` (the coarsest traces to infinity).
fn by_distance(w: &World, t: f32) -> Option<usize> {
    w.levels.iter().position(|l| l.max_trace_distance >= t)
}

#[test]
fn cube_levels_depend_on_distance_only() {
    let mut rng = Rng(30);
    for _ in 0..8 {
        let cam = rng
            .vec3(
                Vec3::new(-450.0, -150.0, -450.0),
                Vec3::new(450.0, 150.0, 450.0),
            )
            .as_dvec3();
        let w = loaded_world(cam);
        let c = cam.as_vec3();
        for _ in 0..2000 {
            let d = rng.unit();
            // Inside the coarsest window's inscribed sphere.
            let t = rng.range(0.0, 480.0);
            if w.levels
                .iter()
                .any(|l| (l.max_trace_distance - t).abs() < 0.05)
            {
                continue;
            }
            assert_eq!(
                w.sample_level(c + d * t, t, 0),
                by_distance(&w, t),
                "camera {cam} dir {d} t {t}"
            );
        }
    }
}

/// The coarsest cube ends as far up and down as sideways (480-496 m).
#[test]
fn the_coarsest_cube_reaches_as_far_up_as_sideways() {
    let c = Vec3::new(1.0, 2.0, 3.0);
    let cube = loaded_world(c.as_dvec3());
    for d in [Vec3::X, Vec3::Y, Vec3::NEG_Y, Vec3::Z] {
        assert_eq!(cube.sample_level(c + d * 40.0, 40.0, 0), Some(0), "{d}");
        assert_eq!(cube.sample_level(c + d * 470.0, 470.0, 0), Some(3), "{d}");
    }
}
