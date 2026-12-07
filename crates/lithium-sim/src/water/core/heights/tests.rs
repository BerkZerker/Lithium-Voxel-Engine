//! The surface's rules ("The surface") on hand-made snapshots: a flat pool,
//! random fields whose cells meet, a front, a ledge, the heights a build
//! before, groups, a drop's face.

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::IVec3;
use lithium_core::consts::brick_coord;
use lithium_core::water::{HEIGHT_FIX, HEIGHT_FOAM_MAX, HeightPage};

use super::{F, Heights};
use crate::state::{BrickKey, brick_key};
use crate::water::core::column::flow::SpanFlow;
use crate::water::core::column::geom::TILE;
use crate::water::core::column::tile;
use crate::water::core::flow::ArcFlow;
use crate::water::core::present::adjacent::Adjacent;

/// Steps of a voxel in the pages' heights, as i64.
const FIX: i64 = HEIGHT_FIX as i64;

/// A wet span of cell `(cx, cz)` of tile `(tz, tx)` from `floor`, open over
/// `layers` layers, at `level` (fill units).
fn span(t: (i32, i32), (cx, cz): (i32, i32), floor: i32, layers: usize, level: i64) -> SpanFlow {
    open(
        t,
        (cz * TILE + cx) as u8,
        floor,
        vec![u16::MAX; layers],
        level,
    )
}

/// A wet span of cell `cell` of tile `t` from `floor` with `masks`.
fn open(t: (i32, i32), cell: u8, floor: i32, masks: Vec<u16>, level: i64) -> SpanFlow {
    SpanFlow {
        tile: t,
        cell,
        floor,
        masks: Arc::from(masks),
        level,
        vel: [0.0; 2],
    }
}

/// Sort `spans` into the snapshot's key order (tile, cell, floor).
fn sorted(mut spans: Vec<SpanFlow>) -> Vec<SpanFlow> {
    spans.sort_by_key(|s| (s.tile, s.cell, s.floor));
    spans
}

/// Build `h`'s pages of `spans` with foam `foam` each, in `groups`.
fn build(h: &mut Heights, spans: &[SpanFlow], foam: u8, groups: usize) {
    build_with(h, spans, &[], foam, groups);
}

/// [`build`] with the streams `arcs`.
fn build_with(h: &mut Heights, spans: &[SpanFlow], arcs: &[ArcFlow], foam: u8, groups: usize) {
    let mut a = Adjacent::default();
    a.build(spans, None, false);
    h.build_in(spans, &a, &vec![foam; spans.len()], arcs, groups);
}

/// The level 0 brick of key `k`.
fn brick_of(k: BrickKey) -> IVec3 {
    let c = IVec3::new(k.0.2, k.0.1, k.0.0);
    let b = c * 8 + brick_coord(k.1 as usize).as_ivec3();
    assert_eq!(brick_key(b), k);
    b
}

/// A cell's surface on one page: its brick row, the page and its quadrant.
struct Seen {
    by: i32,
    page: HeightPage,
    q: usize,
}

impl Seen {
    /// Corner `c` (`sx + 2 sz` of the cell)'s page corner.
    fn k(&self, c: usize) -> usize {
        let (qx, qz) = (self.q & 1, self.q >> 1);
        (qx + (c & 1)) + 3 * (qz + (c >> 1))
    }

    /// Corner `c`'s heights now and before, HEIGHT_FIX steps from y = 0.
    fn heights(&self, c: usize) -> (i64, i64) {
        let (now, before) = self.page.corner(self.k(c));
        let from = i64::from(self.by) * 8 * FIX;
        (i64::from(now) + from, i64::from(before) + from)
    }

    fn slope(&self, c: usize) -> (i32, i32) {
        self.page.slope(self.k(c))
    }

    /// The cell's lowest layer (from y = 0) and the most foam at its
    /// corners.
    fn cell(&self) -> (i32, u8) {
        let floor = self.page.cell(self.q).expect("a seen cell is set");
        let foam = (0..4).map(|c| self.page.foam(self.k(c))).max();
        (floor + 8 * self.by, foam.unwrap_or(0))
    }
}

/// The pages holding the surface of cell `(tile, cell)`, by brick row,
/// with `floor` when it is given.
fn seen(h: &Heights, t: (i32, i32), cell: u8, floor: Option<i32>) -> Vec<Seen> {
    let (x, z) = tile::origin(t, cell);
    let q = (((x >> 2) & 1) + 2 * ((z >> 2) & 1)) as usize;
    let mut out: Vec<Seen> = h
        .pages()
        .iter()
        .filter_map(|&(k, page)| {
            let b = brick_of(k);
            ((b.x, b.z) == (x >> 3, z >> 3) && page.cell(q).is_some()).then_some(Seen {
                by: b.y,
                page,
                q,
            })
        })
        .filter(|s| floor.is_none_or(|f| s.cell().0 == f))
        .collect();
    out.sort_by_key(|s| s.by);
    out
}

/// The brick rows of `s`.
fn rows(s: &[Seen]) -> Vec<i32> {
    s.iter().map(|s| s.by).collect()
}

/// Pages per brick.
fn chains(h: &Heights) -> BTreeMap<BrickKey, usize> {
    let mut out = BTreeMap::new();
    for (k, _) in h.pages() {
        *out.entry(*k).or_insert(0) += 1;
    }
    out
}

/// The cell at `(cx, cz)` of tile (0, 0).
fn c(cx: i32, cz: i32) -> u8 {
    (cz * TILE + cx) as u8
}

#[test]
fn a_flat_pool_is_level_and_its_inner_cells_show_only_their_surface() {
    // 4 x 4 cells, walls around; a level 20.5 voxels up (brick row 2).
    let level = 20 * F + F / 2;
    let mut spans = Vec::new();
    for cz in 2..6 {
        for cx in 2..6 {
            spans.push(span((0, 0), (cx, cz), 0, 32, level));
        }
    }
    let spans = sorted(spans);
    let mut h = Heights::default();
    build(&mut h, &spans, 0, 1);
    // New, every cell rises from its floor: pages down to it.
    for s in &spans {
        assert_eq!(rows(&seen(&h, s.tile, s.cell, None)), vec![0, 1, 2]);
    }
    // At rest: the inner cells only in the surface's row.
    build(&mut h, &spans, 0, 1);
    let want = level * FIX / F;
    for s in &spans {
        let (cx, cz) = (s.cell as i32 % TILE, s.cell as i32 / TILE);
        let pages = seen(&h, s.tile, s.cell, None);
        let inner = (3..5).contains(&cx) && (3..5).contains(&cz);
        let want_rows = if inner { vec![2] } else { vec![0, 1, 2] };
        assert_eq!(rows(&pages), want_rows, "cell ({cx}, {cz})");
        for p in &pages {
            assert_eq!(p.cell(), (0, 0));
            for c in 0..4 {
                let (now, before) = p.heights(c);
                assert!(
                    (now - want).abs() <= 1,
                    "cell ({cx}, {cz}) corner {c}: {now}"
                );
                assert_eq!(now, before);
                assert_eq!(p.slope(c), (0, 0));
            }
        }
    }
    assert!(chains(&h).values().all(|&n| n == 1));
}

/// A random single-layer field over four tiles: cells present or not,
/// random floors and levels, every face open.
fn field(seed: u64, raise: i64) -> Vec<SpanFlow> {
    let mut n = 0u64;
    let mut rand = |m: u64| {
        n += 1;
        lithium_core::hash::mix64(seed << 32 ^ n) % m
    };
    let mut spans = Vec::new();
    for tz in -1..1 {
        for tx in -1..1 {
            for cell in 0..(TILE * TILE) as u8 {
                if rand(3) == 0 {
                    continue;
                }
                let floor = rand(6) as i32 - 3;
                let level = i64::from(floor) * F + F / 2 + rand(24 * F as u64) as i64 + raise;
                spans.push(open((tz, tx), cell, floor, vec![u16::MAX; 48], level));
            }
        }
    }
    spans
}

#[test]
fn connected_cells_of_a_field_meet_at_their_corners() {
    for seed in 0..12u64 {
        let spans = field(seed, 0);
        let mut h = Heights::default();
        // Twice, so the heights before agree as the heights now do.
        build(&mut h, &spans, 0, 1);
        build(&mut h, &spans, 0, 1);
        // A single layer's cells share their bricks' pages, but for two
        // cells of a brick meeting only at its centre (not connected:
        // each has its own height there).
        for (k, n) in chains(&h) {
            let b = brick_of(k);
            let quads: Vec<usize> = spans
                .iter()
                .map(|s| tile::origin(s.tile, s.cell))
                .filter(|&(x, z)| (x >> 3, z >> 3) == (b.x, b.z))
                .map(|(x, z)| (((x >> 2) & 1) + 2 * ((z >> 2) & 1)) as usize)
                .collect();
            let diagonal = quads == [0, 3] || quads == [1, 2];
            assert!(n == 1 || (n == 2 && diagonal), "seed {seed}: {quads:?}");
        }
        let at = |t: (i32, i32), cell: u8| {
            spans
                .iter()
                .any(|s| (s.tile, s.cell) == (t, cell))
                .then(|| seen(&h, t, cell, None))
        };
        for s in &spans {
            let a = seen(&h, s.tile, s.cell, None);
            assert!(!a.is_empty(), "seed {seed}: every span shows");
            for z_axis in [false, true] {
                let (t, cell) = tile::next_cell(s.tile, s.cell, z_axis);
                let Some(b) = at(t, cell) else {
                    continue;
                };
                // a's +x (+z) corners are b's -x (-z) corners.
                let pairs = match z_axis {
                    false => [(1, 0), (3, 2)],
                    true => [(2, 0), (3, 1)],
                };
                for (ca, cb) in pairs {
                    for pa in &a {
                        let (ha, sa) = (pa.heights(ca), pa.slope(ca));
                        assert_eq!(ha.0, ha.1, "seed {seed}: at rest");
                        for pb in &b {
                            assert_eq!(ha, pb.heights(cb), "seed {seed} rows {} {}", pa.by, pb.by);
                            assert_eq!(sa, pb.slope(cb), "seed {seed}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_front_thins_toward_its_dry_side_and_a_pool_stays_level_at_its_wall() {
    // Falling toward +x, dry past the last cell.
    let levels = [10 * F, 9 * F, 8 * F, 7 * F];
    let spans: Vec<SpanFlow> = (0..4)
        .map(|cx| span((0, 0), (cx, 0), 0, 16, levels[cx as usize]))
        .collect();
    let mut h = Heights::default();
    build(&mut h, &spans, 0, 1);
    let last = seen(&h, (0, 0), c(3, 0), None);
    for p in &last {
        for corner in [1, 3] {
            assert!(p.heights(corner).0 < 7 * FIX, "the front's dry side falls");
        }
        assert!(p.slope(1).0 < 0, "and slopes down toward it");
    }
    // At rest against a wall (+x past the last cell).
    let spans: Vec<SpanFlow> = (0..4)
        .map(|cx| span((0, 0), (cx, 0), 0, 16, 7 * F))
        .collect();
    build(&mut h, &spans, 0, 1);
    for p in &seen(&h, (0, 0), c(3, 0), None) {
        for corner in 0..4 {
            assert_eq!(p.heights(corner).0, 7 * FIX);
            assert_eq!(p.slope(corner), (0, 0));
        }
    }
}

#[test]
fn two_surfaces_in_one_brick_chain_two_pages() {
    // Water 2 voxels deep under a ledge at layer 3, more over it to 6.
    let spans = vec![
        span((0, 0), (1, 1), 0, 3, 2 * F),
        span((0, 0), (1, 1), 4, 10, 6 * F),
    ];
    let mut h = Heights::default();
    build(&mut h, &spans, 255, 1);
    assert_eq!(h.pages().len(), 2);
    assert_eq!(
        h.pages()[0].0,
        h.pages()[1].0,
        "one brick, its pages consecutive"
    );
    let under = seen(&h, (0, 0), c(1, 1), Some(0));
    let over = seen(&h, (0, 0), c(1, 1), Some(4));
    assert_eq!((under.len(), over.len()), (1, 1));
    assert_eq!(under[0].cell(), (0, HEIGHT_FOAM_MAX));
    assert_eq!(over[0].cell(), (4, HEIGHT_FOAM_MAX));
    for c in 0..4 {
        assert_eq!(under[0].heights(c), (2 * FIX, 0));
        assert_eq!(over[0].heights(c), (6 * FIX, 4 * FIX));
    }
    // The first page is the lower span's (snapshot order).
    assert_eq!(h.pages()[0].1, under[0].page);
}

#[test]
fn the_height_before_is_the_last_build_s_and_gone_spans_sink_once() {
    let round = |l: i64| (l * FIX + F / 2).div_euclid(F);
    let (a1, a2) = (5 * F + 300, 14 * F + 100);
    let first = sorted(vec![
        span((0, 0), (1, 1), 0, 24, a1),
        span((0, 0), (5, 5), 0, 24, 3 * F),
    ]);
    let second = sorted(vec![
        span((0, 0), (1, 1), 0, 24, a2),
        span((0, 0), (3, 7), 2, 24, 6 * F),
    ]);
    let mut h = Heights::default();
    build(&mut h, &first, 0, 1);
    for p in seen(&h, (0, 0), c(1, 1), None) {
        assert_eq!(p.heights(0), (round(a1), 0), "new: from the floor");
    }
    build(&mut h, &second, 0, 1);
    let a = seen(&h, (0, 0), c(1, 1), None);
    assert_eq!(rows(&a), vec![0, 1], "now in row 1, before in row 0");
    for p in &a {
        for c in 0..4 {
            assert_eq!(p.heights(c), (round(a2), round(a1)));
        }
    }
    for p in seen(&h, (0, 0), c(3, 7), None) {
        assert_eq!(p.heights(0), (round(6 * F), 2 * FIX), "new: from its floor");
    }
    let ghost = seen(&h, (0, 0), c(5, 5), None);
    assert_eq!(rows(&ghost), vec![0], "gone: drawn once more");
    for c in 0..4 {
        assert_eq!(ghost[0].heights(c), (0, 3 * FIX), "sinking to its floor");
        assert_eq!(ghost[0].slope(c), (0, 0));
    }
    assert_eq!(ghost[0].cell(), (0, 0));
    build(&mut h, &second, 0, 1);
    assert!(seen(&h, (0, 0), c(5, 5), None).is_empty(), "and not again");
    for p in seen(&h, (0, 0), c(1, 1), None) {
        assert_eq!(p.heights(0), (round(a2), round(a2)));
    }
    h.reset();
    build(&mut h, &second, 0, 1);
    for p in seen(&h, (0, 0), c(1, 1), None) {
        assert_eq!(p.heights(0).1, 0, "after a reset all are new");
    }
    for p in seen(&h, (0, 0), c(3, 7), None) {
        assert_eq!(p.heights(0).1, 2 * FIX);
    }
}

/// A random field over 16 tiles, cells of one to two stacked spans with
/// random masks (as `adjacent.rs`'s test).
fn stacked(seed: u64) -> Vec<SpanFlow> {
    let mut n = 0u64;
    let mut rand = |m: u64| {
        n += 1;
        lithium_core::hash::mix64(seed << 32 ^ n) % m
    };
    let mut spans = Vec::new();
    for tz in -2..2 {
        for tx in -2..2 {
            for cell in 0..(TILE * TILE) as u8 {
                if rand(4) == 0 {
                    continue;
                }
                let mut floor = rand(4) as i32 - 2;
                for _ in 0..1 + rand(2) {
                    let layers = 1 + rand(10) as usize;
                    let masks: Vec<u16> =
                        (0..layers).map(|_| rand(1 << 16) as u16 | 0x0FF0).collect();
                    let level = floor as i64 * F + rand(layers as u64 * F as u64) as i64;
                    spans.push(open((tz, tx), cell, floor, masks, level));
                    floor += layers as i32 + 1;
                }
            }
        }
    }
    spans
}

#[test]
fn the_pages_do_not_depend_on_the_groups() {
    let snapshots = [stacked(1), stacked(2), stacked(3)];
    assert!(snapshots[0].len() > 1000);
    let mut one = Heights::default();
    let mut many = Heights::default();
    for (i, spans) in snapshots.iter().enumerate() {
        build(&mut one, spans, 40, 1);
        build(&mut many, spans, 40, 7);
        assert_eq!(one.pages(), many.pages(), "snapshot {i}");
        assert!(
            one.pages().windows(2).all(|w| w[0].0 <= w[1].0),
            "key order"
        );
    }
    assert!(chains(&one).values().any(|&n| n > 1), "some bricks chain");
}

#[test]
fn a_drop_s_face_is_covered_down_to_the_lower_neighbour() {
    // Two columns of cells up at 30 voxels (row 3), two down at 12 (row
    // 1), over a floor at 0; cell (1, 1) has the upper ones on three
    // sides and a lower one across +x.
    let cells = |drop: bool| {
        let mut spans = Vec::new();
        for cz in 0..3 {
            for cx in 0..4 {
                let level = if drop && cx >= 2 { 12 * F } else { 30 * F };
                spans.push(span((0, 0), (cx, cz), 0, 40, level));
            }
        }
        sorted(spans)
    };
    let mut h = Heights::default();
    for drop in [false, true] {
        h.reset();
        build(&mut h, &cells(drop), 0, 1);
        build(&mut h, &cells(drop), 0, 1);
        let want = if drop { vec![1, 2, 3] } else { vec![3] };
        assert_eq!(rows(&seen(&h, (0, 0), c(1, 1), None)), want, "drop {drop}");
    }
}

mod lips;
