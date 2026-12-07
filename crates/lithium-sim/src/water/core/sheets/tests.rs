//! The falls' pieces and pages (the pieces): they lie on the parabola,
//! nearly straight and short, follow each other, reach every brick their
//! box reaches and no other, chain past a page, and do not depend on the
//! groups.

use std::collections::BTreeSet;

use glam::{DVec3, IVec3, Vec3};
use lithium_core::water::{FALL_FIX, FALL_SEGMENTS, FallPage, FallSegment};

use super::{MARGIN, PIECE, SAGITTA, Sheets, cut, offset};
use crate::state::{BrickKey, brick_key, brick_of};
use crate::water::core::flow::ArcFlow;

/// Gravity, voxels a second squared.
const G: f32 = 9.81 * 16.0;

/// A sheet from `from` at `vel` (voxels a second) over `start..end`
/// seconds, `width` across, `thick` thick at its ends.
fn sheet(from: DVec3, vel: Vec3, (start, end): (f32, f32), width: f32, thick: [f32; 2]) -> ArcFlow {
    ArcFlow {
        from,
        vel,
        gravity: G,
        width,
        start,
        end,
        thick,
        vertical: false,
        hash: 7,
    }
}

/// A vertical stream from `from` at `vy`, a square `side` across.
fn column(from: DVec3, vy: f32, (start, end): (f32, f32), side: f32) -> ArcFlow {
    ArcFlow {
        vel: Vec3::new(0.0, vy, 0.0),
        thick: [side; 2],
        vertical: true,
        hash: 9,
        ..sheet(from, Vec3::ZERO, (start, end), side, [side; 2])
    }
}

/// The pieces of `a`: times and end points.
fn pieces(a: &ArcFlow) -> Vec<(f64, f64, DVec3, DVec3)> {
    let mut out = Vec::new();
    cut(a, |t0, t1, p, q| out.push((t0, t1, p, q)));
    out
}

/// The test arcs: a slow and a fast sheet, a long drop, a jet straight
/// down, a resting column of placed water and one just poured.
fn arcs() -> Vec<ArcFlow> {
    vec![
        sheet(
            DVec3::new(0.5, 40.5, 3.5),
            Vec3::new(20.0, 0.0, 0.0),
            (0.05, 1.2),
            4.0,
            [3.0, 1.2],
        ),
        sheet(
            DVec3::new(-9.5, 12.5, -20.25),
            Vec3::new(0.0, 0.0, -240.0),
            (0.0, 0.6),
            2.0,
            [1.0, 1.0],
        ),
        sheet(
            DVec3::new(1e5 + 0.5, 300.5, -7.5),
            Vec3::new(-2.0, 0.0, 0.0),
            (0.5, 3.0),
            1.0,
            [12.0, 2.0],
        ),
        column(DVec3::new(4.5, 30.0, 4.5), -16.0, (0.0, 0.9), 3.0),
        column(DVec3::new(-30.5, 8.0, 0.5), 0.0, (0.4, 0.4), 4.0),
        column(DVec3::new(10.5, 20.0, -3.5), 0.0, (0.0, 0.0), 4.0),
        sheet(
            DVec3::new(64.5, 7.5, 64.5),
            Vec3::new(0.0, 0.0, 30.0),
            (0.0, 0.0),
            2.0,
            [2.0, 2.0],
        ),
    ]
}

/// The largest distance from the arc to the chord between `t0` and `t1`.
fn sagitta(a: &ArcFlow, t0: f64, t1: f64) -> f64 {
    let (p, q) = (a.at(t0), a.at(t1));
    (0..=64)
        .map(|i| {
            let x = a.at(t0 + (t1 - t0) * f64::from(i) / 64.0);
            let d = q - p;
            let s = ((x - p).dot(d) / d.length_squared().max(1e-12)).clamp(0.0, 1.0);
            (x - (p + d * s)).length()
        })
        .fold(0.0, f64::max)
}

#[test]
fn the_pieces_lie_on_the_parabola_short_and_nearly_straight() {
    for a in arcs() {
        let ps = pieces(&a);
        assert!(!ps.is_empty(), "{a:?}");
        // The stretch, in order, each piece starting where the last ended
        // (from the exit when the stream is pouring now).
        let pace = a.speed(f64::from(a.end)).max((f64::from(G) / 2.0).sqrt());
        let start = if a.pouring() { 0.0 } else { f64::from(a.start) };
        let short = (f64::from(a.end) - start) * pace < 1.0;
        if !short {
            assert_eq!(ps[0].0, start, "{a:?}");
            assert_eq!(ps[ps.len() - 1].1, f64::from(a.end), "{a:?}");
        }
        for w in ps.windows(2) {
            assert_eq!(
                (w[0].1, w[0].3),
                (w[1].0, w[1].2),
                "consecutive pieces meet"
            );
        }
        for &(t0, t1, p, q) in &ps {
            assert!(t1 > t0);
            // On the parabola: from + v t - g t² / 2.
            for (t, x) in [(t0, p), (t1, q)] {
                let v = a.vel.as_dvec3();
                let want = a.from + v * t - DVec3::Y * (f64::from(G) * t * t / 2.0);
                assert!((x - want).length() < 1e-9, "{x} against {want}");
            }
            assert!(
                (q - p).length() <= PIECE + 1e-6,
                "a piece {} long",
                (q - p).length()
            );
            let s = sagitta(&a, t0, t1);
            assert!(s <= SAGITTA + 1e-6, "a piece strays {s} from its arc");
        }
        // A stretch shorter than a voxel of travel is drawn a voxel long.
        if short {
            assert_eq!(ps.len(), 1);
            let (_, _, p, q) = ps[0];
            assert!(
                ((q - p).length() - 1.0).abs() < 0.05,
                "{}",
                (q - p).length()
            );
        }
    }
    // The long drop takes many pieces, the slow sheet's first ones are
    // bent short (the sagitta), not long.
    assert!(pieces(&arcs()[2]).len() > 40);
    let slow = pieces(&arcs()[0]);
    assert!((slow[0].3 - slow[0].2).length() < 4.0, "{slow:?}");
}

/// Every segment on `pages` with its brick (global voxels), in order.
fn segments(pages: &[(BrickKey, FallPage)]) -> Vec<(IVec3, FallSegment)> {
    let mut out = Vec::new();
    for (k, p) in pages {
        assert!(!p.is_empty(), "no empty page");
        assert_eq!(p.next(), 0, "the links are the layout's");
        for i in 0..p.len() {
            out.push((brick_of(k), p.segment(i).expect("filled from the first")));
        }
    }
    out
}

/// The box of a piece's corners, worked out apart from `reach`: an end's
/// are half the width to either side across the stream (level), and from
/// there its thickness out along the sheet's normal (square to the arc);
/// a vertical stream's end is a level disc.
fn corners(a: &ArcFlow, times: [f64; 2], ends: [DVec3; 2], thick: [f32; 2]) -> (DVec3, DVec3) {
    let hw = f64::from(a.width) / 2.0;
    let mut all = Vec::new();
    for i in 0..2 {
        if a.vertical {
            all.push(ends[i] + DVec3::new(hw, 0.0, hw));
            all.push(ends[i] - DVec3::new(hw, 0.0, hw));
            continue;
        }
        let v = a.vel.as_dvec3() - DVec3::Y * (f64::from(a.gravity) * times[i]);
        let across = DVec3::new(-v.z, 0.0, v.x).normalize();
        let normal = across.cross(v).normalize();
        assert!(
            normal.y >= 0.0,
            "outward is the side the arc bends away from"
        );
        for side in [-hw, hw] {
            for out in [0.0, f64::from(thick[i])] {
                all.push(ends[i] + across * side + normal * out);
            }
        }
    }
    let lo = all.iter().copied().fold(DVec3::MAX, DVec3::min);
    (lo, all.iter().copied().fold(DVec3::MIN, DVec3::max))
}

/// What a page holds of `x`: rounded to its steps.
fn rounded(x: Vec3) -> Vec3 {
    (x * FALL_FIX).round() / FALL_FIX
}

#[test]
fn every_brick_a_piece_reaches_gets_it_and_no_other() {
    let arcs = arcs();
    let mut sheets = Sheets::default();
    sheets.build(&arcs, 255, 1);
    let pages = sheets.pages();
    assert!(
        pages.windows(2).all(|w| w[0].0 <= w[1].0),
        "brick key order"
    );
    let got = segments(pages);
    // Per piece (arc, index): the bricks holding it.
    let mut want = BTreeSet::new();
    let mut have = BTreeSet::new();
    for (ai, a) in arcs.iter().enumerate() {
        for (pi, (t0, t1, p, q)) in pieces(a).into_iter().enumerate() {
            let hw = a.width / 2.0;
            let thick = match a.vertical {
                true => [0.0; 2],
                false => [a.thickness(t0), a.thickness(t1)],
            };
            let (p, q) = (p + offset(a), q + offset(a));
            let (lo, hi) = corners(a, [t0, t1], [p, q], thick);
            let (lo, hi) = (lo - MARGIN, hi + MARGIN);
            // Bricks around the box; reached when the box overlaps the
            // brick's inside.
            let (b0, b1) = (
                (lo / 8.0).floor().as_ivec3() - 1,
                (hi / 8.0).floor().as_ivec3() + 1,
            );
            for z in b0.z..=b1.z {
                for y in b0.y..=b1.y {
                    for x in b0.x..=b1.x {
                        let o = (IVec3::new(x, y, z) * 8).as_dvec3();
                        let reach = (lo.cmplt(o + 8.0) & hi.cmpgt(o)).all();
                        if reach {
                            want.insert((brick_key(IVec3::new(x, y, z)), ai, pi));
                        }
                    }
                }
            }
            // The segments that are this piece: its end points (as the
            // page rounds them), widths and times.
            for &(b, s) in &got {
                let o = (b * 8).as_dvec3();
                let same = s.p0 == rounded((p - o).as_vec3())
                    && s.p1 == rounded((q - o).as_vec3())
                    && s.stream == a.hash
                    && (s.t0 - t0 as f32).abs() <= 1.0 / 1024.0 + 1e-6
                    && (s.t1 - t1 as f32).abs() <= 1.0 / 1024.0 + 1e-6;
                if same {
                    assert_eq!(s.foam, 255);
                    assert!((s.half_width - hw).abs() <= 1.0 / 16.0, "{s:?}");
                    assert_eq!(s.round, a.vertical);
                    for e in 0..2 {
                        assert!((s.thick[e] - thick[e]).abs() <= 1.0 / 8.0, "{s:?}");
                    }
                    have.insert((brick_key(b), ai, pi));
                }
            }
        }
    }
    assert_eq!(have, want, "the bricks each piece reaches");
    assert_eq!(got.len(), want.len(), "and nothing else");
    // A brick's pieces in order: by stream, then along it.
    let mut last: Option<(BrickKey, usize, usize)> = None;
    for k in &want {
        if let Some(l) = last
            && l.0 == k.0
        {
            assert!((l.1, l.2) < (k.1, k.2));
        }
        last = Some(*k);
    }
}

#[test]
fn a_brick_s_pieces_past_a_page_go_on_its_next() {
    // Seven sheets side by side through one brick, then on down.
    let arcs: Vec<ArcFlow> = (0..7)
        .map(|i| {
            let mut a = sheet(
                DVec3::new(1.5, 6.5, 0.5 + f64::from(i)),
                Vec3::new(4.0, 0.0, 0.0),
                (0.0, 0.3),
                1.0,
                [1.0; 2],
            );
            a.hash = i as u8;
            a
        })
        .collect();
    let mut sheets = Sheets::default();
    sheets.build(&arcs, 0, 1);
    let pages = sheets.pages();
    let home = brick_key(IVec3::ZERO);
    let at: Vec<&FallPage> = pages.iter().filter(|e| e.0 == home).map(|e| &e.1).collect();
    let n: usize = at.iter().map(|p| p.len()).sum();
    assert!(n >= 7, "{n} pieces in the brick");
    assert_eq!(
        at.len(),
        n.div_ceil(FALL_SEGMENTS),
        "full pages, then the rest"
    );
    assert!(at[..at.len() - 1].iter().all(|p| p.len() == FALL_SEGMENTS));
    let streams: Vec<u8> = at
        .iter()
        .flat_map(|p| (0..p.len()).map(|i| p.segment(i).expect("held").stream))
        .collect();
    assert!(streams.windows(2).all(|w| w[0] <= w[1]), "{streams:?}");
    assert_eq!(streams.iter().copied().collect::<BTreeSet<u8>>().len(), 7);
    let first = at[0].segment(0).expect("held");
    assert_eq!(first.foam, 0, "a liquid without foam");
}

#[test]
fn the_pages_do_not_depend_on_the_groups() {
    for seed in 0..8u64 {
        let mut n = 0u64;
        let mut rand = |m: u64| {
            n += 1;
            lithium_core::hash::mix64(seed << 32 ^ n) % m
        };
        let arcs: Vec<ArcFlow> = (0..200 + rand(300))
            .map(|i| {
                let from = DVec3::new(
                    rand(160) as f64 - 80.0 + 0.5,
                    rand(64) as f64 + 0.5,
                    rand(160) as f64 - 80.0 + 0.5,
                );
                let start = rand(30) as f32 / 30.0;
                let end = start + rand(40) as f32 / 30.0;
                let mut a = match rand(3) {
                    0 => column(from, -(rand(40) as f32), (start, end), 1.0 + rand(4) as f32),
                    _ => {
                        let speed = rand(200) as f32;
                        let vel = match rand(4) {
                            0 => Vec3::new(speed, 0.0, 0.0),
                            1 => Vec3::new(-speed, 0.0, 0.0),
                            2 => Vec3::new(0.0, 0.0, speed),
                            _ => Vec3::new(0.0, 0.0, -speed),
                        };
                        let thick = [1.0 + rand(11) as f32, 1.0 + rand(11) as f32];
                        sheet(from, vel, (start, end), 1.0 + rand(4) as f32, thick)
                    }
                };
                a.hash = i as u8;
                a
            })
            .collect();
        let mut one = Sheets::default();
        one.build(&arcs, 255, 1);
        assert!(!one.pages().is_empty());
        for groups in [2, 3, 7, 64, 10_000] {
            let mut many = Sheets::default();
            many.build(&arcs, 255, groups);
            assert_eq!(one.pages(), many.pages(), "seed {seed}, {groups} groups");
        }
        // Built again in the same scratch: the same.
        let first = one.pages().to_vec();
        one.build(&arcs, 255, 5);
        assert_eq!(one.pages(), first);
    }
}

/// The cost of the falls' pages for the drop's 4,600 streams (a box
/// of placed water: one entry each) and as many lip sheets falling 64
/// voxels: `cargo test --release -p lithium-sim measure_the_falls_pages
/// -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn measure_the_falls_pages() {
    let placed: Vec<ArcFlow> = (0..4_600)
        .map(|i| {
            let from = DVec3::new(
                f64::from(i % 64) * 4.0 + 2.0,
                80.0,
                f64::from(i / 64) * 4.0 + 2.0,
            );
            column(from, 0.0, (0.5, 0.5), 4.0)
        })
        .collect();
    let lips: Vec<ArcFlow> = (0..4_600)
        .map(|i| {
            let from = DVec3::new(0.5, 70.5, f64::from(i) + 0.5);
            sheet(from, Vec3::new(30.0, 0.0, 0.0), (0.0, 0.9), 1.0, [2.0, 1.0])
        })
        .collect();
    for (name, arcs) in [("placed", &placed), ("lips", &lips)] {
        let mut sheets = Sheets::default();
        for groups in [1, 16] {
            sheets.build(arcs, 255, groups);
            let start = std::time::Instant::now();
            for _ in 0..10 {
                sheets.build(arcs, 255, groups);
            }
            let ms = start.elapsed().as_secs_f64() * 100.0;
            println!(
                "{name}: {} streams, {} pages, {groups} groups: {ms:.2} ms",
                arcs.len(),
                sheets.pages().len()
            );
        }
    }
}
