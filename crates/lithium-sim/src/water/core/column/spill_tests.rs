//! A spill larger than its spread's lifts can place: the rest stands at one
//! level over everything the spread reached, not in the one span at the
//! spill point (a pile thousands of voxels high that grew the columns'
//! window to its 1,024 layers for good). Mass kept.

use lithium_core::materials::AIR;

use super::tests::{T, stone, v, water};
use crate::water::FILL;
use crate::water::core::fall::arc::gravity;
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

#[test]
fn a_spill_past_its_lifts_levels_out_over_what_it_reached() {
    // A shaft 16 x 16 and 72 deep in stone (its rim at y 16), one layer
    // of water at its bottom (y -56).
    let rock = (v(-32, -64, -32), v(48, 16, 48), stone());
    let shaft = (v(0, -56, 0), v(16, 16, 16), AIR);
    let p = FluidParams {
        snap_quiet_ms: 3_600_000,
        ..FluidParams::default()
    };
    let mut t = T::new(&[rock, shaft], 2, p);
    t.pour(v(0, -56, 0), v(16, -55, 16));
    let before = t.c.fill() + t.streams.fill() + t.ledger.total();
    // 17,500 voxels from y -30: the spread's mound and lifts reach y 9,
    // 16,640 voxels over the shaft's floor.
    let fill = 17_500 * F;
    let p = t.fluid.params;
    let lost = t.c.take_spill(
        &t.w,
        water(),
        &t.b,
        v(8, -30, 8),
        fill,
        &mut t.streams,
        t.step,
        p.fall_min_drop as i64,
        gravity(p.steps_per_second),
        &mut t.ledger,
    );
    assert_eq!(lost, 0);
    let after = t.c.fill() + t.streams.fill() + t.ledger.total();
    assert_eq!(after, before + fill, "mass");
    // One level over the shaft: 17,756 voxels over 256 a layer stand to
    // y 13.4, under the rim, every cell's span within a voxel of it.
    let levels: Vec<i64> = (0..16)
        .step_by(4)
        .flat_map(|x| (0..16).step_by(4).map(move |z| (x, z)))
        .map(|(x, z)| t.level(v(x, -50, z)))
        .collect();
    let (lo, hi) = (
        levels.iter().copied().min().unwrap_or(0),
        levels.iter().copied().max().unwrap_or(0),
    );
    println!(
        "levels {:.2} ..= {:.2}",
        lo as f64 / F as f64,
        hi as f64 / F as f64
    );
    assert!(hi - lo <= F, "not level: {lo} ..= {hi}");
    assert!(hi < 16 * F, "over the rim: {hi}");
}

#[test]
fn a_spill_spreads_over_the_tiles_it_makes_round_by_round() {
    // A basin 96 x 96 (3 x 3 tiles) and 24 deep in stone, a puddle in its
    // middle tile only: the spread makes the tiles at its edge as it
    // reaches them, keeping the sides it found.
    let rock = (v(-32, -40, -32), v(128, 8, 128), stone());
    let basin = (v(0, -24, 0), v(96, 8, 96), AIR);
    let p = FluidParams {
        snap_quiet_ms: 3_600_000,
        ..FluidParams::default()
    };
    let mut t = T::new(&[rock, basin], 2, p);
    t.pour(v(40, -24, 40), v(56, -23, 56));
    let before = t.c.fill() + t.streams.fill() + t.ledger.total();
    // Twelve layers over the basin: more than it holds under the mound
    // (ten layers over the floor), so the mound lifts once.
    let fill = 12 * 96 * 96 * F;
    let p = t.fluid.params;
    let lost = t.c.take_spill(
        &t.w,
        water(),
        &t.b,
        v(48, -22, 48),
        fill,
        &mut t.streams,
        t.step,
        p.fall_min_drop as i64,
        gravity(p.steps_per_second),
        &mut t.ledger,
    );
    assert_eq!(lost, 0);
    let after = t.c.fill() + t.streams.fill() + t.ledger.total();
    assert_eq!(after, before + fill, "mass");
    // It reached the corners.
    for (x, z) in [(2, 2), (93, 2), (2, 93), (93, 93)] {
        assert!(t.level(v(x, -24, z)) > -24 * F, "dry at {x}, {z}");
    }
}
