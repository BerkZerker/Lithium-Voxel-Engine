//! Rotation about the vertical axis in integers: a placement's yaw is a
//! `u16` in turns/65536, its sine and cosine are computed from a Taylor
//! series in `i128` fixed point (no libm, no floats), so every machine
//! rotates a piece onto the same voxels.
//!
//! Convention: right-handed, +Y up, yaw counter-clockwise seen from
//! above. A pattern-local point `l` goes to the world offset
//! `(lx·c + lz·s, ly, −lx·s + lz·c)`; at a quarter turn local +x points
//! along world −z.

use glam::{I64Vec3, IVec3};

/// Fixed-point units of a unit sine or cosine (`2^30`).
pub const TRIG_ONE: i64 = 1 << 30;
/// 2π in units of `2^-60`, rounded.
const TWO_PI_Q60: i128 = 7_244_019_458_077_122_842;
/// Yaw units per quarter turn.
const QUARTER: u32 = 1 << 14;

/// `(sin, cos)` of `x` radians in `2^-60` (`0 <= x <= π/4`): Taylor
/// terms to `x^19`, error far below `2^-30`.
fn taylor(x: i128) -> (i128, i128) {
    const ONE: i128 = 1 << 60;
    let x2 = (x * x) >> 60;
    let (mut sin, mut cos) = (x, ONE);
    let (mut ts, mut tc) = (x, ONE);
    for k in 1..=9i128 {
        ts = -((ts * x2) >> 60) / ((2 * k) * (2 * k + 1));
        tc = -((tc * x2) >> 60) / ((2 * k - 1) * (2 * k));
        sin += ts;
        cos += tc;
    }
    (sin, cos)
}

/// `(sin, cos)` of `yaw` turns/65536 in units of [`TRIG_ONE`], exact at
/// the quarter turns.
pub fn sin_cos(yaw: u16) -> (i64, i64) {
    let a = yaw as u32;
    let (quadrant, r) = (a / QUARTER, a % QUARTER);
    let q60 = |r: u32| (TWO_PI_Q60 * r as i128) >> 16;
    let round = |v: i128| ((v + (1 << 29)) >> 30) as i64;
    let (s, c) = if r <= QUARTER / 2 {
        let (s, c) = taylor(q60(r));
        (round(s), round(c))
    } else {
        let (s, c) = taylor(q60(QUARTER - r));
        (round(c), round(s))
    };
    match quadrant {
        0 => (s, c),
        1 => (c, -s),
        2 => (-s, -c),
        _ => (-c, s),
    }
}

/// A yaw ready to rotate fixed-point offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Yaw {
    /// Sine in units of [`TRIG_ONE`].
    pub sin: i64,
    /// Cosine in units of [`TRIG_ONE`].
    pub cos: i64,
}

/// `v / 2^30` rounded half up (an arithmetic shift, the same on every
/// machine).
#[inline]
fn round30(v: i64) -> i64 {
    (v + (1 << 29)) >> 30
}

impl Yaw {
    /// The rotation of `yaw` turns/65536.
    pub fn new(yaw: u16) -> Self {
        let (sin, cos) = sin_cos(yaw);
        Self { sin, cos }
    }

    /// World offset of pattern-local offset `l` (both fixed point).
    /// Components must stay below about `2^32` units.
    #[inline]
    pub fn to_world(&self, l: I64Vec3) -> I64Vec3 {
        I64Vec3::new(
            round30(l.x * self.cos + l.z * self.sin),
            l.y,
            round30(l.z * self.cos - l.x * self.sin),
        )
    }

    /// Pattern-local offset of world offset `w` (the transpose).
    #[inline]
    pub fn to_local(&self, w: I64Vec3) -> I64Vec3 {
        I64Vec3::new(
            round30(w.x * self.cos - w.z * self.sin),
            w.y,
            round30(w.x * self.sin + w.z * self.cos),
        )
    }

    /// The rotation as integer matrix rows scaled by `2^20` (for
    /// [`crate::object::structure::grain_turn_matrix`]).
    pub fn matrix_q20(&self) -> [I64Vec3; 3] {
        let (s, c) = (self.sin >> 10, self.cos >> 10);
        [
            I64Vec3::new(c, 0, s),
            I64Vec3::new(0, 1 << 20, 0),
            I64Vec3::new(-s, 0, c),
        ]
    }
}

/// Fixed-point centre of global level 0 voxel `v` (1/256 voxel).
#[inline]
pub fn voxel_centre(v: IVec3) -> I64Vec3 {
    v.as_i64vec3() * 256 + 128
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quarter_turns_are_exact() {
        assert_eq!(sin_cos(0), (0, TRIG_ONE));
        assert_eq!(sin_cos(16384), (TRIG_ONE, 0));
        assert_eq!(sin_cos(32768), (0, -TRIG_ONE));
        assert_eq!(sin_cos(49152), (-TRIG_ONE, 0));
        let y = Yaw::new(16384);
        assert_eq!(
            y.to_world(I64Vec3::new(256, 7, 0)),
            I64Vec3::new(0, 7, -256),
            "a quarter turn takes local +x to world -z"
        );
    }

    #[test]
    fn sine_and_cosine_are_consistent() {
        // No libm here (not bit-exact across platforms): the integer
        // identities and known values instead.
        let one = (TRIG_ONE as i128) * (TRIG_ONE as i128);
        let mut last = -1;
        for yaw in 0..=16384u16 {
            let (s, c) = sin_cos(yaw);
            let n = (s as i128) * (s as i128) + (c as i128) * (c as i128);
            assert!((n - one).abs() < 4 * TRIG_ONE as i128, "{yaw}");
            assert!(s > last, "sine rises through the first quarter");
            last = s;
        }
        let (s, c) = sin_cos(8192);
        assert!((s - c).abs() <= 1);
        // sin 45 deg = 0.70710678118654752 * 2^30.
        assert!((s - 759_250_125).abs() <= 1, "{s}");
        // A twelfth turn is not a yaw unit; sin(5461/65536 turn).
        let (s, _) = sin_cos(5461);
        assert!((s - 536_841_194).abs() <= 2, "{s}");
    }

    #[test]
    fn local_and_world_round_trip_within_a_unit() {
        for yaw in [1u16, 5000, 8192, 12345, 40000, 65535] {
            let y = Yaw::new(yaw);
            let l = I64Vec3::new(123_456, -77, -98_765);
            let back = y.to_local(y.to_world(l));
            assert!((back - l).abs().max_element() <= 1, "{yaw}: {back}");
        }
    }
}
