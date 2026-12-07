//! Counter-based randomness (simulation-math §4, §5): every random value
//! is a pure hash of (world seed, tick, voxel, rule, draw index). There is
//! no generator state whose call count could drift between machines,
//! threads or replays, and a rule may draw values in any order or skip
//! some without moving anyone else's.

use glam::IVec3;
use lithium_core::hash::{hash_u32, hash3};

use crate::rule::RuleId;

/// The golden-ratio step between draws (as `lithium_core::hash::next`).
const GOLDEN: u32 = 0x9E37_79B9;
/// Salt of the per-brick random-draw positions.
const DRAW_SALT: u32 = 0xD1B5_4A32;

/// 32-bit seed from the 64-bit world seed: `lo ^ M(hi)`.
pub fn seed32(seed: u64) -> u32 {
    seed as u32 ^ hash_u32((seed >> 32) as u32)
}

/// Salt of rule `id`: `M(id * 0x85EBCA6B)`.
pub fn rule_salt(id: RuleId) -> u32 {
    hash_u32((id.0 as u32).wrapping_mul(0x85EB_CA6B))
}

/// Hash of a 64-bit tick: `M(lo ^ M(hi))`.
#[inline]
fn tick_key(t: u64) -> u32 {
    hash_u32(t as u32 ^ hash_u32((t >> 32) as u32))
}

/// The random values of one (rule, voxel, tick): draw `d` is
/// `M(base + d * golden)`. [`SimRng::ZERO`] makes every draw 0, so every
/// threshold passes (the fixed-point probe).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimRng {
    base: u32,
    zero: bool,
}

impl SimRng {
    /// Every draw is 0.
    pub const ZERO: SimRng = SimRng {
        base: 0,
        zero: true,
    };

    /// The values of `salt` (a rule's salt, see [`rule_salt`]) at voxel
    /// `v` and tick `t` under world seed `s` ([`seed32`]).
    #[inline]
    pub fn new(s: u32, salt: u32, v: IVec3, t: u64) -> Self {
        let kv = hash3(s ^ salt, v.x, v.y, v.z);
        Self {
            base: hash_u32(kv ^ tick_key(t)),
            zero: false,
        }
    }

    /// Draw `d` (a uniform `u32`).
    #[inline]
    pub fn draw(&self, d: u32) -> u32 {
        if self.zero {
            0
        } else {
            hash_u32(self.base.wrapping_add(d.wrapping_mul(GOLDEN)))
        }
    }

    /// Whether draw `d` passes probability threshold `theta`
    /// ([`threshold`]): exactly `theta / 2^32` of all values pass.
    #[inline]
    pub fn passes(&self, d: u32, theta: u64) -> bool {
        (self.draw(d) as u64) < theta
    }

    /// Whether this is [`SimRng::ZERO`].
    pub fn is_zero(&self) -> bool {
        self.zero
    }
}

/// The threshold of probability `num / den` (`round(p * 2^32)`, so
/// `p = 1` is `2^32` and always passes).
pub const fn threshold(num: u64, den: u64) -> u64 {
    ((num << 32) + den / 2) / den
}

/// Voxel index (0..512) of random draw `j` in brick `b` at tick `t`: the
/// top 9 bits of the draw hash (the best mixed bits of lowbias32).
#[inline]
pub fn draw_index(s: u32, b: IVec3, t: u64, j: u32) -> usize {
    (SimRng::new(s, DRAW_SALT, b, t).draw(j) >> 23) as usize
}

/// Stagger phase of a periodic rule in brick `b`: the rule runs there on
/// ticks with `(t + phase) % every == 0`.
#[inline]
pub fn phase(s: u32, salt: u32, b: IVec3, every: u16) -> u64 {
    (hash_u32(hash3(s ^ salt, b.x, b.y, b.z)) % every.max(1) as u32) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds_are_exact() {
        assert_eq!(threshold(1, 1), 1 << 32);
        assert_eq!(threshold(1, 2), 1 << 31);
        assert_eq!(threshold(0, 7), 0);
        // r < theta passes exactly theta of the 2^32 values: check a
        // sub-sampled sweep, every 2^20-th value plus the boundaries.
        let theta = threshold(1, 3);
        let passing = (0..(1u64 << 12)).filter(|i| (i << 20) < theta).count() as u64;
        assert_eq!(passing, theta.div_ceil(1 << 20));
        let r = SimRng::ZERO;
        assert!(r.passes(5, 1) && r.is_zero());
    }

    #[test]
    fn draws_are_pure_and_distinct() {
        let s = seed32(0xABCD_0123_4567_89EF);
        let a = SimRng::new(s, rule_salt(RuleId(1)), IVec3::new(3, -4, 5), 77);
        let b = SimRng::new(s, rule_salt(RuleId(1)), IVec3::new(3, -4, 5), 77);
        assert_eq!(a, b);
        assert_ne!(a.draw(0), a.draw(1));
        let c = SimRng::new(s, rule_salt(RuleId(2)), IVec3::new(3, -4, 5), 77);
        assert_ne!(a.draw(0), c.draw(0));
        let d = SimRng::new(s, rule_salt(RuleId(1)), IVec3::new(3, -4, 5), 78);
        assert_ne!(a.draw(0), d.draw(0));
        assert!((0..100).all(|j| draw_index(s, IVec3::ONE, 9, j) < 512));
        assert!((0..50).all(|t| phase(s, 5, IVec3::new(t, 2, 1), 20) < 20));
    }
}
