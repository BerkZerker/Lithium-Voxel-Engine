//! A hash map for brick and chunk keys, for lookups only (nothing is
//! produced by iterating it; an ordered map costs a tree walk per brick
//! lookup).

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// A hasher for integer keys (see the module docs).
#[derive(Default)]
pub(crate) struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn finish(&self) -> u64 {
        lithium_core::hash::mix64(self.0)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100_0000_01B3);
        }
    }

    fn write_i32(&mut self, v: i32) {
        self.0 = (self.0 ^ v as u32 as u64)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(23);
    }

    fn write_u16(&mut self, v: u16) {
        self.write_i32(v as i32);
    }
}

/// A map keyed by bricks or chunks, for lookups (see [`KeyHasher`]).
pub(crate) type KeyMap<K, V> = HashMap<K, V, BuildHasherDefault<KeyHasher>>;

/// A set of bricks or chunks, for lookups (see [`KeyHasher`]).
pub(crate) type KeySet<K> = HashSet<K, BuildHasherDefault<KeyHasher>>;
