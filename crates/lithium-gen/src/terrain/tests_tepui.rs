//! Tests of the tepuis: where they stand, their sheer walls and flat
//! tops, the top biome, and chunk borders.

use glam::{IVec3, Vec3};

use super::tepuis::TepuiSample;

/// The nearest tepui of seed 1's test world to the origin.
fn nearest(g: &crate::GeneratorPipeline) -> TepuiSample {
    g.terrain()
        .fields
        .tepuis_near(0.0, 0.0, 4000.0)
        .first()
        .copied()
        .expect("a tepui within 4 km of the origin")
}

#[test]
fn tepuis_stand_in_their_hosts_with_sheer_walls_and_flat_tops() {
    let g = crate::testutil::world_pipeline(1);
    let f = &g.terrain().fields;
    let table = g
        .terrain()
        .biomes
        .as_deref()
        .expect("the test world has biomes");
    let forest = table.index_of("forest").expect("forest") as u8;
    let near = f.tepuis_near(0.0, 0.0, 4000.0);
    assert!(near.len() >= 2, "{} tepuis within 4 km", near.len());
    for s in &near {
        let (cx, cz) = s.centre;
        // The site's biome is a host, and no crater reaches it.
        let c = table.climate(cx, cz, s.level, f.sea_level);
        assert_eq!(table.mix(&c).a, forest, "{s:?}");
        for i in 0..16 {
            let (dx, dz) = (i % 4, i / 4);
            let (x, z) = (
                cx + (dx as f32 - 1.5) * s.radius,
                cz + (dz as f32 - 1.5) * s.radius,
            );
            assert_eq!(f.scar_influence(x, z), 0.0, "{s:?} {x},{z}");
        }
        // A flat top at its height over the level (the micro relief
        // within a few metres).
        let top = g.height_at(cx, cz);
        assert!((top - s.level - s.height).abs() < 6.0, "top {top}, {s:?}");
        assert!(g.height_at(cx + 0.3 * s.radius, cz) > s.level + 0.8 * s.height);
        // Walking out along +x: a drop of over 10 m within 1 m (a sheer
        // wall), and nothing of the tepui left past its reach.
        let mut steepest = 0.0f32;
        let mut last = top;
        for i in 1..=(2.5 * s.radius) as i32 {
            let h = g.height_at(cx + i as f32, cz);
            steepest = steepest.max(last - h);
            last = h;
        }
        assert!(steepest > 10.0, "steepest drop {steepest} m a metre, {s:?}");
        let reach = f.tepuis.as_ref().expect("tepuis").p.reach();
        assert_eq!(f.tepui_influence(cx + reach + 1.0, cz), 0.0);
        // The top's biome.
        assert!(f.tepui_influence(cx, cz) > 0.99);
        let top_biome = table.index_of("cloudtop").expect("cloudtop") as u8;
        assert_eq!(table.at(f, cx, cz, top).a, top_biome);
    }
}

/// The wall's chunks agree with a box straddling their border (the tepui
/// is a pure function of its cell; its memoised level never changes a
/// voxel).
#[test]
fn a_tepui_wall_agrees_across_chunk_borders() {
    use lithium_core::coords::world_to_chunk;
    let g = crate::testutil::world_pipeline(1);
    let s = nearest(&g);
    // The wall on +x: the first metre where the ground falls under the
    // top's middle.
    let mid = s.level + 0.5 * s.height;
    let x = (0..(2.5 * s.radius) as i32)
        .map(|i| s.centre.0 + i as f32)
        .find(|&x| g.height_at(x, s.centre.1) < mid)
        .expect("a wall");
    let c = world_to_chunk(Vec3::new(x, mid, s.centre.1), 0);
    for (lo, axis) in [
        (c - IVec3::X, IVec3::X),
        (c - IVec3::Y, IVec3::Y),
        (c - IVec3::Z, IVec3::Z),
    ] {
        assert_eq!(
            super::tests::straddle_mismatches_at(&g, lo, axis, 32),
            0,
            "{c} axis {axis}"
        );
    }
}
