//! The surface draws down to a fall's sheet at its lip (`heights/lips.rs`):
//! the lip's two corners at the sheet's top, the rest unchanged, only a
//! sheet pouring now, blended like any change, the same in any groups.

use glam::{DVec3, Vec3};

use super::{F, FIX, Heights, build, build_with, c, seen, sorted, span, stacked};
use crate::water::core::column::flow::SpanFlow;
use crate::water::core::flow::ArcFlow;

/// Gravity, voxels a second squared.
const G: f32 = 9.81 * 16.0;

/// A pool at rest 10 voxels deep over cells (0..4, 0..3) of tile (0, 0),
/// walled around.
fn pool() -> Vec<SpanFlow> {
    let mut spans = Vec::new();
    for cz in 0..3 {
        for cx in 0..4 {
            spans.push(span((0, 0), (cx, cz), 0, 16, 10 * F));
        }
    }
    sorted(spans)
}

/// A sheet 4 wide leaving the +x edge of cell (3, 1) (x 16, z 4..8) from
/// a sill at layer 6, 2 voxels thick there, its stretch from `start` s.
fn lip(start: f32) -> ArcFlow {
    ArcFlow {
        from: DVec3::new(16.0, 6.5, 6.5),
        vel: Vec3::new(40.0, 0.0, 0.0),
        gravity: G,
        width: 4.0,
        start,
        end: start + 0.5,
        thick: [2.0, 1.0],
        vertical: false,
        hash: 3,
    }
}

/// The pages of `spans` with `arcs`, built twice (at rest: before = now).
fn rest(spans: &[SpanFlow], arcs: &[ArcFlow]) -> Heights {
    let mut h = Heights::default();
    build_with(&mut h, spans, arcs, 0, 1);
    build_with(&mut h, spans, arcs, 0, 1);
    h
}

#[test]
fn a_pool_pouring_over_a_lip_draws_down_to_the_sheet_s_top() {
    let spans = pool();
    let flat = rest(&spans, &[]);
    let poured = rest(&spans, &[lip(0.0)]);
    // The sheet's top at the lip: the sill (6) and its thickness (2).
    let top = 8 * FIX;
    let level = 10 * FIX;
    // The drop over one cell, as a slope: 2 voxels over 4, 1/32 steps.
    let steep = -16;
    let lip_cell = seen(&poured, (0, 0), c(3, 1), None);
    assert!(!lip_cell.is_empty());
    for p in &lip_cell {
        for k in [1, 3] {
            assert_eq!(p.heights(k), (top, top), "the brink's corner {k}");
            assert_eq!(p.slope(k), (steep, 0), "down along the stream");
        }
        for k in [0, 2] {
            assert_eq!(p.heights(k), (level, level), "inner corner {k}");
            assert_eq!(p.slope(k), (0, 0));
        }
    }
    // The cells beside the lip share its end points: they meet it there.
    for (cell, k) in [(c(3, 0), 3), (c(3, 2), 1)] {
        for p in &seen(&poured, (0, 0), cell, None) {
            assert_eq!(p.heights(k), (top, top));
            assert_eq!(p.slope(k), (steep, 0));
        }
    }
    // Every other cell is as it was.
    for s in &spans {
        if [c(3, 0), c(3, 1), c(3, 2)].contains(&s.cell) {
            continue;
        }
        let pages = |h: &Heights| {
            seen(h, s.tile, s.cell, None)
                .into_iter()
                .map(|p| (p.by, [0, 1, 2, 3].map(|k| (p.heights(k), p.slope(k)))))
                .collect::<Vec<_>>()
        };
        assert_eq!(pages(&poured), pages(&flat), "cell {}", s.cell);
    }
}

#[test]
fn no_stream_pouring_there_now_changes_nothing() {
    let spans = pool();
    let flat = rest(&spans, &[]);
    let far = ArcFlow {
        from: DVec3::new(200.0, 6.5, 6.5),
        ..lip(0.0)
    };
    let vertical = ArcFlow {
        vertical: true,
        vel: Vec3::ZERO,
        ..lip(0.0)
    };
    // Its newest water a fifth of a second out: fallen 3 voxels.
    let stopped = lip(0.2);
    // Off a cell edge (x 15): not the surface's lip.
    let inside = ArcFlow {
        from: DVec3::new(15.0, 6.5, 6.5),
        ..lip(0.0)
    };
    for (name, arc) in [
        ("far", far),
        ("vertical", vertical),
        ("stopped", stopped),
        ("inside", inside),
    ] {
        assert_eq!(rest(&spans, &[arc]).pages(), flat.pages(), "{name}");
    }
}

#[test]
fn a_steady_stream_a_water_step_out_pours_now() {
    // A steady stream's newest water is a water step out (the record is
    // published after the step that poured it): 1.3 voxels at 40 voxels a
    // second, fallen a twelfth of a voxel.
    let spans = pool();
    let poured = rest(&spans, &[lip(1.0 / 30.0)]);
    for p in &seen(&poured, (0, 0), c(3, 1), None) {
        let (now, _) = p.heights(1);
        assert!(now < 9 * FIX && now > 7 * FIX, "lowered to about 8: {now}");
    }
}

#[test]
fn a_lip_that_starts_or_stops_pouring_blends_like_any_change() {
    let spans = pool();
    let (level, top) = (10 * FIX, 8 * FIX);
    let mut h = Heights::default();
    build(&mut h, &spans, 0, 1);
    build(&mut h, &spans, 0, 1);
    let corner = |h: &Heights| seen(h, (0, 0), c(3, 1), None)[0].heights(1);
    build_with(&mut h, &spans, &[lip(0.0)], 0, 1);
    assert_eq!(corner(&h), (top, level), "starts: from the level");
    build_with(&mut h, &spans, &[lip(0.0)], 0, 1);
    assert_eq!(corner(&h), (top, top));
    build(&mut h, &spans, 0, 1);
    let pages = seen(&h, (0, 0), c(3, 1), None);
    assert!(
        pages.iter().all(|p| p.heights(1) == (level, top)),
        "stops: from the sheet's top"
    );
}

/// Sheets over cell edges of `spans`: from every fifth span's +x or -z
/// edge, a sill a layer over its floor, pouring now or not.
fn lips_of(spans: &[SpanFlow]) -> Vec<ArcFlow> {
    use crate::water::core::column::tile;
    spans
        .iter()
        .step_by(5)
        .enumerate()
        .map(|(i, s)| {
            let (x, z) = tile::origin(s.tile, s.cell);
            let y = f64::from(s.floor) + 1.5;
            let (from, vel) = match i % 2 {
                0 => (
                    DVec3::new(f64::from(x + 4), y, f64::from(z) + 2.5),
                    Vec3::X * 30.0,
                ),
                _ => (
                    DVec3::new(f64::from(x) + 1.5, y, f64::from(z) - 1e-5),
                    -Vec3::Z * 30.0,
                ),
            };
            ArcFlow {
                from,
                vel,
                width: [4.0, 3.0, 2.0][i % 3],
                start: if i % 7 == 0 { 0.3 } else { 0.0 },
                ..lip(0.0)
            }
        })
        .collect()
}

#[test]
fn the_lowered_pages_do_not_depend_on_the_groups() {
    let mut lowered = 0;
    for seed in 1..4 {
        let spans = stacked(seed);
        let arcs = lips_of(&spans);
        let mut one = Heights::default();
        let mut many = Heights::default();
        build_with(&mut one, &spans, &arcs, 40, 1);
        build_with(&mut many, &spans, &arcs, 40, 7);
        assert_eq!(one.pages(), many.pages(), "seed {seed}");
        let mut plain = Heights::default();
        build(&mut plain, &spans, 40, 1);
        lowered += (one.pages() != plain.pages()) as u32;
    }
    assert!(lowered > 0, "some lip lowered a corner");
}
