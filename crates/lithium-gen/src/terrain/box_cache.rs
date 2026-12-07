//! A cache of x-z queries shared by the generator's worker threads: every
//! row of a chunk column asks the water, structure and plant queries for
//! the same x-z box, and at the coarse levels such a box is hundreds of
//! metres wide. An answer is a pure function of its box, so caching
//! cannot change a world.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use glam::Vec2;

/// Shards (locks) of a cache.
const SHARDS: usize = 16;
/// Answers kept per shard before it starts over: the rows of a column
/// are streamed a ring of every level apart, so a cache holds about
/// every column of the level windows.
const PER_SHARD: usize = 512;

/// A cache key: the bits of a box's x-z corners and of one more
/// parameter of the query, and the asking stage's index (a pipeline may
/// list a kind twice with other parameters).
pub(crate) type BoxKey = [u32; 6];

/// The key of stage `stage`'s query of the x-z box `[lo, hi]` with
/// parameter `extra`.
pub(crate) fn box_key(lo: Vec2, hi: Vec2, extra: f32, stage: usize) -> BoxKey {
    [
        lo.x.to_bits(),
        lo.y.to_bits(),
        hi.x.to_bits(),
        hi.y.to_bits(),
        extra.to_bits(),
        stage as u32,
    ]
}

/// Answers by [`BoxKey`].
pub(crate) struct BoxCache<V> {
    shards: [Mutex<BTreeMap<BoxKey, Arc<V>>>; SHARDS],
}

impl<V> Default for BoxCache<V> {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(BTreeMap::new())),
        }
    }
}

impl<V> std::fmt::Debug for BoxCache<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoxCache").finish_non_exhaustive()
    }
}

impl<V> BoxCache<V> {
    fn shard(&self, key: &BoxKey) -> &Mutex<BTreeMap<BoxKey, Arc<V>>> {
        let h = crate::hash::hash2(key[4] ^ key[5], key[0] as i32, key[1] as i32);
        &self.shards[h as usize % SHARDS]
    }

    /// The answer for `key`, if cached.
    pub(crate) fn get(&self, key: &BoxKey) -> Option<Arc<V>> {
        self.shard(key).lock().ok()?.get(key).cloned()
    }

    /// Remember `value` for `key`.
    pub(crate) fn put(&self, key: BoxKey, value: V) {
        if let Ok(mut map) = self.shard(&key).lock() {
            if map.len() >= PER_SHARD {
                map.clear();
            }
            map.insert(key, Arc::new(value));
        }
    }
}
