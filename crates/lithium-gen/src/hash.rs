//! Integer hashing for deterministic placement (trees, blades, holes).
//!
//! The integer hashes live in `lithium_core::hash` (shared with the
//! simulation and state checks) and are re-exported here; [`value2`] is
//! the generator's own value noise.

pub use lithium_core::hash::{hash_u32, hash2, hash3, next, unit};

/// Smooth 2D value noise in `[0, 1)`: hashed lattice values at integer
/// points, smoothstep-interpolated. Callers scale world metres by a
/// frequency; it is a pure function of `(seed, x, z)` and costs four
/// hashes, so it suits per-column detail (canopy erosion, rock lumps)
/// where a gradient noise per voxel column would be too slow.
#[inline]
pub fn value2(seed: u32, x: f32, z: f32) -> f32 {
    let (fx, fz) = (x.floor(), z.floor());
    let (ix, iz) = (fx as i32, fz as i32);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (sx, sz) = (s(x - fx), s(z - fz));
    let v = |a: i32, b: i32| unit(hash2(seed, a, b));
    let a = v(ix, iz) + (v(ix + 1, iz) - v(ix, iz)) * sx;
    let b = v(ix, iz + 1) + (v(ix + 1, iz + 1) - v(ix, iz + 1)) * sx;
    a + (b - a) * sz
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_noise_is_continuous_and_bounded() {
        let mut prev = value2(3, -5.0, 2.5);
        for i in 1..2000 {
            let v = value2(3, -5.0 + i as f32 * 0.005, 2.5);
            assert!((0.0..1.0).contains(&v));
            assert!((v - prev).abs() < 0.02, "jump at step {i}");
            prev = v;
        }
        // Lattice points take their hashed value.
        assert_eq!(value2(3, 4.0, -7.0), unit(hash2(3, 4, -7)));
    }
}
