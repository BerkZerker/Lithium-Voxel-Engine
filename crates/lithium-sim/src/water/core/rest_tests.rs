//! Gentle, open sheets retain their exact local depths in still bakes
//! instead of repeatedly gathering into puddle bodies.

use super::body::Woken;
use super::body::flood::{Cells, insert};
use super::tests::{F, T, stone, v, water};
use lithium_core::materials::AIR;

fn configure(t: &mut T) {
    let p = &mut t.core.fluids_mut().of_mut(water()).expect("water").params;
    p.bake_ms = 1000;
    p.snap_quiet_ms = 100;
    p.rest_reach = 5;
}

/// A 3/4-voxel sheet, on a supported floor, inserted exactly as woken
/// body water. Book this test's added water as a source (T checks mass).
fn sheet(t: &mut T, x0: i32, x1: i32, y: i32) {
    sheet_depth(t, x0, x1, y, 3 * F / 4);
}

fn sheet_depth(t: &mut T, x0: i32, x1: i32, y: i32, depth: i64) {
    let mut cells = Cells::new();
    for z in -8..8 {
        for x in x0..x1 {
            insert(&mut cells, v(x, y, z));
        }
    }
    let fill = (x1 - x0) as i64 * 16 * depth;
    let woken = Woken {
        cells,
        top: Some((y, depth)),
        fill,
    };
    let lost = t
        .core
        .columns
        .take_in(&t.w, water(), &t.core.bodies, &woken, &mut t.core.ledger);
    assert_eq!(lost, 0);
    t.core.ledger_mut().commands -= fill;
}

#[test]
fn unfed_thin_sheets_keep_exact_depth_without_creating_puddle_bodies() {
    for depth in [F / 8, F / 4] {
        let mut t = T::new(&[], 2);
        configure(&mut t);
        t.tick();
        sheet_depth(&mut t, -28, -12, 0, depth);
        rest(&mut t);
        assert_eq!(t.core.bodies().count(), 0);
        assert_eq!(t.core.column_level(v(-20, 0, 0)), Some(depth));
        for _ in 0..40 {
            t.tick();
            assert!(t.core.is_at_rest());
            assert_eq!(t.core.stats().columns.steps, 0);
            assert_eq!(t.core.stats().columns.snapped, 0);
            assert_eq!(t.core.column_level(v(-20, 0, 0)), Some(depth));
        }
    }
}

/// The raised terrace's step at x=0 is farther from either sheet than
/// local depth * rest_reach. Their different levels must stay different.
fn terrace(threads: usize) -> T {
    let mut t = T::new(&[(v(0, 0, -64), v(96, 1, 64), stone())], threads);
    configure(&mut t);
    t.tick();
    sheet(&mut t, -28, -12, 0);
    sheet(&mut t, 12, 28, 1);
    t
}

fn rest(t: &mut T) {
    for _ in 0..160 {
        t.tick();
        if t.core.is_at_rest() && !t.core.baked().is_empty() {
            return;
        }
    }
    panic!("sheet did not bake: {:?}", t.core.stats());
}

#[test]
fn stepped_sheets_keep_their_depths_and_sleep_without_puddle_bodies() {
    let mut t = terrace(2);
    rest(&mut t);
    assert_eq!(t.core.bodies().count(), 0, "no body per resting puddle");
    assert!(
        t.core.column_fill() > 0,
        "the frozen columns retain exact fill"
    );
    let low = v(-20, 0, 0);
    let high = v(20, 1, 0);
    assert_eq!(t.core.column_level(low), Some(3 * F / 4));
    assert_eq!(t.core.column_level(high), Some(F + 3 * F / 4));
    for _ in 0..80 {
        t.tick();
        assert!(t.core.is_at_rest());
        assert_eq!(t.core.stats().columns.steps, 0);
        assert_eq!(t.core.stats().columns.snapped, 0);
        assert_eq!(t.core.stats().refreshed, 0);
        assert_eq!(t.core.bodies().count(), 0);
        assert_eq!(t.core.column_level(low), Some(3 * F / 4));
        assert_eq!(t.core.column_level(high), Some(F + 3 * F / 4));
    }
}

#[test]
fn a_resting_sheet_wakes_when_poured_on_or_its_ground_is_dug() {
    for dig in [false, true] {
        let mut t = terrace(2);
        rest(&mut t);
        let before = t.core.bake_counts().1;
        if dig {
            t.edit(v(20, 0, -4), v(24, 1, 4), AIR);
        } else {
            t.edit(v(20, 2, -4), v(24, 4, 4), water());
        }
        t.tick();
        assert!(
            t.core.bake_counts().1 > before,
            "{} wakes the bake",
            if dig { "dig" } else { "pour" }
        );
        // The tick completes the preceding frozen step before taking this
        // edit. The newly prepared step completes next tick.
        t.tick();
        assert!(
            t.core.stats().awake_tiles > 0 || t.core.stats().streams > 0,
            "{} returns water to simulation on the next completed step",
            if dig { "dig" } else { "pour" }
        );
    }
}

#[test]
fn a_separate_wet_patch_in_the_next_tile_does_not_wake_a_sheet() {
    let mut t = terrace(2);
    rest(&mut t);
    let before = t.core.bake_counts().1;
    // This patch occupies the next tile, but dry columns separate the
    // sheets. Tile adjacency alone must not repeatedly thaw the first.
    sheet(&mut t, 40, 56, 1);
    for _ in 0..60 {
        t.tick();
    }
    assert_eq!(t.core.bake_counts().1, before);
    assert!(t.core.is_at_rest());
    assert_eq!(t.core.bodies().count(), 0);
}

#[test]
fn new_water_across_an_open_tile_boundary_wakes_a_sheet() {
    let mut t = terrace(2);
    rest(&mut t);
    let before = t.core.bake_counts().1;
    // No edit journal is produced by this direct hand-off from outside
    // water. The boundary heads/face must wake the frozen tile itself.
    // Water deeper than DEEP flows (a sheet as shallow as the frozen one
    // would rest where it lies and reach nothing).
    sheet_depth(&mut t, 32, 40, 1, 5 * F);
    // The step that first sees it records the reach; it completes on the
    // next tick.
    t.tick();
    t.tick();
    assert!(
        t.core.bake_counts().1 > before,
        "incoming water wakes across an open face"
    );
}

#[test]
fn a_body_spill_into_a_frozen_sheet_thaws_before_adding_fill() {
    let mut t = terrace(2);
    rest(&mut t);
    let before = t.core.bake_counts().1;
    let fill = t.core.fill();
    let incoming = 96 * F;
    // The real body-spill path has no edit journal or stream arc to
    // invalidate a frozen tile. Book this test's upstream body water.
    t.core.bodies.spills.push((v(20, 1, 0), incoming));
    t.core.ledger_mut().commands -= incoming;
    t.tick();
    assert!(t.core.bake_counts().1 > before, "the receiving bake thaws");
    assert_eq!(t.core.fill(), fill + incoming, "all spill fill is retained");
    t.tick();
    assert!(
        t.core.stats().awake_tiles > 0,
        "the added head is simulated"
    );
}

#[test]
fn resting_terraces_continue_identically_after_save_and_on_other_threads() {
    let go = |threads, load| {
        let mut t = terrace(threads);
        rest(&mut t);
        t.save(load);
        configure(&mut t);
        let mut hashes = Vec::new();
        for i in 0..80 {
            if i == 10 {
                t.edit(v(20, 0, -4), v(24, 1, 4), AIR);
            }
            t.tick();
            hashes.push((t.core.digest(), t.w.state_hash()));
        }
        hashes
    };
    let one = go(1, false);
    assert_eq!(go(4, false), one, "worker count");
    assert_eq!(go(4, true), one, "restored cache and worker count");
}

/// Disconnected owned water is kept while a flood meets the
/// frontier of the loaded chunks. Its existing save seeds must cover both parts:
/// a fresh loader has no old ownership mask to recover the second.
#[test]
fn retained_frontier_parts_survive_save_and_other_threads() {
    let go = |threads, load| {
        let boxes = [
            (v(-64, -64, -16), v(64, -60, 16), AIR),
            (v(-32, -64, 0), v(-28, -63, 4), water()),
            (v(28, -64, 0), v(32, -63, 4), water()),
        ];
        let mut t = T::new(&boxes, threads);
        let mut owned = Cells::new();
        for x0 in [-32, 28] {
            for z in 0..4 {
                for x in x0..x0 + 4 {
                    insert(&mut owned, v(x, -64, z));
                }
            }
        }
        let id = t.core.bodies.adopt(owned, 32 * F);
        t.tick();
        t.save(false);
        let mut before = lithium_core::WaterRecord::default();
        t.core.record(&mut before);
        let b = before
            .bodies
            .iter()
            .find(|b| b.id == id)
            .expect("frontier body");
        assert!(
            b.seeds.len() >= 2,
            "each retained component has a save anchor"
        );
        t.save(load);
        let mut after = lithium_core::WaterRecord::default();
        t.core.record(&mut after);
        assert!(before == after, "save/load retains exact frontier state");
        let mut out = Vec::new();
        for _ in 0..30 {
            t.tick(); // T checks physical water + fill + ledger exactly.
            out.push((t.core.digest(), t.w.state_hash()));
        }
        out
    };
    let straight = go(1, false);
    assert_eq!(go(4, false), straight, "thread count");
    assert_eq!(go(4, true), straight, "frontier save/load and thread count");
}

/// The first component is sealed inside resident stone. Only the orphan
/// scan discovers the missing third island, so its `unloaded` flag (not
/// the initial flood's frontier flag) retains the other loaded island.
#[test]
fn retained_parts_beside_an_unloaded_gap_survive_save_and_other_threads() {
    let go = |threads, load| {
        let boxes = [
            (v(-32, -4, 4), v(-28, -2, 8), AIR),
            (v(28, -4, 4), v(32, -2, 8), AIR),
            (v(68, -4, 4), v(72, -2, 8), AIR),
            (v(-32, -4, 4), v(-28, -3, 8), water()),
            (v(28, -4, 4), v(32, -3, 8), water()),
            (v(68, -4, 4), v(72, -3, 8), water()),
        ];
        let mut t = T::new(&boxes, threads);
        let mut owned = Cells::new();
        for x0 in [-32, 28, 68] {
            for z in 4..8 {
                for x in x0..x0 + 4 {
                    insert(&mut owned, v(x, -4, z));
                }
            }
        }
        let id = t.core.bodies.adopt(owned, 48 * F);
        t.evict(v(1, -1, 0));
        t.tick();
        t.save(false);
        let mut before = lithium_core::WaterRecord::default();
        t.core.record(&mut before);
        let b = before
            .bodies
            .iter()
            .find(|b| b.id == id)
            .expect("retained body");
        assert!(b.seeds.len() >= 2, "both loaded islands have a save anchor");
        t.save(load);
        let mut after = lithium_core::WaterRecord::default();
        t.core.record(&mut after);
        assert_eq!(
            before.bodies, after.bodies,
            "retained body state after load"
        );
        assert!(before == after, "save/load retains unloaded-gap state");
        let mut out = Vec::new();
        for _ in 0..8 {
            t.tick();
            out.push((t.core.digest(), t.w.state_hash()));
        }
        out
    };
    let one = go(1, false);
    assert_eq!(go(4, false), one, "worker count");
    assert_eq!(go(4, true), one, "save/load and worker count");
}

#[test]
fn a_dig_within_rest_reach_in_the_next_tile_wakes_a_sheet() {
    // A 3.5-voxel sheet on a wide platform looks 17.5 voxels for lower
    // ground. A pit dug 16 voxels from its edge, in the next tile and
    // more than a brick away, is in that reach: the sheet must not stay
    // perched in its bake.
    let mut t = T::new(&[(v(-64, 0, -64), v(64, 1, 64), stone())], 2);
    configure(&mut t);
    t.tick();
    sheet_depth(&mut t, -24, -8, 1, 7 * F / 2);
    rest(&mut t);
    let before = t.core.bake_counts().1;
    t.edit(v(8, 0, -4), v(12, 1, 4), AIR);
    t.tick();
    assert!(
        t.core.bake_counts().1 > before,
        "a dig within the sheet's rest reach wakes its bake"
    );
}

#[test]
fn a_resting_sheet_leaves_the_solver_beside_water_still_filling() {
    // The sheet's tile and the poured basin are wet tiles side by side, so
    // the group bake waits on the filling basin for ever; the sheet's tile,
    // all at rest with nothing moving about it, freezes alone and keeps its
    // depth.
    let mut t = T::new(&[(v(-8, 0, -64), v(-4, 8, 64), stone())], 2);
    configure(&mut t);
    t.tick();
    sheet(&mut t, -28, -12, 0);
    // A voxel of water poured on the basin every tick, beyond the rest
    // reach of the sheet (a command's write within it thaws the sheet).
    let pour = |t: &mut T| t.edit(v(48, 4, 0), v(49, 5, 1), water());
    let k = super::column::tile::tile_of(v(-20, 0, 0));
    let mut frozen = false;
    for _ in 0..160 {
        pour(&mut t);
        t.tick();
        if t.core.columns.is_frozen(k) {
            frozen = true;
            break;
        }
    }
    assert!(frozen, "the resting tile freezes alone");
    assert!(
        !t.core
            .columns
            .is_frozen(super::column::tile::tile_of(v(48, 0, 0))),
        "the filling basin keeps running"
    );
    for _ in 0..40 {
        pour(&mut t);
        t.tick();
        assert!(t.core.columns.is_frozen(k));
        assert_eq!(t.core.column_level(v(-20, 0, 0)), Some(3 * F / 4));
    }
}

/// A 16 x 16 pocket one voxel high in stone, under a lid of `lid`, full
/// of water inserted as woken body water.
fn full_pocket(lid: u8) -> T {
    let mut t = T::new(
        &[
            (v(-32, 0, -12), v(-8, 2, 12), stone()),
            (v(-28, 0, -8), v(-12, 1, 8), AIR),
            (v(-28, 1, -8), v(-12, 2, 8), lid),
        ],
        2,
    );
    configure(&mut t);
    t.tick();
    let mut cells = Cells::new();
    for z in -8..8 {
        for x in -28..-12 {
            insert(&mut cells, v(x, 0, z));
        }
    }
    let fill = 16 * 16 * F;
    let woken = Woken {
        cells,
        top: None,
        fill,
    };
    let lost = t
        .core
        .columns
        .take_in(&t.w, water(), &t.core.bodies, &woken, &mut t.core.ledger);
    assert_eq!(lost, 0);
    t.core.ledger_mut().commands -= fill;
    t
}

/// Frozen columns (here a capped pocket) stay tiles, drawn as moving water,
/// after the window flew far from them; the moving water's box then spans
/// both places, over [`lithium_core::water::MOVING_MAX_CHUNKS`] chunks, and
/// none of it is drawn: water placed there showed only its spray.
#[test]
fn water_moving_far_from_frozen_columns_is_drawn() {
    let mut t = full_pocket(stone());
    let k = super::column::tile::tile_of(v(-20, 0, 0));
    for _ in 0..160 {
        t.tick();
        if t.core.columns.is_frozen(k) {
            break;
        }
    }
    assert!(t.core.columns.is_frozen(k), "the full pocket freezes");
    let d = glam::IVec3::new(300, 0, 300);
    t.shift(d, &[]);
    let at = d * 64;
    t.edit(at + v(0, 8, 0), at + v(8, 16, 8), water());
    let mut drawn = false;
    for _ in 0..10 {
        t.tick();
        let mut work = super::present::CorePresent::default();
        t.core.present_pages(0.0, &mut work, false);
        let mut out = lithium_core::water::MovingWater::default();
        crate::water::present::fill_grid(&mut out, work.heights(), work.falls());
        drawn |= out.dims != glam::UVec3::ZERO;
    }
    eprintln!(
        "pocket frozen after the flight: {}",
        t.core.columns.is_frozen(k)
    );
    assert_ne!(
        t.w.get_voxel(0, at + v(4, 12, 4)),
        water(),
        "the placed water moves"
    );
    assert!(drawn, "the moving water is drawn");
}

#[test]
fn water_filling_a_sealed_pocket_to_its_lid_freezes_as_columns() {
    // A closed basin full to its ceiling has no free surface; as a body all
    // of it would be held water. It stays columns and freezes like a
    // resting sheet, exact.
    let mut t = full_pocket(stone());
    let k = super::column::tile::tile_of(v(-20, 0, 0));
    let mut frozen = false;
    for _ in 0..160 {
        t.tick();
        assert_eq!(t.core.bodies().count(), 0, "a full pocket never snaps");
        if t.core.columns.is_frozen(k) {
            frozen = true;
            break;
        }
    }
    assert!(frozen, "the full pocket freezes");
    for _ in 0..40 {
        t.tick();
        assert_eq!(t.core.stats().columns.snapped, 0);
        assert_eq!(t.core.column_level(v(-20, 0, 0)), Some(F));
    }
}
