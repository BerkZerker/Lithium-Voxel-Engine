//! Presentation tests: a span draws a surface at its level, foam grades
//! with speed, depth and drops, water at rest and an empty world draw
//! nothing, and the layout links a brick's height pages within the fixed
//! sizes. The surface's own rules are `heights/tests.rs`'s; the falls' are
//! `falls_tests.rs`'s.

use std::sync::Arc;

use glam::IVec3;
use lithium_core::consts::{BRICK_VOXELS, brick_coord};
use lithium_core::materials::AIR;
use lithium_core::water::{
    HEIGHT_FIX, HeightPage, MOVING_MAX_CHUNKS, MOVING_MAX_HEIGHTS, MOVING_MAX_TABLES, MovingWater,
};

use super::{CorePresent, FOAM, MovingWaterLook, build};
use crate::state::{BrickKey, brick_key};
use crate::water::core::column::flow::SpanFlow;
use crate::water::core::flow::ArcFlow;
use crate::water::core::tests::{F, T, stone, v, water};
use crate::water::present::{fill_grid, fill_grid_within};

/// The liquid's foam threshold squared in the tests, (m/s)^2.
pub(super) const FOAM2: f32 = 4.0;

/// The moving water `build` gives for `spans` and the streams' `arcs`,
/// with the liquid's foam threshold squared `foam2`.
pub(super) fn draw_foam(spans: &[SpanFlow], arcs: &[ArcFlow], foam2: f32) -> MovingWater {
    let mut work = CorePresent::default();
    build(spans, arcs, foam2, &mut work, 1);
    let mut out = MovingWater::default();
    fill_grid(&mut out, work.heights(), work.falls());
    out
}

/// The moving water `build` gives for `spans` and `arcs`.
pub(super) fn draw(spans: &[SpanFlow], arcs: &[ArcFlow]) -> MovingWater {
    draw_foam(spans, arcs, FOAM2)
}

/// The moving water the core's snapshot gives.
pub(super) fn draw_core(t: &T) -> MovingWater {
    let mut work = CorePresent::default();
    t.core.present_pages(FOAM2, &mut work, false);
    let mut out = MovingWater::default();
    fill_grid(&mut out, work.heights(), work.falls());
    out
}

/// The surfaces over voxel column `p` in its brick row: height, foam.
pub(super) fn tops(m: &MovingWater, p: IVec3) -> Vec<(f32, f32)> {
    m.surface(p).collect()
}

/// A wet span of cell `cell` of tile `(tz, tx)` from `floor`, `masks`
/// per layer, at `level` (fill units), moving at `vel` (m/s).
pub(super) fn span(
    tile: (i32, i32),
    cell: u8,
    floor: i32,
    masks: &[u16],
    level: i64,
    vel: [f32; 2],
) -> SpanFlow {
    SpanFlow {
        tile,
        cell,
        floor,
        masks: Arc::from(masks),
        level,
        vel,
    }
}

#[test]
fn a_span_draws_its_surface_at_its_level() {
    // Cell 9 of tile (1, -1): voxels x -28..-24, z 36..40, open over six
    // layers from y 2 but for a pebble; the level 3.5 voxels over the
    // floor. Alone, its surface is flat at its level over the whole cell.
    let mut masks = [0xFFFFu16; 6];
    masks[0] = 0xFFFE;
    let s = span((1, -1), 9, 2, &masks, 2 * F + 3 * F + F / 2, [0.5, 0.0]);
    let m = draw(&[s], &[]);
    for z in 36..40 {
        for x in -28..-24 {
            assert_eq!(tops(&m, v(x, 0, z)), [(5.5, 0.0)], "slow: no foam");
        }
    }
    for p in [v(-29, 0, 37), v(-24, 0, 37), v(-27, 0, 35), v(-27, 0, 40)] {
        assert!(tops(&m, p).is_empty(), "{p}: outside the cell");
    }
    assert_eq!(m.fall_count(), 0, "no falling water");
    // A fast span foams, white from twice the threshold.
    let fast = span((1, -1), 9, 2, &masks, 3 * F, [4.5, 0.0]);
    assert_eq!(tops(&draw(&[fast], &[]), v(-27, 0, 37)), [(3.0, 1.0)]);
    // A film a quarter voxel deep is drawn too (every film).
    let film = span((1, -1), 9, 2, &masks, 2 * F + F / 4, [0.5, 0.0]);
    assert_eq!(tops(&draw(&[film], &[]), v(-27, 0, 37)), [(2.25, 0.0)]);
}

#[test]
fn foam_grows_with_speed_over_the_threshold_and_thins_on_films() {
    // The liquid's threshold is 2 m/s (`FOAM2`).
    let at = |speed: f32, level: i64| {
        let s = span((0, 0), 0, 0, &[0xFFFF; 4], level, [speed, 0.0]);
        super::span_foam(&s, FOAM2, false)
    };
    assert_eq!(at(1.9, 3 * F), 0, "under the threshold");
    let (low, mid, full) = (at(2.0, 3 * F), at(3.0, 3 * F), at(4.0, 3 * F));
    assert!(low > 0 && low < 128, "thin foam at the threshold: {low}");
    assert!(mid > low && mid < FOAM, "{mid}");
    assert_eq!(full, FOAM, "white from twice the threshold");
    assert_eq!(at(9.0, 3 * F), FOAM);
    // A fast film a quarter voxel deep: a quarter of the foam.
    let film = at(9.0, F / 4);
    assert!(film > 0 && film <= FOAM / 4 + 1, "{film}");
    // A steep drop is white whatever the speed, a film's in proportion to
    // its depth; no foam without a threshold.
    let steep = |level: i64, foam2: f32| {
        let s = span((0, 0), 0, 0, &[0xFFFF; 4], level, [0.0, 0.0]);
        super::span_foam(&s, foam2, true)
    };
    assert_eq!(steep(2 * F, FOAM2), FOAM);
    let film = steep(F / 4, FOAM2);
    assert!(film > 0 && film <= FOAM / 4 + 1, "a steep film: {film}");
    assert_eq!(steep(2 * F, 0.0), 0);
}

#[test]
fn a_steep_drop_between_spans_foams() {
    // Cells 0 and 1 of tile (0, 0) share the face at x 4: the low cell's
    // surface 3 voxels under the high one's.
    let high = span((0, 0), 0, 4, &[0xFFFF; 8], 6 * F, [0.0, 0.0]);
    let low = span((0, 0), 1, 0, &[0xFFFF; 12], 3 * F, [0.0, 0.0]);
    let white = |m: &MovingWater, p: IVec3| {
        let t = tops(m, p);
        !t.is_empty() && t.iter().all(|&(_, foam)| foam == 1.0)
    };
    let m = draw(&[high.clone(), low.clone()], &[]);
    assert!(white(&m, v(1, 4, 1)), "{:?}", tops(&m, v(1, 4, 1)));
    assert!(white(&m, v(5, 0, 1)), "{:?}", tops(&m, v(5, 0, 1)));
    // A wall between them (the face's columns closed): no foam.
    let walled = span((0, 0), 1, 0, &[0xEEEE; 12], 3 * F, [0.0, 0.0]);
    let m = draw(&[high, walled], &[]);
    assert_eq!(tops(&m, v(1, 4, 1)), [(6.0, 0.0)]);
}

/// The moving water `build` gives for `spans` with `look`.
fn draw_with(spans: &[SpanFlow], look: MovingWaterLook) -> MovingWater {
    let mut work = CorePresent {
        look,
        ..Default::default()
    };
    build(spans, &[], look.foam_speed2(FOAM2), &mut work, 1);
    let mut out = MovingWater::default();
    fill_grid(&mut out, work.heights(), work.falls());
    out
}

#[test]
fn the_draw_look_moves_the_foam() {
    let look = MovingWaterLook::default();
    assert_eq!(look.foam_drop as i64, 2 * F);
    let foam = |m: &MovingWater| {
        let t = tops(m, v(1, 0, 1));
        assert_eq!(t.len(), 1);
        t[0].1
    };
    // A 1 m/s span: still at the liquid's 2 m/s, white at 0.5 m/s.
    let slow = span((0, 0), 0, 0, &[0xFFFF; 4], 2 * F, [1.0, 0.0]);
    assert_eq!(foam(&draw_with(std::slice::from_ref(&slow), look)), 0.0);
    let eager = MovingWaterLook {
        foam_speed_m_s: Some(0.5),
        ..look
    };
    assert_eq!(foam(&draw_with(&[slow], eager)), 1.0);

    // A one voxel drop foams at a one voxel foam drop, not at two.
    let high = span((0, 0), 0, 0, &[0xFFFF; 8], 4 * F, [0.0, 0.0]);
    let low = span((0, 0), 1, 0, &[0xFFFF; 8], 3 * F, [0.0, 0.0]);
    let pair = [high, low];
    assert_eq!(foam(&draw_with(&pair, look)), 0.0);
    let one = MovingWaterLook {
        foam_drop: F as i32,
        ..look
    };
    assert_eq!(foam(&draw_with(&pair, one)), 1.0);
}

/// The dam of core/tests.rs's gate scene broken, 10 ticks on.
fn gate() -> T {
    let mut t = T::new(
        &[
            (v(-64, -16, -16), v(64, 0, 16), AIR),
            (v(-64, -16, -16), v(-40, 0, 16), water()),
            (v(-40, -16, -16), v(-38, 0, 16), stone()),
        ],
        2,
    );
    t.tick();
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    let before = t.core.present_gen();
    for _ in 0..10 {
        t.tick();
    }
    assert!(t.core.present_gen() > before, "every tick publishes");
    t
}

#[test]
fn moving_column_water_draws_where_the_columns_hold_it() {
    let t = gate();
    let m = draw_core(&t);
    let mut drawn = 0;
    for z in -16..16 {
        for x in -64..64 {
            for by in [-2, -1, 0] {
                let q = (((x & 7) >> 2) + 2 * ((z & 7) >> 2)) as usize;
                let floors = m.surfaces(v(x, 8 * by, z) >> 3).filter_map(|p| p.cell(q));
                for (floor, (h, _)) in floors.zip(m.surface(v(x, 8 * by, z))) {
                    // The cell's lowest layer holds the columns' water,
                    // not the world's.
                    let p = v(x, 8 * by + floor, z);
                    assert!(t.core.columns.is_wet(p), "{p} drawn but dry");
                    assert_ne!(t.w.get_voxel(0, p), water(), "{p} is the world's water");
                    // Never above the highest level of the cell and the
                    // eight around it.
                    let hi = (-1..=1)
                        .flat_map(|dz| (-1..=1).map(move |dx| v(4 * dx, 0, 4 * dz)))
                        .filter_map(|o| t.core.columns.level_at(p + o))
                        .max();
                    assert!(
                        hi.is_some_and(|hi| h <= hi as f32 / F as f32 + 1.0 / HEIGHT_FIX as f32),
                        "{p}: a surface at {h} above every level around it ({hi:?})"
                    );
                    drawn += 1;
                }
            }
        }
    }
    println!("{drawn} column surfaces drawn");
    assert!(drawn > 100, "{drawn} column surfaces drawn");
}

#[test]
fn water_at_rest_and_an_empty_world_draw_nothing() {
    // A pool at rest is a body: world voxels, nothing to draw.
    let mut t = T::new(&[(v(-16, -8, -16), v(16, 0, 16), water())], 2);
    for _ in 0..4 {
        t.tick();
    }
    assert_eq!(draw_core(&t), MovingWater::default());
    let mut t = T::new(&[], 2);
    t.tick();
    assert_eq!(draw_core(&t), MovingWater::default());
    // Through the simulation.
    let materials = lithium_core::testutil::palette();
    let mut sim = crate::water::WaterSim::new(Default::default(), &materials);
    let mut out = MovingWater::default();
    sim.present(&mut out);
    assert_eq!(out, MovingWater::default());
}

#[test]
fn a_snapshot_built_again_stands_still() {
    // Built twice from one snapshot, every corner's height a tick before
    // is its height now: the renderer's blend moves nothing.
    let t = gate();
    let mut work = CorePresent::default();
    let still = |work: &CorePresent| {
        work.heights()
            .iter()
            .all(|(_, p)| (0..9).all(|k| p.corner(k).0 == p.corner(k).1))
    };
    t.core.present_pages(FOAM2, &mut work, false);
    assert!(!work.heights().is_empty());
    assert!(!still(&work), "new spans rise from their floors");
    t.core.present_pages(FOAM2, &mut work, false);
    assert!(still(&work), "built again: still");
    t.core.present_pages(FOAM2, &mut work, true);
    assert!(still(&work), "and in groups");
}

#[test]
fn a_snapshot_built_again_for_a_new_look_blends_as_its_first_build() {
    // Rebuilding the tick's snapshot when the look changes:
    // it must blend from the snapshot before, not from itself.
    let mut t = gate();
    let (mut once, mut twice) = (CorePresent::default(), CorePresent::default());
    for work in [&mut once, &mut twice] {
        t.core.present_pages(FOAM2, work, false);
    }
    t.tick();
    for work in [&mut once, &mut twice] {
        t.core.present_pages(FOAM2, work, false);
    }
    let first = once.heights().to_vec();
    twice.again();
    t.core.present_pages(FOAM2, &mut twice, false);
    assert_eq!(twice.heights(), first, "built again: the same blend");
    t.core.present_pages(FOAM2, &mut once, false);
    assert_ne!(once.heights(), first, "without: it stands still");
}

#[test]
fn the_pages_do_not_depend_on_the_groups() {
    use crate::water::core::column::geom::TILE;
    let cells = (TILE * TILE) as u64;
    for seed in 0..20u64 {
        let mut n = 0u64;
        let mut rand = |m: u64| {
            n += 1;
            lithium_core::hash::mix64(seed << 32 ^ n) % m
        };
        let mut spans = Vec::new();
        for tz in -1..1 {
            for tx in -1..1 {
                for cell in 0..cells as u8 {
                    if rand(3) == 0 {
                        continue;
                    }
                    let mut floor = rand(24) as i32 - 12;
                    for _ in 0..1 + rand(2) {
                        // Deep spans cross several bricks (a drained lake's).
                        let deep = rand(4) == 0;
                        let layers = 1 + rand(if deep { 40 } else { 6 }) as usize;
                        let masks: Vec<u16> = (0..layers)
                            .map(|_| match rand(if deep { 12 } else { 3 }) {
                                0 => rand(1 << 16) as u16 | 1,
                                _ => u16::MAX,
                            })
                            .collect();
                        let level = floor as i64 * F + rand(layers as u64 * F as u64 + 1) as i64;
                        let speed = rand(4) as f32;
                        spans.push(span((tz, tx), cell, floor, &masks, level, [speed, 0.5]));
                        floor += layers as i32 + 1 + rand(3) as i32;
                    }
                }
            }
        }
        // In parallel groups of tiles too.
        for (foam2, groups) in [(FOAM2, 3), (0.0, 7)] {
            let (mut one, mut many) = (CorePresent::default(), CorePresent::default());
            build(&spans, &[], foam2, &mut one, 1);
            build(&spans, &[], foam2, &mut many, groups);
            assert!(!one.heights().is_empty());
            assert_eq!(
                one.heights(),
                many.heights(),
                "seed {seed}, {groups} groups"
            );
            assert_eq!(one.steep(), many.steep(), "seed {seed}, {groups} groups");
        }
    }
}

/// Global level 0 brick `b` of the chunks `(i % 64, 0, i / 64)`: the
/// `i`-th chunk's brick `b`.
pub(super) fn brick_in(i: usize, b: usize) -> IVec3 {
    let c = IVec3::new((i % 64) as i32, 0, (i / 64) as i32);
    c * 8 + brick_coord(b).as_ivec3()
}

/// A height page told apart by `tag`, with a surface over cell 0.
pub(super) fn tagged(tag: i32) -> HeightPage {
    let mut p = HeightPage::default();
    p.set_corner(0, tag, tag);
    p.set_cell(0, 0);
    p
}

#[test]
fn the_layout_links_a_brick_s_height_pages_in_order() {
    // Three pages in one brick, one in a brick of another chunk.
    let (a, b) = (v(-3, 1, 2), v(13, -4, 6));
    let mut heights = vec![
        (brick_key(a), tagged(1)),
        (brick_key(a), tagged(2)),
        (brick_key(a), tagged(3)),
        (brick_key(b), tagged(4)),
    ];
    heights.sort_by_key(|e| e.0);
    let mut m = MovingWater::default();
    assert_eq!(fill_grid(&mut m, &heights, &[]), 0);
    assert_eq!((m.height_count(), m.fall_count()), (4, 0));
    let tags = |gb: IVec3| -> Vec<i32> { m.surfaces(gb).map(|p| p.corner(0).0).collect() };
    assert_eq!(tags(a), [1, 2, 3], "chain order");
    assert_eq!(tags(b), [4]);
    assert!(tags(a + IVec3::X).is_empty() && tags(v(500, 0, 0)).is_empty());
    // The grid's entry names the first page, each page the next.
    let c = (a >> 3i32) - m.origin;
    let d = m.dims.as_ivec3();
    let table = m.grid[(c.x + d.x * (c.y + d.y * c.z)) as usize];
    assert_ne!(table, 0);
    let l = a & 7;
    let first = m.grid
        [m.cells() + (table as usize - 1) * BRICK_VOXELS + (l.x + 8 * l.y + 64 * l.z) as usize];
    assert_eq!(m.height(first).corner(0).0, 1);
    let second = m.height(first).next();
    assert_eq!(m.height(second).corner(0).0, 2);
    assert_eq!(
        m.height(m.height(second).next()).next(),
        0,
        "the chain ends"
    );
    assert!(m.surfaces(a).all(|p| p.fall() == 0));
    let (lo, hi) = (a.min(b) * 8, (a.max(b) + 1) * 8);
    assert_eq!(m.bounds, Some((lo, hi)));
}

#[test]
fn the_layout_never_exceeds_its_height_pages() {
    // 4 pages a brick in 64 full chunks: just the limit.
    let mut heights = Vec::with_capacity(MOVING_MAX_HEIGHTS + 1);
    for i in 0..MOVING_MAX_HEIGHTS / 4 {
        let gb = brick_in(i / BRICK_VOXELS, i % BRICK_VOXELS);
        heights.extend((0..4).map(|j| (brick_key(gb), tagged(j))));
    }
    let n = heights.len();
    assert_eq!(n, MOVING_MAX_HEIGHTS);
    heights.push((brick_key(brick_in(64, 0)), tagged(9)));
    heights.sort_by_key(|e| e.0);
    let mut m = MovingWater::default();
    assert_eq!(fill_grid(&mut m, &heights[..n], &[]), 0, "at the limit");
    assert_eq!(m.height_count(), MOVING_MAX_HEIGHTS);
    // One over: none without a window, all but the last with one.
    let mut m = MovingWater::default();
    assert_eq!(fill_grid(&mut m, &heights, &[]), n + 1);
    assert_eq!(m, MovingWater::default());
    let window = Some((IVec3::ZERO, IVec3::new(63, 0, 63)));
    assert_eq!(fill_grid_within(&mut m, &heights, &[], window), 1);
    assert_eq!(m.height_count(), MOVING_MAX_HEIGHTS);
    assert!(m.surfaces(brick_in(64, 0)).next().is_none());
}

#[test]
fn the_layout_never_exceeds_its_tables() {
    // A brick in each of one more chunk than there are tables.
    let heights: Vec<(BrickKey, HeightPage)> = {
        let mut h: Vec<_> = (0..=MOVING_MAX_TABLES)
            .map(|i| (brick_key(brick_in(i, 0)), tagged(1)))
            .collect();
        h.sort_by_key(|e| e.0);
        h
    };
    let n = heights.len();
    let tables = |m: &MovingWater| (m.grid.len() - m.cells()) / BRICK_VOXELS;
    let mut m = MovingWater::default();
    assert_eq!(fill_grid(&mut m, &heights[..n - 1], &[]), 0, "at the limit");
    assert_eq!(tables(&m), MOVING_MAX_TABLES);
    let mut m = MovingWater::default();
    assert_eq!(fill_grid(&mut m, &heights, &[]), n, "none without a window");
    assert_eq!(m, MovingWater::default());
    let window = Some((IVec3::ZERO, IVec3::new(63, 0, 64)));
    assert_eq!(fill_grid_within(&mut m, &heights, &[], window), 1);
    assert_eq!(tables(&m), MOVING_MAX_TABLES);
    assert_eq!(m.height_count(), MOVING_MAX_TABLES);
    assert!(m.cells() <= MOVING_MAX_CHUNKS);
}
