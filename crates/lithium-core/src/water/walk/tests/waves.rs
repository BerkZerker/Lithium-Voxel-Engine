//! The pick on still water under the sea's waves.

use super::*;
use crate::sea::{SeaParams, in_liquid, waves_over};

/// Water under y 0 (stone from y -64 down), air over it.
fn sea_world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = match c.y {
            y if y < -1 => PackedChunk::uniform(STONE),
            -1 => PackedChunk::uniform(WATER),
            _ => PackedChunk::empty(),
        };
        w.insert_packed(0, c, &p).expect("insert");
    }
    w
}

#[test]
fn the_pick_meets_still_water_at_its_waves() {
    let mut w = sea_world();
    let none = MovingWater::default();
    let down = ray(Vec3::new(20.0, 40.0, 30.0), Vec3::NEG_Y);
    // A flat sea: the world's own hit, at the water at rest.
    let flat = w
        .raycast_drawn(down, 64.0, &[], None, &none)
        .expect("the sea");
    assert_eq!(Some(flat), w.raycast_shown(down, 64.0, &[], None));
    assert!((flat.t * VPM - 40.0).abs() < 1e-3);
    w.waves.prepare_for(
        &SeaParams {
            height_m: 0.5,
            swell: 0.8,
            ..SeaParams::default()
        },
        300,
    );
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for i in 0..60 {
        let from = Vec3::new(-60.0 + i as f32 * 2.0, 20.0, 40.0 - i as f32 * 1.3);
        for dir in [
            Vec3::NEG_Y,
            Vec3::new(0.6, -1.0, 0.2),
            Vec3::new(-1.0, -0.5, 0.7),
        ] {
            let r = ray(from, dir);
            let h = w.raycast_drawn(r, 64.0, &[], None, &none).expect("the sea");
            let p = r.at_world(h.t);
            let (s, _) = waves_over(&w, p, 8).expect("waves");
            let off = p.y as f32 * VPM - s.y;
            assert!(off.abs() < 0.25, "{dir}: {off} voxels off the surface");
            assert_eq!((h.material, h.normal), (WATER, IVec3::Y));
            lo = lo.min(s.y);
            hi = hi.max(s.y);
            // Just over the hit is air, just under it water.
            assert!(!in_liquid(&w, p + glam::DVec3::Y * 0.03));
            assert!(in_liquid(&w, p - glam::DVec3::Y * 0.03));
        }
    }
    assert!(hi - lo > 4.0, "the sea stands {lo} to {hi}");
}
