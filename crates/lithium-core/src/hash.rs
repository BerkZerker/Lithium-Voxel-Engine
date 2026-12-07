//! Integer hashes shared by generation, simulation and state checks.
//!
//! Everything here is a pure function of its integer inputs, identical on
//! every platform and thread count: generation places trees and blades
//! with [`hash2`] / [`hash3`] (`lithium-gen` re-exports them),
//! simulation rules draw their randomness from the same functions over
//! `(seed, tick, coordinate, rule, draw)`, and [`StableHasher`] digests
//! world content for state hashes ([`crate::World::state_hash`]).

/// A well-mixed 32-bit integer hash (lowbias32).
#[inline]
pub fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    x
}

/// Hash of a 2D integer coordinate under `seed`.
#[inline]
pub fn hash2(seed: u32, x: i32, z: i32) -> u32 {
    hash_u32(seed ^ hash_u32((x as u32).wrapping_mul(0x9E37_79B1) ^ hash_u32(z as u32)))
}

/// Hash of a 3D integer coordinate under `seed`.
#[inline]
pub fn hash3(seed: u32, x: i32, y: i32, z: i32) -> u32 {
    hash_u32(seed ^ hash2(hash_u32(y as u32 ^ 0x5BD1_E995), x, z))
}

/// Map a hash to `[0, 1)` (exact: 24 bits into an `f32` mantissa).
#[inline]
pub fn unit(h: u32) -> f32 {
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// The next hash in a sequence derived from `h` (for several independent
/// values from one placement hash).
#[inline]
pub fn next(h: u32) -> u32 {
    hash_u32(h.wrapping_add(0x9E37_79B9))
}

/// The SplitMix64 finaliser: a bijective 64-bit mix.
#[inline]
pub fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A 64-bit content hash with a fixed, documented algorithm, for state
/// hashes that must agree across machines and builds (std's `Hasher`s
/// promise neither). Words are folded in order with a multiply-rotate
/// step and the result finished with [`mix64`]; byte slices are read as
/// little-endian 8-byte words, the tail zero-padded, and their length is
/// folded in too. Not cryptographic: it detects divergence, it does not
/// resist forgery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StableHasher {
    state: u64,
}

impl Default for StableHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StableHasher {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;

    /// A hasher with the fixed initial state.
    pub const fn new() -> Self {
        Self {
            state: 0x243F_6A88_85A3_08D3,
        }
    }

    /// Fold one 64-bit word in.
    #[inline]
    pub fn write_u64(&mut self, v: u64) {
        self.state = (self.state ^ v).wrapping_mul(Self::K).rotate_left(29);
    }

    /// Fold a signed integer in (two's complement).
    #[inline]
    pub fn write_i64(&mut self, v: i64) {
        self.write_u64(v as u64);
    }

    /// Fold a 32-bit value in.
    #[inline]
    pub fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }

    /// Fold bytes in (little-endian words, zero-padded tail, then the
    /// length).
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.write_u64(u64::from_le_bytes(*w));
        }
        if !rest.is_empty() {
            let mut a = [0u8; 8];
            a[..rest.len()].copy_from_slice(rest);
            self.write_u64(u64::from_le_bytes(a));
        }
        self.write_u64(bytes.len() as u64);
    }

    /// The hash of everything written so far.
    pub fn finish(&self) -> u64 {
        mix64(self.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roughly_uniform_and_distinct() {
        let n = 100_000;
        let mean: f32 = (0..n).map(|i| unit(hash2(7, i, -i))).sum::<f32>() / n as f32;
        assert!((mean - 0.5).abs() < 0.01, "mean {mean}");
        assert_ne!(hash3(1, 1, 2, 3), hash3(1, 3, 2, 1));
        assert_ne!(hash2(1, 0, 0), hash2(2, 0, 0));
    }

    /// The hashes are part of the generator and of saved state checks:
    /// pin their values so an accidental change fails here first.
    #[test]
    fn values_are_pinned() {
        assert_eq!(hash_u32(0), 0);
        assert_eq!(hash_u32(1), 0x6889_90C0);
        assert_eq!(hash2(7, 3, -4), 0x5013_AB8B);
        assert_eq!(hash3(1, 1, 2, 3), 0x5F31_9456);
        let mut h = StableHasher::new();
        h.write_bytes(b"lithium");
        h.write_u64(42);
        let a = h.finish();
        let mut h2 = StableHasher::new();
        h2.write_bytes(b"lithium");
        h2.write_u64(42);
        assert_eq!(a, h2.finish());
        let mut h3 = StableHasher::new();
        h3.write_bytes(b"lithium\0");
        h3.write_u64(42);
        assert_ne!(a, h3.finish(), "length is part of the hash");
    }
}
