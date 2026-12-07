//! The New world screen's form: a seed as text and the world options
//! (`crate::new_world::NewWorld`). A number is the seed itself; any other
//! text is hashed (so a seed can be a word or phrase); an empty field
//! draws a random seed.

use crate::cli::SpawnArg;
use crate::new_world::NewWorld;

/// The form's fields.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WorldForm {
    /// The seed as typed.
    pub seed: String,
    /// Start at the origin instead of the seed's spawn point.
    pub origin: bool,
    /// Generate water.
    pub water: bool,
}

impl Default for WorldForm {
    fn default() -> Self {
        Self {
            seed: String::new(),
            origin: false,
            water: true,
        }
    }
}

/// The seed `text` names: a decimal number as it is, other text by its
/// 64-bit FNV-1a hash, `None` for an empty field (draw a random one).
pub(crate) fn parse_seed(text: &str) -> Option<u64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(n) = t.parse::<u64>() {
        return Some(n);
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in t.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Some(h)
}

/// A random seed (std seeds every `RandomState` from the OS's entropy).
pub(crate) fn random_seed() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(0x5EED_u64)
}

impl WorldForm {
    /// The world the form describes (a random seed when the field is
    /// empty).
    pub(crate) fn world(&self) -> NewWorld {
        NewWorld {
            seed: parse_seed(&self.seed).unwrap_or_else(random_seed),
            spawn: if self.origin {
                SpawnArg::Origin
            } else {
                SpawnArg::Random
            },
            water: self.water,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_from_numbers_words_and_nothing() {
        assert_eq!(parse_seed(" 42 "), Some(42));
        assert_eq!(parse_seed(""), None);
        assert_eq!(parse_seed("   "), None);
        let word = parse_seed("lithium");
        assert_eq!(word, parse_seed("lithium"), "text hashes the same way");
        assert_ne!(word, parse_seed("far land"));
        assert_ne!(word, Some(42));
        let f = WorldForm {
            seed: "7".into(),
            origin: true,
            water: false,
        };
        let w = f.world();
        assert_eq!((w.seed, w.spawn, w.water), (7, SpawnArg::Origin, false));
    }
}
