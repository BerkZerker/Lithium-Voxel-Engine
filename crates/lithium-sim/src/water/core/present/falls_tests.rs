//! The falls' presentation: a stream draws white pieces of its arc on the
//! fall pages of the bricks it passes, and the layout chains a brick's fall
//! pages from its first height page (a brick with only falls gets an empty
//! one) within the fixed sizes and the window. The pieces' own rules are
//! `sheets/tests.rs`'s.

use glam::{DVec3, IVec3, Vec3};
use lithium_core::consts::BRICK_VOXELS;
use lithium_core::materials::AIR;
use lithium_core::water::{FallPage, FallSegment, HeightPage, MOVING_MAX_FALLS, MovingWater};

use super::tests::{FOAM2, brick_in, draw, draw_core, draw_foam, span, tagged, tops};
use super::{CorePresent, FOAM, build};
use crate::state::{BrickKey, brick_key, brick_of};
use crate::water::core::flow::ArcFlow;
use crate::water::core::tests::{F, T, stone, v, water};
use crate::water::present::{fill_grid, fill_grid_within};

/// Every fall segment `m` draws with its brick, brick by brick over its
/// bounds, each brick's in chain order.
fn segments(m: &MovingWater) -> Vec<(IVec3, FallSegment)> {
    let Some((lo, hi)) = m.bounds else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for z in lo.z >> 3..hi.z >> 3 {
        for y in lo.y >> 3..hi.y >> 3 {
            for x in lo.x >> 3..hi.x >> 3 {
                let gb = IVec3::new(x, y, z);
                for p in m.fall_pages(gb) {
                    out.extend((0..p.len()).map(|i| (gb, p.segment(i).expect("held"))));
                }
            }
        }
    }
    out
}

/// A sheet from `from` at `vel` (voxels a second) over `start..end`
/// seconds, two voxels wide, hash `hash`.
fn sheet(from: DVec3, vel: Vec3, (start, end): (f32, f32), hash: u8) -> ArcFlow {
    ArcFlow {
        from,
        vel,
        gravity: 9.81 * 16.0,
        width: 2.0,
        start,
        end,
        thick: [2.0, 1.0],
        vertical: false,
        hash,
    }
}

#[test]
fn a_stream_draws_white_pieces_of_its_arc() {
    let a = sheet(
        DVec3::new(2.5, 12.5, 3.5),
        Vec3::new(16.0, 0.0, 0.0),
        (0.0, 0.25),
        5,
    );
    let m = draw(&[], &[a]);
    let segs = segments(&m);
    assert!(segs.len() >= 3, "{segs:?}");
    for &(gb, s) in &segs {
        assert_eq!((s.foam, s.stream), (FOAM, 5), "a falling sheet is white");
        // Along the arc where its water is, at the inner face of the
        // voxels it stacks there: the page's steps of a sixteenth of a
        // voxel and 1/512 s.
        for (p, t) in [(s.p0, s.t0), (s.p1, s.t1)] {
            let at = a.at(f64::from(t)) + crate::water::core::sheets::offset(&a);
            let p = (gb * 8).as_dvec3() + p.as_dvec3();
            assert!((p - at).length() < 0.1, "{p} off the arc's {at}");
        }
        assert!(tops(&m, gb * 8).is_empty(), "no surface");
    }
    // Each brick with falling water has one empty height page naming them.
    let mut bricks: Vec<IVec3> = segs.iter().map(|e| e.0).collect();
    bricks.dedup();
    assert_eq!(m.height_count(), bricks.len());
    assert!(m.fall_count() >= bricks.len());
    // A liquid without foam: its falling sheet is clear.
    let clear = draw_foam(&[], &[a], 0.0);
    assert!(segments(&clear).iter().all(|e| e.1.foam == 0));
}

#[test]
fn a_stream_draws_pieces_along_its_arc() {
    // fall/tests.rs's tower: a tank 32 voxels up beside a pit 48 deep,
    // its wall slotted over the pit; the fall's front is 15 ticks down.
    let mut t = T::new(
        &[
            (v(-16, -48, -32), v(48, 0, 32), AIR),
            (v(-80, 0, -24), v(-16, 48, 24), stone()),
            (v(-76, 32, -20), v(-20, 48, 20), AIR),
            (v(-76, 32, -20), v(-20, 44, 20), water()),
        ],
        2,
    );
    t.tick();
    t.edit(v(-20, 32, -4), v(-16, 48, 4), AIR);
    for _ in 0..15 {
        t.tick();
    }
    assert!(t.core.stream_fill() > 0, "the water is in flight");
    let m = draw_core(&t);
    let flow = t.core.flow();
    let segs = segments(&m);
    let mut ys = Vec::new();
    for &(gb, s) in &segs {
        assert_eq!(s.foam, FOAM, "a falling sheet is white");
        // Each end on a stream voxel's arc: next to a voxel the
        // simulation's readers see as moving water.
        for p in [s.p0, s.p1] {
            let p = gb * 8 + p.floor().as_ivec3();
            let near = (-1..=1).any(|z| {
                (-1..=1).any(|y| (-1..=1).any(|x| flow.is_moving(p + IVec3::new(x, y, z))))
            });
            assert!(near, "{p} drawn but not on a stream's arc");
            ys.push(p.y);
        }
    }
    // The fall runs from the lip down past the tower's foot.
    let (lo, hi) = (ys.iter().min(), ys.iter().max());
    println!("{} fall segments over y {lo:?}..{hi:?}", segs.len());
    assert!(
        lo.zip(hi).is_some_and(|(lo, hi)| *lo < 0 && hi - lo >= 16),
        "the fall spans {lo:?}..{hi:?}"
    );
}

/// A segment told apart by `tag`.
fn tagged_segment(tag: u8) -> FallSegment {
    FallSegment {
        p0: Vec3::splat(1.0),
        p1: Vec3::splat(2.0),
        half_width: 0.5,
        thick: [1.0; 2],
        round: false,
        foam: 255,
        stream: tag,
        t0: 0.0,
        t1: 0.125,
    }
}

/// A fall page of segments tagged `tags`.
fn fall_page(tags: &[u8]) -> FallPage {
    let mut p = FallPage::default();
    for (i, &t) in tags.iter().enumerate() {
        p.set_segment(i, &tagged_segment(t));
    }
    p
}

/// The tags of the segments on `m`'s fall pages of brick `gb`, a list a
/// page.
fn tags(m: &MovingWater, gb: IVec3) -> Vec<Vec<u8>> {
    m.fall_pages(gb)
        .map(|p| {
            (0..p.len())
                .map(|i| p.segment(i).expect("held").stream)
                .collect()
        })
        .collect()
}

#[test]
fn a_brick_s_fall_pages_chain_from_its_first_height_page() {
    let (a, b) = (v(2, 0, 2), v(3, 0, 2));
    let mut falls = vec![
        (brick_key(b), fall_page(&[2, 3, 4, 5])),
        (brick_key(b), fall_page(&[6])),
        (brick_key(a), fall_page(&[1])),
    ];
    falls.sort_by_key(|e| e.0);
    // Brick b also has two surfaces.
    let heights = vec![(brick_key(b), tagged(7)), (brick_key(b), tagged(8))];
    let mut m = MovingWater::default();
    assert_eq!(fill_grid(&mut m, &heights, &falls), 0);
    assert_eq!((m.height_count(), m.fall_count()), (3, 3));
    // Only falls: one empty page that names them.
    let pa: Vec<HeightPage> = m.surfaces(a).collect();
    assert_eq!(pa.len(), 1);
    assert_ne!(pa[0].fall(), 0);
    assert_eq!(pa[0].next(), 0);
    assert!((0..4).all(|q| pa[0].cell(q).is_none()), "no surface");
    assert_eq!(tags(&m, a), [vec![1]]);
    assert_eq!(
        m.fall_page(pa[0].fall()).segment(0),
        Some(tagged_segment(1))
    );
    assert!(tops(&m, a * 8).is_empty());
    // Surfaces and falls: both kept, the first height page naming the
    // first fall page, which names the next.
    let pb: Vec<HeightPage> = m.surfaces(b).collect();
    assert_eq!(pb.iter().map(|p| p.corner(0).0).collect::<Vec<_>>(), [7, 8]);
    assert_ne!(pb[0].fall(), 0);
    assert_ne!(pb[0].fall(), pa[0].fall());
    assert_eq!(pb[1].fall(), 0);
    assert_eq!(tags(&m, b), [vec![2, 3, 4, 5], vec![6]]);
    let first = m.fall_page(pb[0].fall());
    assert_ne!(first.next(), 0);
    assert_eq!(m.fall_page(first.next()).next(), 0, "the chain ends");
    assert_eq!(tops(&m, b * 8 + v(1, 0, 1)).len(), 2);
    assert!(tags(&m, b + IVec3::X).is_empty());
}

#[test]
fn the_falls_pages_do_not_depend_on_the_groups_and_all_are_laid_out() {
    for seed in 0..12u64 {
        let mut n = 0u64;
        let mut rand = |m: u64| {
            n += 1;
            lithium_core::hash::mix64(seed << 32 ^ n) % m
        };
        let spans: Vec<_> = (0..rand(40))
            .map(|i| {
                let level = 2 * F + rand(4 * F as u64) as i64;
                span((0, i as i32 - 20), 5, 0, &[0xFFFF; 8], level, [1.0, 0.0])
            })
            .collect();
        let arcs: Vec<ArcFlow> = (0..1 + rand(200))
            .map(|i| {
                let from = DVec3::new(
                    rand(120) as f64 - 60.5,
                    rand(48) as f64 + 0.5,
                    rand(120) as f64 - 60.5,
                );
                let speed = rand(60) as f32 - 30.0;
                let vel = match rand(2) {
                    0 => Vec3::new(speed, 0.0, 0.0),
                    _ => Vec3::new(0.0, 0.0, speed),
                };
                let start = rand(10) as f32 / 30.0;
                let end = start + rand(30) as f32 / 30.0;
                sheet(from, vel, (start, end), i as u8)
            })
            .collect();
        for (foam2, groups) in [(FOAM2, 3), (0.0, 7), (FOAM2, 64)] {
            let (mut one, mut many) = (CorePresent::default(), CorePresent::default());
            build(&spans, &arcs, foam2, &mut one, 1);
            build(&spans, &arcs, foam2, &mut many, groups);
            assert!(!one.falls().is_empty());
            assert_eq!(one.falls(), many.falls(), "seed {seed}, {groups} groups");
            assert_eq!(
                one.heights(),
                many.heights(),
                "seed {seed}, {groups} groups"
            );
            // Every page laid out, each brick's chain as built.
            let mut m = MovingWater::default();
            assert_eq!(fill_grid(&mut m, many.heights(), many.falls()), 0);
            assert_eq!(m.fall_count(), many.falls().len());
            let fall_foam = if foam2 > 0.0 { FOAM } else { 0 };
            let mut at = 0;
            while at < many.falls().len() {
                let k = many.falls()[at].0;
                let built: Vec<FallPage> = many.falls()[at..]
                    .iter()
                    .take_while(|e| e.0 == k)
                    .map(|e| e.1)
                    .collect();
                at += built.len();
                let laid: Vec<FallPage> = m.fall_pages(brick_of(&k)).collect();
                assert_eq!(laid.len(), built.len(), "seed {seed}");
                for (l, b) in laid.iter().zip(&built) {
                    assert_eq!(l.0[..20], b.0[..20], "seed {seed}");
                    assert!(
                        (0..l.len()).all(|i| l.segment(i).is_some_and(|s| s.foam == fall_foam))
                    );
                }
            }
        }
    }
}

/// Moving water spanning more than the grid's chunks is
/// drawn inside the level 0 window instead of not at all, and the clip is
/// counted.
#[test]
fn moving_water_too_spread_out_is_drawn_inside_the_window() {
    let far = v(300 * 64, 0, 300 * 64);
    // A block of placed water a voxel across starting to fall, near and
    // far: each in one brick.
    let block = |x: f64, z: f64| ArcFlow {
        vel: Vec3::ZERO,
        width: 1.0,
        thick: [1.0; 2],
        vertical: true,
        ..sheet(DVec3::new(x, 4.5, z), Vec3::ZERO, (0.0, 0.0), 1)
    };
    let arcs = [
        block(5.5, 5.5),
        block(f64::from(far.x) + 5.5, f64::from(far.z) + 5.5),
    ];
    let near = span((0, 0), 9, 0, &[0xFFFF; 4], 2 * F, [0.0, 0.0]);
    let mut work = CorePresent::default();
    build(&[near], &arcs, FOAM2, &mut work, 1);
    // Two bricks of falling water, each with a height page (the far
    // one's empty, the near one's the span's surface) and a fall page: 4
    // pages.
    assert_eq!(work.falls().len(), 2);
    let pages = 4;
    let mut out = MovingWater::default();
    let left = fill_grid(&mut out, work.heights(), work.falls());
    assert_eq!(left, pages, "too spread out: none without a window");
    assert_eq!(out, MovingWater::default());
    let mut out = MovingWater::default();
    let window = (IVec3::splat(-2), IVec3::splat(1));
    let left = fill_grid_within(&mut out, work.heights(), work.falls(), Some(window));
    assert_eq!(left, 2, "the far brick's pages are left out");
    assert_eq!(
        out.fall_pages(IVec3::ZERO).count(),
        1,
        "the near water is drawn"
    );
    assert_eq!(tops(&out, v(5, 0, 5)), [(2.0, 0.0)]);
    assert_eq!(out.fall_pages(far >> 3).count(), 0);
    // A window itself too spread out: nothing.
    let mut out = MovingWater::default();
    let window = (IVec3::splat(-2), far >> 6);
    let left = fill_grid_within(&mut out, work.heights(), work.falls(), Some(window));
    assert_eq!((left, out.dims), (pages, glam::UVec3::ZERO));
}

#[test]
fn the_layout_never_exceeds_its_fall_pages() {
    let page = fall_page(&[1]);
    let mut falls: Vec<(BrickKey, FallPage)> = (0..=MOVING_MAX_FALLS)
        .map(|i| {
            (
                brick_key(brick_in(i / BRICK_VOXELS, i % BRICK_VOXELS)),
                page,
            )
        })
        .collect();
    falls.sort_by_key(|e| e.0);
    let n = falls.len();
    let mut m = MovingWater::default();
    // Each brick of only falls also takes an empty height page.
    assert_eq!(
        fill_grid(&mut m, &[], &falls),
        2 * n,
        "none without a window"
    );
    assert_eq!(m, MovingWater::default());
    let window = Some((IVec3::ZERO, IVec3::new(63, 0, 63)));
    assert_eq!(fill_grid_within(&mut m, &[], &falls, window), 2);
    assert_eq!(m.fall_count(), MOVING_MAX_FALLS);
    assert_eq!(
        m.height_count(),
        MOVING_MAX_FALLS,
        "nor the last's empty page"
    );
    let last = brick_in(
        MOVING_MAX_FALLS / BRICK_VOXELS,
        MOVING_MAX_FALLS % BRICK_VOXELS,
    );
    assert_eq!(m.fall_pages(last).count(), 0);
    assert_eq!(tags(&m, brick_in(0, 0)), [vec![1]]);

    // A brick whose chain crosses the limit keeps what fits of it.
    let mut falls: Vec<(BrickKey, FallPage)> = (0..MOVING_MAX_FALLS - 1)
        .map(|i| {
            (
                brick_key(brick_in(i / BRICK_VOXELS, i % BRICK_VOXELS)),
                page,
            )
        })
        .collect();
    let i = MOVING_MAX_FALLS - 1;
    let long = brick_in(i / BRICK_VOXELS, i % BRICK_VOXELS);
    for tag in [2, 3, 4] {
        falls.push((brick_key(long), fall_page(&[tag])));
    }
    falls.sort_by_key(|e| e.0);
    let mut m = MovingWater::default();
    assert_eq!(
        fill_grid_within(&mut m, &[], &falls, window),
        2,
        "two of its pages"
    );
    assert_eq!(m.fall_count(), MOVING_MAX_FALLS);
    assert_eq!(
        tags(&m, long),
        [vec![2]],
        "its first page, ending the chain"
    );
}
