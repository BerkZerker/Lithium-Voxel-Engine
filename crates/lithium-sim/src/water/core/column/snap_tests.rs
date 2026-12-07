//! The snap: a thin upper fringe beside a rested lower terrace, and a
//! cell's voxels added a brick at a time.

use super::*;
use crate::water::core::body::flood::insert;
use crate::water::core::column::tile::voxel;

#[test]
fn a_thin_upper_fringe_gathers_beside_a_rested_lower_terrace() {
    use crate::water::core::column::tests::{T, stone, v, water};
    for threads in [1, 4] {
        let p = FluidParams {
            snap_quiet_ms: 1,
            snap_min_spans: 1,
            wake_head: 0,
            ..FluidParams::default()
        };
        let mut t = T::new(
            &[
                (v(0, 0, 0), v(8, 1, 4), stone()),
                (v(-4, 0, -4), v(20, 4, 0), stone()),
                (v(-4, 0, 4), v(20, 4, 8), stone()),
            ],
            threads,
            p,
        );
        t.pour(v(0, 1, 0), v(8, 2, 4));
        t.pour(v(8, 0, 0), v(16, 1, 4));
        let tile = t.c.tiles.get_mut(&(0, 0)).expect("four terrace cells");
        for (cell, spans) in tile.cells.iter_mut().enumerate().take(4) {
            let g = &mut spans[0];
            let depth = if cell < 2 { F / 8 } else { F / 2 };
            g.volume = g.volume_at(g.floor as i64 * F + depth);
            g.level = g.level_of(g.volume);
            g.quiet = 100;
        }
        t.c.ready = 4;
        t.c.look = LOOK_EVERY - 1;
        let snaps = t.c.take_snaps(
            &t.w,
            water(),
            &p,
            &t.b,
            std::iter::empty(),
            false,
            &mut t.ledger,
        );
        assert_eq!(
            snaps.iter().map(|s| s.fill).sum::<i64>(),
            4 * F,
            "the thin upper fringe gathers"
        );
        assert_eq!(
            t.c.fill(),
            16 * F,
            "the lower terrace retains its exact half-voxel depth"
        );
        let tile = &t.c.tiles[&(0, 0)];
        assert!(tile.cells[..2].iter().all(|spans| spans[0].volume == 0));
        assert!(tile.cells[2..4].iter().all(|spans| spans[0].level == F / 2));
        assert_eq!(t.ledger.total(), 0);
    }
}

#[test]
fn a_cell_added_a_brick_at_a_time_is_its_voxels() {
    // Tiles on both sides of the origin, rows across brick layers.
    for (k, c) in [((0, 0), 0u8), ((-1, 2), 27), ((3, -2), 63), ((-1, -1), 9)] {
        let rows: Vec<(i32, u16)> = (-13i32..21)
            .map(|y| (y, (0x9F35u16).rotate_left(y.rem_euclid(16) as u32)))
            .collect();
        let mut want = Cells::new();
        for &(y, m) in &rows {
            for b in 0..16 {
                if (m >> b) & 1 != 0 {
                    insert(&mut want, voxel(k, c, b, y));
                }
            }
        }
        let mut got = Cells::new();
        add_cell(&mut got, k, c, rows.iter().copied());
        assert_eq!(got, want, "tile {k:?} cell {c}");
    }
}
