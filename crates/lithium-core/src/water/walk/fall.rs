//! A ray's meeting with one piece of falling water
//! (`water_falls.wgsl` `fall_segment`; water-math §29): the same
//! steps in the same order.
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

use crate::water::FallSegment;

/// No plane this far along a ray (WGSL `FALL_FAR`).
const FAR: f32 = 1e30;
/// How far a piece's ends reach past its end points, voxels (WGSL
/// `FALL_LAP`): consecutive pieces lap, so the rounding of their shared
/// end leaves no crack.
pub const FALL_LAP: f32 = 0.05;
/// How far before its stretch a ray may meet a piece, in `t` (WGSL
/// `FALL_EPS`): a meeting on the face between two bricks belongs to one
/// of them.
pub const FALL_EPS: f32 = 1e-3;

/// A piece's frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FallFrame {
    /// The chord's length, voxels.
    pub len: f32,
    /// Along the chord.
    pub u: Vec3,
    /// Across it and level.
    pub e1: Vec3,
    /// Outward (the side the arc bends away from).
    pub e2: Vec3,
    /// Gravity's turn of the arc over half the piece, as a share of its
    /// speed at the middle.
    pub turn: f32,
    /// The arc's direction at the two ends.
    pub dir: [Vec3; 2],
}

/// `v` as a unit vector, `other` when it is next to nothing or points
/// against it (WGSL `fall_unit`).
fn unit(v: Vec3, other: Vec3) -> Vec3 {
    match v.dot(other) < 1e-3 {
        true => other,
        false => v.normalize(),
    }
}

/// The stretch (enter, exit) of a ray's `t` on the inside of a plane,
/// where `num + den t <= 0` (WGSL `fall_half`).
fn half(num: f32, den: f32) -> (f32, f32) {
    if den.abs() < 1e-9 {
        return if num > 0.0 { (FAR, -FAR) } else { (-FAR, FAR) };
    }
    let t = -num / den;
    if den < 0.0 { (t, FAR) } else { (-FAR, t) }
}

impl FallSegment {
    /// The piece's frame under `gravity` (voxels a second squared), `None`
    /// for a piece too short to have one.
    pub fn frame(&self, gravity: f32) -> Option<FallFrame> {
        let len = (self.p1 - self.p0).length();
        if len < 1e-3 {
            return None;
        }
        let u = (self.p1 - self.p0) / len;
        let level = Vec3::new(-u.z, 0.0, u.x);
        let e1 = match level.length() {
            flat if flat > 1e-3 => level / flat,
            _ => Vec3::X,
        };
        let span = self.t1 - self.t0;
        let turn = 0.5 * gravity * span * span / len;
        let up = Vec3::Y * turn;
        Some(FallFrame {
            len,
            u,
            e1,
            e2: e1.cross(u),
            turn,
            dir: [unit(u + up, u), unit(u - up, u)],
        })
    }

    /// The outer face of the slab: a point of it from `p0` and its normal.
    fn outer(&self, f: &FallFrame) -> (Vec3, Vec3) {
        let edge0 = f.e1.cross(f.dir[0]) * self.thick[0];
        let edge1 = f.u * f.len + f.e1.cross(f.dir[1]) * self.thick[1];
        (edge0, f.e1.cross(edge1 - edge0).normalize())
    }

    /// Where the ray `a + b t` (voxels from the brick's low corner) meets
    /// the piece within `[t0, t1]` under `gravity` (voxels a second
    /// squared), the normal it shades by there and the face (0 a round
    /// piece's side, 1 a slab's inner face, 2 its outer, 3 and 4 its
    /// sides, 5 and 6 the ends).
    pub fn meet(
        &self,
        a: Vec3,
        b: Vec3,
        (t0, t1): (f32, f32),
        gravity: f32,
    ) -> Option<(f32, Vec3, u32)> {
        let f = self.frame(gravity)?;
        let ra = self.half_width;
        let q = a - self.p0;
        let (os, ds) = (q.dot(f.u), b.dot(f.u));
        let (o1, c1) = (q.dot(f.e1), b.dot(f.e1));
        let (o2, c2) = (q.dot(f.e2), b.dot(f.e2));
        let (mut tn, mut tf, mut face) = (-FAR, FAR, 0);
        let mut clip = |(enter, exit): (f32, f32), k: u32| {
            if enter > tn {
                (tn, face) = (enter, k);
            }
            tf = tf.min(exit);
        };
        if self.round {
            let (qa, qb, qc) = (
                c1 * c1 + c2 * c2,
                o1 * c1 + o2 * c2,
                o1 * o1 + o2 * o2 - ra * ra,
            );
            let disc = qb * qb - qa * qc;
            if qa < 1e-12 {
                if qc > 0.0 {
                    return None;
                }
            } else {
                if disc < 0.0 {
                    return None;
                }
                let root = disc.sqrt();
                clip(((-qb - root) / qa, (-qb + root) / qa), 0);
            }
        } else {
            clip(half(-o2, -c2), 1);
            let (edge0, normal) = self.outer(&f);
            clip(half((q - edge0).dot(normal), b.dot(normal)), 2);
            clip(half(-o1 - ra, -c1), 3);
            clip(half(o1 - ra, c1), 4);
        }
        clip(half(-q.dot(f.dir[0]) - FALL_LAP, -b.dot(f.dir[0])), 5);
        clip(
            half((q - f.u * f.len).dot(f.dir[1]) - FALL_LAP, b.dot(f.dir[1])),
            6,
        );
        if tn > tf || tn < t0 - FALL_EPS || tn > t1 {
            return None;
        }
        let along = ((os + ds * tn) / f.len).clamp(0.0, 1.0);
        let bent =
            f.e1.cross(unit(f.u + Vec3::Y * f.turn * (1.0 - 2.0 * along), f.u));
        let n = match face {
            0 => (f.e1 * (o1 + c1 * tn) + f.e2 * (o2 + c2 * tn)).normalize(),
            1 => -bent,
            3 => -f.e1,
            4 => f.e1,
            5 => -f.dir[0],
            6 => f.dir[1],
            _ => bent,
        };
        Some((tn, n, face))
    }

    /// Whether point `p` (voxels from the brick's low corner) is inside
    /// the piece under `gravity`: what a ray marched in small steps
    /// tests.
    pub fn contains(&self, p: Vec3, gravity: f32) -> bool {
        let Some(f) = self.frame(gravity) else {
            return false;
        };
        let q = p - self.p0;
        let (x1, x2) = (q.dot(f.e1), q.dot(f.e2));
        let within = match self.round {
            true => x1 * x1 + x2 * x2 <= self.half_width * self.half_width,
            false => {
                let (edge0, normal) = self.outer(&f);
                x1.abs() <= self.half_width && x2 >= 0.0 && (q - edge0).dot(normal) <= 0.0
            }
        };
        within && q.dot(f.dir[0]) >= -FALL_LAP && (q - f.u * f.len).dot(f.dir[1]) <= FALL_LAP
    }
}
