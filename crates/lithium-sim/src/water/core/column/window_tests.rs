//! A tile's window as bands: no band ever shrinks or grows past
//! `MAX_WINDOW`; a range too far from every band starts its own.

use super::{MAX_WINDOW, bands, grown_bottom};

#[test]
fn one_band_that_fits_is_the_hull() {
    assert_eq!(bands(vec![(0, 96)]), vec![(0, 96)]);
    assert_eq!(bands(vec![(0, 96), (48, 200)]), vec![(0, 200)]);
    assert_eq!(bands(vec![(-64, 0), (0, 960)]), vec![(-64, 960)]);
}

#[test]
fn a_range_too_far_below_starts_its_own_band() {
    // Water at 500 m moving, water placed 1,000 layers under it.
    let b = bands(vec![(7992, 8096), (-576, -544)]);
    assert_eq!(b, vec![(-576, -544), (7992, 8096)]);
    // A full band keeps all of itself; what it cannot hold goes over it.
    let b = bands(vec![(0, MAX_WINDOW), (1000, 1040)]);
    assert_eq!(b, vec![(0, MAX_WINDOW), (MAX_WINDOW, 1040)]);
}

#[test]
fn bands_cover_every_range_disjoint_and_bounded() {
    let want = vec![(0, 2100), (3000, 3008), (-40, 8), (2990, 3100)];
    let b = bands(want.clone());
    for w in b.windows(2) {
        assert!(w[0].1 <= w[1].0, "{b:?}");
    }
    for &(lo, hi) in &b {
        assert!(lo < hi && hi - lo <= MAX_WINDOW, "{b:?}");
    }
    for &(lo, hi) in &want {
        for y in (lo..hi).step_by(8) {
            assert!(b.iter().any(|&(y0, y1)| y0 <= y && y < y1), "{y} in {b:?}");
        }
    }
    // Normalised bands are their own bands.
    assert_eq!(bands(b.clone()), b);
}

/// Water moving in a pit on a pillar's top and in a cave 1,090 voxels
/// under it, past one band: a save mid-flow keeps every tile's bands, and the
/// straight and the loaded run go on alike (digest and world hash every
/// tick), the cave's water kept.
#[test]
fn a_save_across_two_bands_runs_as_the_straight_run() {
    use crate::water::core::tests::{T, stone, v, water};
    use glam::UVec3;
    use lithium_core::materials::AIR;
    let boxes = [
        (v(-40, 0, -20), v(-10, 480, 20), stone()),
        (v(-36, 472, -16), v(-14, 480, 16), AIR),
        (v(-40, -620, -20), v(40, -610, 20), AIR),
    ];
    let cave = (v(-40, -620, -20), v(40, -610, 20));
    let run = |load: bool| {
        let mut t = T::sized(UVec3::new(2, 20, 2), &boxes, 2, glam::IVec3::ZERO);
        t.tick();
        t.edit(v(-34, 472, -14), v(-16, 478, 14), water());
        t.edit(v(-36, -620, -16), v(-14, -614, 16), water());
        let placed = t.wet_in(cave.0, cave.1);
        for _ in 0..6 {
            t.tick();
        }
        assert!(t.core.columns.most_bands() >= 2);
        assert!(t.core.column_fill() > 0);
        let bands = t.core.columns.tile_bands();
        t.save(load);
        assert_eq!(t.core.columns.tile_bands(), bands);
        let mut out = Vec::new();
        for _ in 0..200 {
            t.tick();
            out.push((t.core.digest(), t.w.state_hash()));
        }
        let left = t.wet_in(cave.0, cave.1);
        assert!(2 * left > placed, "the cave's water: {left} of {placed}");
        out
    };
    let straight = run(false);
    let loaded = run(true);
    let first = straight.iter().zip(&loaded).position(|(a, b)| a != b);
    assert_eq!(first, None, "the loaded run differs");
}

#[test]
fn a_band_grows_down_by_half_its_height_within_the_limit() {
    // Whole bricks, at least one, half the band at once.
    assert_eq!(grown_bottom(928, 1128), 928 - 96);
    assert_eq!(grown_bottom(0, 8), -8);
    assert_eq!(grown_bottom(0, 20), -8);
    // As far as MAX_WINDOW allows, and a brick at least (the band's own
    // clamp keeps it within the limit).
    assert_eq!(grown_bottom(-200, 700), 700 - MAX_WINDOW);
    assert_eq!(grown_bottom(0, MAX_WINDOW - 8), -8);
    assert_eq!(grown_bottom(8, MAX_WINDOW), 0);
}
