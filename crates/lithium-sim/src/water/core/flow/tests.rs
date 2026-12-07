//! The flow snapshot's tests: the stream voxels and the arcs' record.

use super::super::fall::arc::{Hit, Trace, fall_time, gravity};
use super::super::fall::{LipKey, Streams, lip_key};
use super::super::tests::{F, T, stone, v, water};
use super::*;
use lithium_core::materials::AIR;

/// The falls are the same gathered a stream a pool task, in runs, or
/// on one thread (the order `sort_falls` keeps).
#[test]
fn the_falls_do_not_depend_on_the_runs() {
    // Water behind a gate on a shelf a metre over the floor.
    let mut t = T::new(
        &[
            (v(-64, -32, -16), v(64, 0, 16), AIR),
            (v(-64, -32, -16), v(0, -16, 16), stone()),
            (v(-64, -16, -16), v(-40, 0, 16), water()),
            (v(-40, -16, -16), v(-38, 0, 16), stone()),
        ],
        2,
    );
    t.tick();
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    let (mut most, mut seen) = (0, 0);
    for _ in 0..30 {
        t.tick();
        let c = &t.core;
        most = most.max(c.streams.list.len());
        let (_, g) = c.fall_params();
        let now = c.streams.now as i64;
        let sorted = |run: usize| {
            let mut s = Snap::default();
            c.gather_falls(run, now, g, 0.01, &mut s.falls);
            sort_falls(&mut s);
            s.falls
        };
        let one = sorted(usize::MAX);
        seen += one.len();
        assert_eq!(sorted(1), one);
        assert_eq!(sorted(3), one);
        assert_eq!(sorted(STREAM_RUN), one);
    }
    assert!(most >= 3, "the shelf poured {most} streams");
    assert!(seen > 0, "no stream voxel");
}

/// A stream leaving (0.5, 48.5, 0.5) with velocity `vel` (Q16 voxels a
/// step) and `width`, its arc landing on the ground at y 0, poured `fill`
/// a step at steps 100 to 110; with `surface`, column water standing to
/// that level (fill units) over the landing (its landing shortened to the
/// water's surface, `pour_traced`). Its key, it, and the step now (110).
fn poured(vel: [i64; 3], width: u32, fill: i64, level: Option<i64>) -> (LipKey, Stream, i64) {
    let g = gravity(30);
    let from = [Q / 2, 48 * Q + Q / 2, Q / 2];
    let time = fall_time(from[1], vel[1], g);
    let land = |c: usize| ((from[c] + vel[c] * time / Q) / Q) as i32;
    let trace = Trace {
        hit: Some(Hit::Open(IVec3::new(land(0), 0, land(2)))),
        time,
        bricks: Vec::new(),
    };
    let mut s = Streams::default();
    let key = lip_key(IVec3::new(0, 48, 0), 0);
    let surface = |_: IVec3| level;
    for now in 100..=110 {
        s.pour_arc(key, from, vel, width, fill, now, g, &surface, || {
            trace.clone()
        });
    }
    (key, s.list[&key].clone(), 110)
}

/// [`poured`]'s stream along +x at a voxel a step, a quarter voxel a
/// step, into column water standing to y 40.
fn shortened() -> (LipKey, Stream, i64) {
    let (key, st, now) = poured([Q, 0, 0], 1, F / 4, Some(40 * F));
    assert_eq!(st.delay(), 24, "the whole arc's fall");
    assert_eq!(
        st.ring.back().map(|e| e.0),
        Some(120),
        "lands at the surface"
    );
    (key, st, now)
}

/// Water falling into deep column water lands at its surface early; it is
/// drawn by the flight it was given, from the lip (the newest) to the
/// surface (the oldest), not as if it flew the whole arc (under the
/// surface).
#[test]
fn a_fall_shortened_to_a_column_surface_is_drawn_from_the_lip() {
    let (key, st, now) = shortened();
    let mut out = Vec::new();
    stream_falls(&st, now, gravity(30), 0.01, &mut out);
    let ys = || out.iter().map(|f| f.0.1);
    let (lo, hi) = (ys().min(), ys().max());
    assert!(
        hi.is_some_and(|hi| hi >= 47),
        "the newest water at the lip (48): {hi:?}"
    );
    assert!(
        lo.is_some_and(|lo| lo >= 38),
        "the oldest at the surface (40): {lo:?}"
    );
    // The record's stretch: from the exit to the surface's 10 steps.
    let a = arcs::stream_arc(&key, &st, now, gravity(30), 30).expect("in flight");
    assert_eq!((a.start, a.end), (0.0, 10.0 / 30.0));
    assert!(
        (a.at(f64::from(a.end)).y - 40.0).abs() < 0.5,
        "{:?}",
        a.at(f64::from(a.end))
    );
}

#[test]
fn the_record_of_a_sheet_holds_its_arc_stretch_and_thickness() {
    // Six voxels of water a step from a lip two sub-rows wide at a voxel
    // a step (30 voxels a second) along +x, poured over ten steps.
    let (key, st, now) = poured([Q, 0, 0], 2, 6 * F, None);
    let g = gravity(30);
    let a = arcs::stream_arc(&key, &st, now, g, 30).expect("in flight");
    assert_eq!(a.from, DVec3::new(0.5, 48.5, 0.5));
    assert_eq!(a.vel, Vec3::new(30.0, 0.0, 0.0));
    assert!((a.gravity - 9.81 * 16.0).abs() < 0.1, "{}", a.gravity);
    assert_eq!((a.width, a.vertical), (2.0, false));
    // The newest pour is at the exit, the oldest ten steps out.
    assert_eq!((a.start, a.end), (0.0, 10.0 / 30.0));
    // Thickness: a step's fill over width x speed (Q16 a step): 3 at the
    // exit, thinner where the water has sped up.
    let speed = ((Q * Q + (10 * g) * (10 * g)) as f32).sqrt();
    let thin = 6.0 * Q as f32 / (2.0 * speed);
    assert_eq!(a.thick[0], 3.0);
    assert!(
        (a.thick[1] - thin).abs() < 1e-3,
        "{:?} against {thin}",
        a.thick
    );
    // As `stream_falls` stacks its voxels: the record's stretch is its.
    let mut out = Vec::new();
    stream_falls(&st, now, g, 0.01, &mut out);
    let top = out.iter().map(|f| f.0.1).max();
    assert_eq!(top, Some(48 + 2), "three voxels thick at the lip");
    let p = a.at(f64::from(a.end)).y.floor() as i32;
    let lo = out.iter().map(|f| f.0.1).min().expect("voxels");
    assert!(
        (p..=p + 1).contains(&lo),
        "the oldest water's voxel {lo}, its arc's {p}"
    );
    // A thin pour is at least a voxel thick, a thick one at most
    // MAX_SHEET.
    let thin = arcs::stream_arc(&key, &poured([Q, 0, 0], 2, F / 8, None).1, now, g, 30);
    assert_eq!(thin.map(|a| a.thick), Some([1.0; 2]));
    let thick = arcs::stream_arc(&key, &poured([Q, 0, 0], 1, 100 * F, None).1, now, g, 30);
    assert_eq!(thick.map(|a| a.thick[0]), Some(MAX_SHEET as f32));
}

#[test]
fn the_record_of_a_vertical_stream_is_a_square() {
    // Nine open sub-columns pouring straight down at a voxel a step.
    let (key, st, now) = poured([0, -Q, 0], 9, F, None);
    let a = arcs::stream_arc(&key, &st, now, gravity(30), 30).expect("in flight");
    assert!(a.vertical);
    assert_eq!((a.width, a.thick), (3.0, [3.0; 2]), "a 3 x 3 square");
    assert_eq!(a.vel, Vec3::new(0.0, -30.0, 0.0));
    assert_eq!((a.start, a.end), (0.0, 10.0 / 30.0));
    // Five: the 3 x 3 square, 10: 4 x 4; a resting stream's too.
    let side = |w| arcs::square_side(w);
    assert_eq!(
        [side(1), side(4), side(5), side(16), side(17)],
        [1, 2, 3, 4, 5]
    );
    let (_, rest, _) = poured([0; 3], 16, F, None);
    let a = arcs::stream_arc(&key, &rest, now, gravity(30), 30).expect("in flight");
    assert_eq!((a.vertical, a.width), (true, 4.0));
    // Nothing in flight: no record.
    let mut empty = rest.clone();
    empty.ring.clear();
    assert_eq!(arcs::stream_arc(&key, &empty, now, gravity(30), 30), None);
}

#[test]
fn the_snapshot_records_every_flowing_stream_in_key_order() {
    // The shelf of `the_falls_do_not_depend_on_the_runs`.
    let mut t = T::new(
        &[
            (v(-64, -32, -16), v(64, 0, 16), AIR),
            (v(-64, -32, -16), v(0, -16, 16), stone()),
            (v(-64, -16, -16), v(-40, 0, 16), water()),
            (v(-40, -16, -16), v(-38, 0, 16), stone()),
        ],
        2,
    );
    t.tick();
    t.edit(v(-40, -16, -16), v(-38, 0, 16), AIR);
    let mut most = 0;
    for _ in 0..20 {
        t.tick();
        let c = &t.core;
        let (_, g) = c.fall_params();
        let now = c.streams.now as i64;
        let want: Vec<ArcFlow> = c
            .streams
            .list
            .iter()
            .filter_map(|(k, st)| arcs::stream_arc(k, st, now, g, 30))
            .collect();
        assert_eq!(want.len(), c.streams.flowing() as usize);
        let hashes: Vec<u8> = want.iter().map(|a| a.hash).collect();
        let got = c.flow.read(|_, _, _, arcs| arcs.to_vec());
        assert_eq!(got, want, "one a flowing stream, in key order");
        most = most.max(got.len());
        // Streams side by side hash apart.
        if hashes.len() > 3 {
            assert!(hashes.windows(2).any(|w| w[0] != w[1]), "{hashes:?}");
        }
    }
    assert!(most >= 3, "the shelf poured {most} streams");
}
