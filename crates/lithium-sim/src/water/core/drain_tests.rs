//! Draining a large body through a hole incrementally (so draining a
//! large lake or sea wakes tiles chunk by chunk without stalling a tick):
//! a lake of 921,600 voxels over a cavern, a hole opened in its floor.
//! The hole's wake reaches 16 tiles of the lake's full depth (262,144
//! voxels); a tick wakes at most [`WAKE_PER_TICK`] of them past its first
//! tile, the rest in the ticks after, nearest the player first.

use super::WAKE_PER_TICK;
use super::fluid::FluidParams;
use super::terrace_tests::ticks_to_rest;
use super::tests::{F, T, stone, v, water};
use lithium_core::materials::AIR;

/// A lake 15 m square and 1 m deep (y -20..-4), a cavern under its 10-
/// voxel stone floor (y -60..-30).
fn lake_over_cavern() -> T {
    T::new(
        &[
            (v(-120, -20, -120), v(120, 0, 120), AIR),
            (v(-120, -20, -120), v(120, -4, 120), water()),
            (v(-120, -60, -120), v(120, -30, 120), AIR),
        ],
        2,
    )
}

#[test]
fn a_lake_drained_through_a_hole_wakes_a_bounded_part_a_tick() {
    let mut t = lake_over_cavern();
    for _ in 0..4 {
        t.tick();
    }
    t.edit(v(-2, -30, -2), v(2, -20, 2), AIR);
    // One tile of the lake's whole depth.
    let tile = 32 * 32 * 16;
    let (mut most, mut all, mut ticks) = (0, 0, 0);
    for i in 0..120 {
        t.tick();
        let w = t.core.stats().columns.woken_voxels;
        most = most.max(w);
        all += w;
        if w > 0 {
            ticks = i + 1;
        }
    }
    assert!(
        most <= WAKE_PER_TICK + tile,
        "{most} voxels woken in a tick"
    );
    assert!(all >= 4 * 4 * tile, "the wake's 16 tiles all woke: {all}");
    assert!(ticks >= 2, "over more than one tick");
}

/// Regression test for digging into a deep lake's bed across a tile
/// corner, wider going up (as a sphere's lower half). A bounded wake that
/// took only the first tiles left the lake's refresh in the same tick
/// meeting the dug hole's empty column room beside its water under its
/// level, finding a spill there and pouring everything over it into the
/// hole (stacking spans to the window's top). The tiles of the dig itself
/// now wake whole at once. A lake larger than a tick's discovery floods is
/// found over several ticks, a bounded flood each, and ends as one body
/// holding all its water (mass is checked every tick).
#[test]
fn a_large_lake_is_found_over_ticks() {
    let mut t = T::sized(
        glam::UVec3::new(4, 4, 4),
        &[
            (v(-96, -72, -96), v(96, 0, 96), AIR),
            (v(-96, -72, -96), v(96, -8, 96), water()),
        ],
        2,
        glam::IVec3::ZERO,
    );
    let mut ticks = 0;
    while !t.core.bodies().any(|b| b.voxels() > 2_000_000) {
        assert!(ticks < 40, "found");
        t.tick();
        ticks += 1;
    }
    eprintln!("found after {ticks} ticks");
    assert!(ticks > 1, "over several ticks");
    let b: Vec<u64> = t.core.bodies().map(|b| b.voxels()).collect();
    assert_eq!(b, vec![192 * 64 * 192]);
    assert!(!t.core.bodies().any(|b| b.is_infinite()));
}

/// A dig into the lake bed made while the lake's first discovery is under way (its flood
/// carried over ticks). The lake found after it is woken at the dig as if
/// it had been found before (its first refresh met the hole's room under
/// its level, found a spill there and the water over it went to the
/// columns: on seed 1 the lake split into 51-77 bodies), and the dig edits
/// the flood instead of starting it again.
#[test]
fn a_dig_during_a_lakes_first_sight_wakes_it_there() {
    let surface = -8;
    let mut t = T::sized(
        glam::UVec3::new(4, 4, 4),
        &[
            (v(-96, -72, -96), v(96, 0, 96), AIR),
            (v(-96, -72, -96), v(96, surface, 96), water()),
        ],
        2,
        glam::IVec3::ZERO,
    );
    t.tick();
    t.tick();
    assert!(
        !t.core.bodies().any(|b| b.voxels() > 2_000_000),
        "the dig comes before the lake is found"
    );
    for (i, y) in (-76..-56).step_by(4).enumerate() {
        let r = 4 + 3 * i as i32;
        t.edit(v(-r, y, -r), v(r, y + 4, r), AIR);
    }
    let mut found = None;
    for i in 0..40 {
        t.tick();
        if found.is_none() && t.core.bodies().any(|b| b.voxels() > 2_000_000) {
            found = Some(i + 1);
        }
    }
    eprintln!("found {found:?} ticks after the dig");
    assert!(found.is_some_and(|n| n <= 10), "found: {found:?}");
    let rest = ticks_to_rest(&mut t, 600);
    eprintln!(
        "rest after {rest:?} more ticks, {} bodies",
        t.core.bodies().count()
    );
    assert!(rest.is_some(), "the lake comes back to rest");
    assert_eq!(t.core.bodies().count(), 1, "one lake");
}

/// Water placed while a lake's first sight is carried over ticks (after a
/// flight, the sea streaming in) and touching none of it moves at once: it
/// stood as still voxels until the lake was found.
#[test]
fn water_placed_during_a_lakes_first_sight_moves_at_once() {
    let mut t = T::sized(
        glam::UVec3::new(4, 4, 4),
        &[
            (v(-120, -120, -120), v(120, 0, 120), AIR),
            (v(-120, -120, -120), v(24, -8, 120), water()),
            (v(24, -120, -120), v(40, 0, 120), stone()),
        ],
        2,
        glam::IVec3::ZERO,
    );
    let found = |t: &T| t.core.bodies().any(|b| b.voxels() > 1_000_000);
    t.tick();
    assert!(!found(&t), "the lake's first sight takes ticks");
    // A cube of water in the air over the dry pit beside the lake.
    t.edit(v(64, -40, 0), v(72, -32, 8), water());
    let mut moved = None;
    for i in 0..40 {
        t.tick();
        if moved.is_none() && t.w.get_voxel(0, v(68, -36, 4)) != water() {
            moved = Some((i + 1, found(&t)));
        }
    }
    eprintln!("moved {moved:?}");
    let (ticks, lake) = moved.expect("the placed water moves");
    assert!(
        ticks <= 2 && !lake,
        "it moves before the lake is found: {moved:?}"
    );
    assert!(found(&t), "the lake is found");
}

/// Placed water of more bricks than discovery floods in a tick (2, 048)
/// moves: each tick it took a turn before its own flood carried from the
/// tick before, ran out of reads and was dropped, and the box stood in the
/// air for good.
#[test]
fn placed_water_past_a_ticks_flood_moves() {
    let mut t = T::sized(
        glam::UVec3::new(4, 4, 4),
        &[(v(-128, -112, -128), v(128, 128, 128), AIR)],
        2,
        glam::IVec3::ZERO,
    );
    t.tick();
    // 26 x 13 x 26 bricks of water in the air.
    t.edit(v(-100, -100, -100), v(100, 4, 100), water());
    let mut moved = None;
    for i in 0..20 {
        t.tick();
        if t.w.get_voxel(0, v(0, 0, 0)) != water() {
            moved = Some(i + 1);
            break;
        }
    }
    eprintln!("moved {moved:?}");
    assert!(moved.is_some_and(|n| n <= 8), "the box falls: {moved:?}");
}

/// Placed water past a tick's flood, placed while a lake's first sight is
/// carried over ticks, moves, and the lake is found after.
#[test]
fn placed_water_past_a_ticks_flood_moves_during_a_lakes_first_sight() {
    let mut t = T::sized(
        glam::UVec3::new(4, 4, 4),
        &[
            (v(-120, -120, -120), v(120, 0, 120), AIR),
            (v(-120, -120, -120), v(24, -8, 120), water()),
            (v(24, -120, -120), v(40, 0, 120), stone()),
        ],
        2,
        glam::IVec3::ZERO,
    );
    let found = |t: &T| t.core.bodies().any(|b| b.voxels() > 1_000_000);
    t.tick();
    assert!(!found(&t), "the lake's first sight takes ticks");
    // 9 x 8 x 29 bricks of water in the air over the dry pit.
    t.edit(v(44, -104, -116), v(116, -40, 116), water());
    let mut moved = None;
    for i in 0..60 {
        t.tick();
        if moved.is_none() && t.w.get_voxel(0, v(80, -44, 0)) != water() {
            moved = Some(i + 1);
        }
    }
    eprintln!("moved {moved:?}");
    assert!(moved.is_some_and(|n| n <= 8), "the box falls: {moved:?}");
    assert!(found(&t), "the lake is found");
}

#[test]
fn a_dig_into_a_deep_lake_wakes_its_own_tiles_whole() {
    let surface = -8;
    let mut t = T::sized(
        glam::UVec3::new(4, 4, 4),
        &[
            (v(-96, -72, -96), v(96, 0, 96), AIR),
            (v(-96, -72, -96), v(96, surface, 96), water()),
        ],
        2,
        glam::IVec3::ZERO,
    );
    // The lake's first sight takes a few ticks.
    for _ in 0..40 {
        t.tick();
        if t.core.bodies().any(|b| b.voxels() > 2_000_000) {
            break;
        }
    }
    for _ in 0..4 {
        t.tick();
    }
    for (i, y) in (-76..-56).step_by(4).enumerate() {
        let r = 4 + 3 * i as i32;
        t.edit(v(-r, y, -r), v(r, y + 4, r), AIR);
    }
    let mut highest = i64::MIN;
    for _ in 0..20 {
        t.tick();
        highest = highest.max(
            t.core
                .flow
                .read(|_, spans, _, _| spans.iter().map(|s| s.level).max().unwrap_or(i64::MIN)),
        );
    }
    eprintln!("highest column level {:.2}", highest as f64 / F as f64);
    assert!(
        highest < (surface + 8) as i64 * F,
        "the hole fills from the lake, no spill over it: {:.2}",
        highest as f64 / F as f64
    );
    let rest = ticks_to_rest(&mut t, 600);
    eprintln!(
        "rest after {rest:?} more ticks, {} bodies",
        t.core.bodies().count()
    );
    assert!(rest.is_some(), "the lake comes back to rest");
    assert_eq!(t.core.bodies().count(), 1, "one lake");
}

/// The longest a step of over half a voxel (a voxel layer shown) stood at
/// one place between a lake and the column water beside it, ticks, after a
/// pit is dug in the lake's floor (the seed-1 lake's dig) with the wake
/// drop `drop`; the ticks to rest after and the most tiles awake.
fn pit_in_a_lake(drop: i32) -> (u32, Option<u32>, u32) {
    use std::collections::{BTreeMap, BTreeSet};
    let mut t = T::sized(
        glam::UVec3::new(8, 2, 8),
        &[
            (v(-176, -32, -176), v(176, 0, 176), AIR),
            (v(-176, -32, -176), v(176, -8, 176), water()),
        ],
        2,
        glam::IVec3::ZERO,
    );
    if let Some(f) = t.core.fluids_mut().of_mut(water()) {
        f.params.wake_drop = drop;
    }
    for _ in 0..40 {
        t.tick();
        if t.core.is_at_rest() && t.core.bodies().count() == 1 {
            break;
        }
    }
    assert!(t.core.is_at_rest(), "the lake rests before the dig");
    let lake = t.core.body_at(v(0, -20, 0)).expect("the lake");
    assert!(!lake.is_infinite(), "a lake, not a sea");
    let (id, y) = (lake.id(), lake.surface_y() - 1);
    t.edit(v(-16, -56, -16), v(16, -24, 16), AIR);
    let mut stood: BTreeMap<(i32, i32), u32> = BTreeMap::new();
    let (mut longest, mut most, mut rest) = (0, 0, None);
    for i in 0..600 {
        t.tick();
        most = most.max(t.core.stats().awake_tiles);
        if t.core.is_at_rest() && t.core.column_fill() == 0 {
            rest = Some(i);
            break;
        }
        // Column cells (x, z in cells of 4 voxels) and their levels.
        let cells: BTreeMap<(i32, i32), i64> = t.core.flow.read(|_, spans, _, _| {
            spans
                .iter()
                .map(|s| {
                    let x = s.tile.1 * 8 + (s.cell % 8) as i32;
                    let z = s.tile.0 * 8 + (s.cell / 8) as i32;
                    ((x, z), s.level)
                })
                .collect()
        });
        let level = t.core.bodies().find(|b| b.id() == id).map(|b| b.level());
        let mut low = BTreeSet::new();
        for (&(x, z), &l) in &cells {
            let beside = [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|(dx, dz)| {
                let c = (x + dx, z + dz);
                !cells.contains_key(&c)
                    && t.core
                        .body_at(v(c.0 * 4 + 1, y, c.1 * 4 + 1))
                        .map(|b| b.id())
                        == Some(id)
            });
            if beside && level.is_some_and(|lv| lv - l > F / 2) {
                low.insert((x, z));
            }
        }
        stood.retain(|c, _| low.contains(c));
        for c in low {
            let n = stood.entry(c).or_insert(0);
            *n += 1;
            longest = longest.max(*n);
        }
    }
    assert_eq!(t.core.stats().bodies, 1, "one lake");
    (longest, rest, most)
}

/// The woken tiles drain into the pit and its trough runs out to the
/// lake beside them: where it stands under the lake by over half a voxel
/// the wake moves out with it. Without (`wake_drop` 0) the trough stood
/// on the woken tiles' edge for 13 ticks (2.6 s) while the seam refilled
/// it, 16 tiles awake, at rest 54 ticks after the dig; with it 3 ticks,
/// 68 tiles (the trough runs over most of the lake), at rest after 74.
#[test]
fn a_pit_dug_in_a_lake_leaves_no_step_on_the_woken_edge() {
    let drop = FluidParams::default().wake_drop;
    let (longest, rest, most) = pit_in_a_lake(drop);
    eprintln!("a step stood {longest} ticks, rest after {rest:?}, {most} tiles awake");
    assert!(longest <= 4, "a step stood {longest} ticks at one place");
    assert!(
        rest.is_some_and(|r| r < 120),
        "at rest within 24 s: {rest:?}"
    );
}
