//! Memory and occupancy statistics for tools and the overlay.

use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::refs::{BrickRefKind, ChunkRefKind};
use crate::world::World;

/// Counts for one level's window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LevelStats {
    /// Table slots (window volume in chunks).
    pub slots: u32,
    /// Slots not generated yet.
    pub unloaded: u32,
    /// Generated, fully air (no chunk allocated).
    pub empty_chunks: u32,
    /// Uniform chunks: `ChunkRef::uniform` sentinels, nothing allocated.
    pub uniform_chunks: u32,
    /// Allocated (pool) chunks.
    pub mixed_chunks: u32,
    /// Pool bricks referenced by this level.
    pub pool_bricks: u32,
    /// Uniform brick refs (no pool entry) in this level.
    pub uniform_bricks: u32,
}

impl LevelStats {
    /// Loaded slots (anything but `UNLOADED`).
    pub fn loaded(&self) -> u32 {
        self.slots - self.unloaded
    }

    /// Allocated chunks (uniform chunks cost no pool entry).
    pub fn allocated_chunks(&self) -> u32 {
        self.mixed_chunks
    }

    /// Bytes of pool storage this level uses (bricks + chunks).
    pub fn bytes(&self) -> u64 {
        self.pool_bricks as u64 * size_of::<Brick>() as u64
            + self.allocated_chunks() as u64 * size_of::<ChunkData>() as u64
    }
}

/// Bytes in a mebibyte, for reporting.
pub const MIB: f64 = 1024.0 * 1024.0;

impl World {
    /// Walk `level`'s table and count what it holds.
    pub fn level_stats(&self, level: usize) -> LevelStats {
        let Some(l) = self.levels.get(level) else {
            return LevelStats::default();
        };
        let mut s = LevelStats {
            slots: l.table.len() as u32,
            ..Default::default()
        };
        for r in &l.table {
            match r.kind() {
                ChunkRefKind::Unloaded => s.unloaded += 1,
                ChunkRefKind::Empty => s.empty_chunks += 1,
                ChunkRefKind::Uniform(_) => s.uniform_chunks += 1,
                ChunkRefKind::Pool(ci) => {
                    let c = self.chunks.get(ci);
                    s.mixed_chunks += 1;
                    for b in &c.bricks {
                        match b.kind() {
                            BrickRefKind::Pool(_) => s.pool_bricks += 1,
                            BrickRefKind::Uniform(_) => s.uniform_bricks += 1,
                            BrickRefKind::Empty => {}
                        }
                    }
                }
            }
        }
        s
    }

    /// Bytes of live pool entries (bricks + chunks) across all levels.
    pub fn pool_bytes(&self) -> u64 {
        self.bricks.used_bytes() + self.chunks.used_bytes()
    }
}

#[cfg(test)]
mod tests {
    use crate::config::{LevelConfig, WorldConfig};
    use glam::{IVec3, UVec3};

    #[test]
    fn counts_match_contents() {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(2),
            max_trace_distance: f32::INFINITY,
        }]));
        w.set_voxel(0, IVec3::ZERO, 1).unwrap();
        w.insert_packed(0, IVec3::new(-1, 0, 0), &crate::PackedChunk::uniform(2))
            .unwrap();
        w.insert_packed(0, IVec3::new(-1, -1, 0), &crate::PackedChunk::empty())
            .unwrap();
        let s = w.level_stats(0);
        assert_eq!(s.slots, 8);
        assert_eq!(s.unloaded, 5);
        assert_eq!(
            (s.empty_chunks, s.uniform_chunks, s.mixed_chunks),
            (1, 1, 1)
        );
        assert_eq!((s.pool_bricks, s.uniform_bricks), (1, 0));
        assert_eq!(s.bytes(), 576 + 2112);
        assert_eq!(w.pool_bytes(), s.bytes());
    }
}
