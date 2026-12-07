//! The tests of the CPU twin of the primary ray's meeting with one segment
//! of falling water (`water_falls.wgsl` `fall_segment`; water-math
//! §29). The meeting itself is core's (`lithium_core::water::walk`,
//! [`FallSegment::meet`]): the one CPU implementation, which the pick uses
//! too. Here it is checked against a ray marched in small steps through the
//! same piece.
//!
//! A segment ([`FallSegment`]) is a slab from `p0` to `p1`: `half_width`
//! to either side across the axis and level, its inner face the chord,
//! its outer face through the two ends' outer edges (each its end's
//! thickness out from its point, square to the arc there), its ends cut
//! square to the arc (the chord turned by gravity over half the piece's
//! time). A round segment is a rod of radius `half_width` with the same
//! ends. Both are convex: the ray meets one where the last plane it
//! comes in by lies before the first it goes out by.

use glam::Vec3;
use lithium_core::water::FallSegment;
use lithium_core::water::walk::{FALL_EPS as EPS, FALL_LAP as LAP, FallFrame};

/// A piece's frame under `gravity`.
fn frame(s: &FallSegment, gravity: f32) -> Option<FallFrame> {
    s.frame(gravity)
}

/// Where the ray `a + b t` meets `s` within `seg` under `gravity`, the
/// normal it shades by there and the face.
fn meet(
    s: &FallSegment,
    a: Vec3,
    b: Vec3,
    seg: (f32, f32),
    gravity: f32,
) -> Option<(f32, Vec3, u32)> {
    s.meet(a, b, seg, gravity)
}

/// Whether point `p` is inside `s` (the marched ray's test).
fn inside(s: &FallSegment, p: Vec3, gravity: f32) -> bool {
    s.contains(p, gravity)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gravity of the tests, voxels a second squared (9.81 m/s²).
    const G: f32 = 157.0;

    /// xorshift64*: a fixed stream without a dependency.
    struct Rng(u64);

    impl Rng {
        /// The next number in 0..1.
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.next()
        }

        fn point(&mut self, lo: f32, hi: f32) -> Vec3 {
            Vec3::new(self.range(lo, hi), self.range(lo, hi), self.range(lo, hi))
        }
    }

    /// A piece of an arc from a random point at a random velocity, or
    /// (`round`) of a stream falling straight down.
    fn segment(rng: &mut Rng, round: bool) -> FallSegment {
        let p0 = rng.point(2.0, 6.0);
        let v = match round {
            true => Vec3::new(0.0, -rng.range(0.0, 60.0), 0.0),
            false => Vec3::new(
                rng.range(-40.0, 40.0),
                rng.range(-60.0, 10.0),
                rng.range(-40.0, 40.0),
            ),
        };
        let h = rng.range(0.02, 0.11);
        let t0 = rng.range(0.0, 1.0);
        FallSegment {
            p0,
            p1: p0 + v * h - Vec3::Y * (G * h * h / 2.0),
            half_width: rng.range(0.25, 2.5),
            thick: [rng.range(0.25, 6.0), rng.range(0.25, 6.0)],
            round,
            foam: 255,
            stream: 0,
            t0,
            t1: t0 + h,
        }
    }

    /// The first `t` in `[0, t1]` at which the ray is inside `s`, marched
    /// in steps of `dt` from outside.
    fn marched(s: &FallSegment, a: Vec3, b: Vec3, t1: f32, dt: f32) -> Option<f32> {
        let mut t = 0.0;
        while t <= t1 {
            if inside(s, a + b * t, G) {
                return Some(t);
            }
            t += dt;
        }
        None
    }

    #[test]
    fn the_meeting_is_where_a_marched_ray_comes_into_the_piece() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut hits, mut misses) = (0, 0);
        let mut faces = [0u32; 7];
        for i in 0..400 {
            let s = segment(&mut rng, i % 4 == 0);
            for _ in 0..50 {
                // From outside the piece, toward somewhere near it.
                let a = rng.point(-8.0, 16.0);
                if inside(&s, a, G) {
                    continue;
                }
                let b = (rng.point(0.0, 8.0) - a).normalize();
                let dt = 2e-3;
                let found = meet(&s, a, b, (0.0, 40.0), G);
                match marched(&s, a, b, 40.0, dt) {
                    Some(t) => {
                        let Some((tm, n, face)) = found else {
                            // A graze the march caught by a hair.
                            let deep = inside(&s, a + b * (t + 0.05), G);
                            assert!(!deep, "segment {i}: a marched hit at {t} with no meeting");
                            continue;
                        };
                        assert!(
                            (tm - t).abs() <= 4.0 * dt,
                            "segment {i}: met at {tm}, marched {t}"
                        );
                        assert!((n.length() - 1.0).abs() < 1e-3, "a unit normal");
                        // The wide faces shade by the arc's bend, not
                        // the plane the ray came in by.
                        assert!(
                            matches!(face, 1 | 2) || n.dot(b) <= 1e-3,
                            "the normal faces the ray: {n} against {b}, face {face}"
                        );
                        hits += 1;
                        faces[face as usize] += 1;
                    }
                    None => {
                        if let Some((tm, ..)) = found {
                            // A meeting the march stepped over: a sliver.
                            assert!(
                                !inside(&s, a + b * (tm + 0.05), G),
                                "segment {i}: met at {tm} where the march found nothing"
                            );
                        }
                        misses += 1;
                    }
                }
            }
        }
        assert!(hits > 3000 && misses > 1000, "{hits} {misses}");
        assert!(
            faces.iter().all(|&n| n > 40),
            "every face is met: {faces:?}"
        );
    }

    fn upright() -> FallSegment {
        FallSegment {
            p0: Vec3::new(4.0, 8.0, 4.0),
            p1: Vec3::new(4.0, 0.0, 4.0),
            half_width: 1.0,
            thick: [0.0; 2],
            round: true,
            foam: 255,
            stream: 0,
            t0: 0.5,
            t1: 0.6,
        }
    }

    #[test]
    fn nothing_is_met_outside_the_ray_s_stretch() {
        let s = upright();
        let (a, b) = (Vec3::new(-4.0, 4.0, 4.0), Vec3::X);
        let (t, n, _) = meet(&s, a, b, (0.0, 20.0), G).expect("across its middle");
        assert!(
            (t - 7.0).abs() < 1e-4 && (n + Vec3::X).length() < 1e-4,
            "{t} {n}"
        );
        assert_eq!(
            meet(&s, a, b, (0.0, 6.9), G),
            None,
            "the stretch ends before it"
        );
        assert_eq!(
            meet(&s, a, b, (7.1, 20.0), G),
            None,
            "the stretch starts inside it"
        );
        assert!(
            meet(&s, a, b, (7.0 + EPS / 2.0, 20.0), G).is_some(),
            "a meeting on the face between two bricks is one of theirs"
        );
        // From above, down its axis: its upper end.
        let (t, n, face) =
            meet(&s, Vec3::new(4.2, 12.0, 4.0), -Vec3::Y, (0.0, 20.0), G).expect("its end");
        assert!(
            (t - 4.0 + LAP).abs() < 1e-4 && (n - Vec3::Y).length() < 1e-4 && face == 5,
            "{t} {n} {face}"
        );
    }

    /// Two pieces of one arc, the first's end the second's start.
    fn pieces(thick: [f32; 3]) -> [FallSegment; 2] {
        let (from, v) = (Vec3::new(2.0, 30.0, 4.0), Vec3::new(24.0, 0.0, 0.0));
        let at = |t: f32| from + v * t - Vec3::Y * (G * t * t / 2.0);
        let piece = |i: usize, t0: f32, t1: f32| FallSegment {
            p0: at(t0),
            p1: at(t1),
            half_width: 2.0,
            thick: [thick[i], thick[i + 1]],
            round: false,
            foam: 255,
            stream: 0,
            t0,
            t1,
        };
        [piece(0, 0.0, 0.1), piece(1, 0.1, 0.2)]
    }

    #[test]
    fn a_sheet_is_as_thick_as_its_water_from_the_arc_outward() {
        let [s, _] = pieces([3.0, 3.0, 3.0]);
        // At the lip the arc is level: the sheet stands 3 voxels over
        // its exit, and nothing of it is under the arc.
        let down = meet(
            &s,
            s.p0 + Vec3::new(0.01, 9.0, 0.0),
            -Vec3::Y,
            (0.0, 20.0),
            G,
        );
        let (t, n, face) = down.expect("the sheet from above");
        assert!(
            (t - 6.0).abs() < 0.05 && face == 2 && n.y > 0.9,
            "{t} {n} {face}"
        );
        assert!(inside(&s, s.p0 + Vec3::new(0.05, 0.05, 0.0), G));
        assert!(!inside(&s, s.p0 + Vec3::new(0.05, -0.2, 0.0), G));
        // As wide as the stream across it.
        assert!(inside(&s, s.p0 + Vec3::new(0.05, 1.0, 1.9), G));
        assert!(!inside(&s, s.p0 + Vec3::new(0.05, 1.0, 2.1), G));
    }

    #[test]
    fn consecutive_pieces_join_without_a_gap_or_a_step() {
        let [a, b] = pieces([4.0, 3.0, 2.0]);
        let (fa, fb) = (frame(&a, G).expect("a"), frame(&b, G).expect("b"));
        // They share the plane between them: the arc's direction there.
        assert!(
            (fa.dir[1] - fb.dir[0]).length() < 2e-3,
            "{} {}",
            fa.dir[1],
            fb.dir[0]
        );
        // And the outer edge on it.
        let (edge_a, edge_b) = (
            a.p1 + fa.e1.cross(fa.dir[1]) * a.thick[1],
            b.p0 + fb.e1.cross(fb.dir[0]) * b.thick[0],
        );
        assert!((edge_a - edge_b).length() < 0.01, "{edge_a} {edge_b}");
        // Rays across the joint, from the outer side, meet one or the
        // other, and their normals agree there.
        let out = fa.e1.cross(fa.dir[1]);
        for k in -20..=20 {
            let side = k as f32 * 0.09;
            let from = a.p1 + out * 8.0 + fa.e1 * side;
            let hit = |along: f32| {
                let o = from + fa.dir[1] * along;
                [&a, &b]
                    .iter()
                    .filter_map(|s| meet(s, o, -out, (0.0, 30.0), G))
                    .min_by(|x, y| x.0.total_cmp(&y.0))
            };
            let (before, after) = (hit(-0.02).expect("before"), hit(0.02).expect("after"));
            assert!((before.0 - after.0).abs() < 0.05, "{before:?} {after:?}");
            assert!((before.1 - after.1).length() < 0.02, "{before:?} {after:?}");
        }
    }
}
