//! A chunk: 8^3 brick references plus a brick occupancy mask (§4.3).

use bytemuck::{Pod, Zeroable};

use crate::consts::CHUNK_BRICK_COUNT;
use crate::refs::{BrickRef, BrickRefKind};

/// 64^3 voxels as 512 brick references. The GPU buffer `chunks` is an array
/// of these.
///
/// WGSL twin: `ChunkData` in `common.wgsl`.
///
/// Invariant: `brick_occupancy` bit `i` is set iff `bricks[i]` is not
/// [`BrickRef::EMPTY`]. Maintained by [`ChunkData::set_brick`].
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Eq)]
pub struct ChunkData {
    /// Bit set iff the corresponding brick is not empty. Same indexing as
    /// `Brick::occupancy`, but over bricks.
    pub brick_occupancy: [u64; 8],
    /// Brick references, index = x + y*8 + z*64 over brick coords.
    pub bricks: [BrickRef; CHUNK_BRICK_COUNT],
}

const _: () = assert!(size_of::<ChunkData>() == 2112);

impl Default for ChunkData {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl std::fmt::Debug for ChunkData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkData")
            .field("occupied_bricks", &self.occupied_count())
            .field("uniform", &self.uniform())
            .finish()
    }
}

impl ChunkData {
    /// A chunk whose bricks are all empty. Note this is not the zeroed
    /// value: a zeroed `BrickRef` points at pool entry 0.
    pub const EMPTY: ChunkData = ChunkData {
        brick_occupancy: [0; 8],
        bricks: [BrickRef::EMPTY; CHUNK_BRICK_COUNT],
    };

    /// A chunk whose every brick is uniform `material`.
    pub fn uniform_of(material: u8) -> Self {
        let mut c = Self::EMPTY;
        for i in 0..CHUNK_BRICK_COUNT {
            c.set_brick(i, BrickRef::uniform(material));
        }
        c
    }

    /// Brick reference at linear brick index `i`.
    #[inline]
    pub fn brick(&self, i: usize) -> BrickRef {
        self.bricks[i]
    }

    /// Whether brick `i` is non-empty, from the mask only.
    #[inline]
    pub fn is_occupied(&self, i: usize) -> bool {
        (self.brick_occupancy[i >> 6] >> (i & 63)) & 1 != 0
    }

    /// Set brick `i`, keeping `brick_occupancy` in sync.
    #[inline]
    pub fn set_brick(&mut self, i: usize, r: BrickRef) {
        self.bricks[i] = r;
        let bit = 1u64 << (i & 63);
        if r.is_empty() {
            self.brick_occupancy[i >> 6] &= !bit;
        } else {
            self.brick_occupancy[i >> 6] |= bit;
        }
    }

    /// True if every brick is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.brick_occupancy.iter().all(|&w| w == 0)
    }

    /// Number of non-empty bricks.
    pub fn occupied_count(&self) -> u32 {
        self.brick_occupancy.iter().map(|w| w.count_ones()).sum()
    }

    /// `Some(material)` if every brick is uniform with the same material.
    pub fn uniform(&self) -> Option<u8> {
        match self.bricks[0].kind() {
            BrickRefKind::Uniform(m) => {
                let r = self.bricks[0];
                self.bricks.iter().all(|&b| b == r).then_some(m)
            }
            _ => None,
        }
    }

    /// Iterate the pool indices of all allocated (mixed) bricks.
    pub fn pool_bricks(&self) -> impl Iterator<Item = u32> + '_ {
        self.bricks.iter().filter_map(|b| match b.kind() {
            BrickRefKind::Pool(i) => Some(i),
            _ => None,
        })
    }

    /// Check the mask invariant. Intended for tests and debug asserts.
    pub fn invariant_holds(&self) -> bool {
        (0..CHUNK_BRICK_COUNT).all(|i| self.is_occupied(i) == !self.bricks[i].is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occupancy_tracks_refs() {
        let mut c = ChunkData::EMPTY;
        assert!(c.is_empty());
        c.set_brick(70, BrickRef::uniform(2));
        c.set_brick(5, BrickRef::pool(11));
        assert!(c.is_occupied(70) && c.is_occupied(5));
        assert_eq!(c.occupied_count(), 2);
        assert_eq!(c.pool_bricks().collect::<Vec<_>>(), vec![11]);
        c.set_brick(70, BrickRef::EMPTY);
        assert!(!c.is_occupied(70));
        assert!(c.invariant_holds());
        assert_eq!(ChunkData::uniform_of(3).uniform(), Some(3));
        assert_eq!(c.uniform(), None);
    }
}
