//! Packed `u32` references into the brick and chunk pools (§4.3).

use bytemuck::{Pod, Zeroable};

/// Reference to a brick from a chunk's brick table.
///
/// - `0xFFFF_FFFF` = empty (all air)
/// - `0x8000_0000 | material` = uniform brick, fully solid with one material,
///   no pool entry
/// - otherwise = index into the brick pool (`< 0x8000_0000`)
///
/// WGSL twin: plain `u32` entries of `ChunkData.bricks`.
#[repr(transparent)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Eq, Hash)]
pub struct BrickRef(pub u32);

const _: () = assert!(size_of::<BrickRef>() == 4);

/// Decoded form of a [`BrickRef`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrickRefKind {
    /// All air.
    Empty,
    /// Fully solid with this material.
    Uniform(u8),
    /// Index into the brick pool.
    Pool(u32),
}

impl BrickRef {
    /// All-air brick.
    pub const EMPTY: BrickRef = BrickRef(0xFFFF_FFFF);
    /// High bit marking a uniform brick; the low byte is the material.
    pub const UNIFORM_FLAG: u32 = 0x8000_0000;
    /// Largest valid pool index (exclusive).
    pub const MAX_POOL_INDEX: u32 = 0x8000_0000;

    /// A uniform brick of `material`; material 0 yields [`BrickRef::EMPTY`].
    #[inline]
    pub const fn uniform(material: u8) -> Self {
        if material == 0 {
            Self::EMPTY
        } else {
            BrickRef(Self::UNIFORM_FLAG | material as u32)
        }
    }

    /// A reference to pool entry `index`.
    #[inline]
    pub const fn pool(index: u32) -> Self {
        debug_assert!(index < Self::MAX_POOL_INDEX);
        BrickRef(index)
    }

    /// Decode the reference.
    #[inline]
    pub const fn kind(self) -> BrickRefKind {
        if self.0 == Self::EMPTY.0 {
            BrickRefKind::Empty
        } else if self.0 & Self::UNIFORM_FLAG != 0 {
            BrickRefKind::Uniform((self.0 & 0xFF) as u8)
        } else {
            BrickRefKind::Pool(self.0)
        }
    }

    /// True for [`BrickRef::EMPTY`].
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == Self::EMPTY.0
    }
}

impl std::fmt::Debug for BrickRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BrickRef({:?})", self.kind())
    }
}

/// Reference to a chunk from a level's toroidal table.
///
/// - `0xFFFF_FFFF` = empty (fully air, nothing allocated)
/// - `0xFFFF_FFFE` = unloaded (not generated yet; the tracer falls back
///   to the next coarser level over it, the coarsest level reads it as air)
/// - `0x8000_0000 | material` = uniform chunk, all 64^3 voxels solid with one
///   material, no `ChunkData` allocated (deep underground; same encoding as
///   a uniform [`BrickRef`])
/// - otherwise = index into the chunk pool (`< 0x8000_0000`)
///
/// WGSL twin: plain `u32` entries of `level_tables`.
#[repr(transparent)]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Eq, Hash)]
pub struct ChunkRef(pub u32);

const _: () = assert!(size_of::<ChunkRef>() == 4);

/// Decoded form of a [`ChunkRef`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkRefKind {
    /// Generated and fully air.
    Empty,
    /// Not generated yet.
    Unloaded,
    /// Fully solid with this material, nothing allocated.
    Uniform(u8),
    /// Index into the chunk pool.
    Pool(u32),
}

impl ChunkRef {
    /// Generated, fully air.
    pub const EMPTY: ChunkRef = ChunkRef(0xFFFF_FFFF);
    /// Not generated yet.
    pub const UNLOADED: ChunkRef = ChunkRef(0xFFFF_FFFE);
    /// High bit marking a uniform chunk; the low byte is the material.
    pub const UNIFORM_FLAG: u32 = 0x8000_0000;
    /// Largest valid pool index (exclusive).
    pub const MAX_POOL_INDEX: u32 = 0x8000_0000;

    /// A reference to pool entry `index`.
    #[inline]
    pub const fn pool(index: u32) -> Self {
        debug_assert!(index < Self::MAX_POOL_INDEX);
        ChunkRef(index)
    }

    /// A uniform chunk of `material`; material 0 yields [`ChunkRef::EMPTY`].
    #[inline]
    pub const fn uniform(material: u8) -> Self {
        if material == 0 {
            Self::EMPTY
        } else {
            ChunkRef(Self::UNIFORM_FLAG | material as u32)
        }
    }

    /// Decode the reference.
    #[inline]
    pub const fn kind(self) -> ChunkRefKind {
        match self.0 {
            0xFFFF_FFFF => ChunkRefKind::Empty,
            0xFFFF_FFFE => ChunkRefKind::Unloaded,
            i if i & Self::UNIFORM_FLAG != 0 => ChunkRefKind::Uniform((i & 0xFF) as u8),
            i => ChunkRefKind::Pool(i),
        }
    }

    /// The pool index, if this references an allocated chunk.
    #[inline]
    pub const fn index(self) -> Option<u32> {
        match self.kind() {
            ChunkRefKind::Pool(i) => Some(i),
            _ => None,
        }
    }
}

impl std::fmt::Debug for ChunkRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ChunkRef({:?})", self.kind())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(BrickRef::EMPTY.kind(), BrickRefKind::Empty);
        assert_eq!(BrickRef::uniform(3).kind(), BrickRefKind::Uniform(3));
        assert_eq!(BrickRef::uniform(255).kind(), BrickRefKind::Uniform(255));
        assert_eq!(BrickRef::uniform(0), BrickRef::EMPTY);
        assert_eq!(BrickRef::pool(0).kind(), BrickRefKind::Pool(0));
        assert_eq!(BrickRef::pool(12345).kind(), BrickRefKind::Pool(12345));
        assert_eq!(ChunkRef::EMPTY.kind(), ChunkRefKind::Empty);
        assert_eq!(ChunkRef::UNLOADED.kind(), ChunkRefKind::Unloaded);
        assert_eq!(ChunkRef::pool(9).index(), Some(9));
        assert_eq!(ChunkRef::UNLOADED.index(), None);
        assert_eq!(ChunkRef::uniform(1).kind(), ChunkRefKind::Uniform(1));
        assert_eq!(ChunkRef::uniform(255).kind(), ChunkRefKind::Uniform(255));
        assert_eq!(ChunkRef::uniform(255).index(), None);
        assert_eq!(ChunkRef::uniform(0), ChunkRef::EMPTY);
        assert_eq!(ChunkRef::uniform(7).0, 0x8000_0007);
    }
}
