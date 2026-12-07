//! A cache of chunk-column height grids shared by the generator's worker
//! threads: the twelve chunks stacked in one column of a level window
//! sample the same relief, and a relief sample costs a few dozen noise
//! octaves. A pure function of `(level, column)`, so caching cannot
//! change a world; each chunk of a column after the first reads the
//! heights instead of sampling them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// A cached grid: the heights of a [`super::columns::ColumnGrid`]'s
/// points, x fastest.
pub(crate) type Heights = Arc<[f32]>;

/// Shards (locks) of the cache.
const SHARDS: usize = 32;
/// Grids kept per shard before it starts over.
const PER_SHARD: usize = 512;

/// A cache key: `(level, chunk column min voxel x, z)`.
type Key = (u8, i32, i32);

/// One lock's share of the cache.
type Shard = Mutex<BTreeMap<Key, Heights>>;

/// Height grids by [`Key`].
#[derive(Debug)]
pub(crate) struct HeightCache {
    shards: [Shard; SHARDS],
}

impl Default for HeightCache {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(BTreeMap::new())),
        }
    }
}

impl HeightCache {
    fn shard(&self, key: Key) -> &Shard {
        let h = crate::hash::hash2(key.0 as u32, key.1 >> 6, key.2 >> 6);
        &self.shards[h as usize % SHARDS]
    }

    /// The grid of `key`, if cached.
    pub(crate) fn get(&self, key: Key) -> Option<Heights> {
        self.shard(key).lock().ok()?.get(&key).cloned()
    }

    /// Remember `grid` for `key`.
    pub(crate) fn put(&self, key: Key, grid: Heights) {
        if let Ok(mut map) = self.shard(key).lock() {
            if map.len() >= PER_SHARD {
                map.clear();
            }
            map.insert(key, grid);
        }
    }
}
