//! The 64^3 scratch buffer generators write into.

use std::any::Any;

use glam::IVec3;
use lithium_core::brick::BrickMaterials;
use lithium_core::consts::{CHUNK_SIZE, CHUNK_VOXELS, chunk_voxel_index};
use lithium_core::{Brick, BrickRef, ChunkKind, PackedChunk, World, WorldError};

/// One chunk's voxels as a flat `u8` array (256 KB), index
/// `x + y*64 + z*4096`. Reuse one per worker thread.
pub struct ChunkBuilder {
    voxels: Box<[u8]>,
    scratch: Option<Box<dyn Any + Send>>,
}

impl Default for ChunkBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ChunkBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChunkBuilder").finish_non_exhaustive()
    }
}

impl ChunkBuilder {
    /// An all-air builder.
    pub fn new() -> Self {
        Self {
            voxels: vec![0u8; CHUNK_VOXELS].into_boxed_slice(),
            scratch: None,
        }
    }

    /// Set every voxel to air.
    pub fn clear(&mut self) {
        self.voxels.fill(0);
    }

    /// Set every voxel to `material`.
    pub fn fill(&mut self, material: u8) {
        self.voxels.fill(material);
    }

    /// Material at chunk-local `(x, y, z)`, each in `0..64`.
    #[inline]
    pub fn get(&self, x: u32, y: u32, z: u32) -> u8 {
        self.voxels[chunk_voxel_index(x, y, z)]
    }

    /// Set chunk-local `(x, y, z)` to `material`.
    #[inline]
    pub fn set(&mut self, x: u32, y: u32, z: u32, material: u8) {
        self.voxels[chunk_voxel_index(x, y, z)] = material;
    }

    /// Set `p` (chunk-local, may be out of range) to `material` if it is
    /// inside the chunk and currently air. Returns whether it wrote.
    #[inline]
    pub fn set_if_air(&mut self, p: IVec3, material: u8) -> bool {
        if Self::in_bounds(p) {
            let v = &mut self.voxels[chunk_voxel_index(p.x as u32, p.y as u32, p.z as u32)];
            if *v == 0 {
                *v = material;
                return true;
            }
        }
        false
    }

    /// Set `p` (chunk-local, may be out of range) to `material` if inside.
    #[inline]
    pub fn set_clipped(&mut self, p: IVec3, material: u8) {
        if Self::in_bounds(p) {
            self.voxels[chunk_voxel_index(p.x as u32, p.y as u32, p.z as u32)] = material;
        }
    }

    /// Whether chunk-local `p` is inside the chunk.
    #[inline]
    pub fn in_bounds(p: IVec3) -> bool {
        p.cmpge(IVec3::ZERO).all() && p.cmplt(IVec3::splat(CHUNK_SIZE as i32)).all()
    }

    /// The raw voxel array.
    pub fn voxels(&self) -> &[u8] {
        &self.voxels
    }

    /// Take generator-specific scratch state of type `T` (created with
    /// `Default` if absent or of another type). Give it back with
    /// [`ChunkBuilder::put_scratch`] so the next chunk reuses its allocations.
    pub fn take_scratch<T: Default + Send + 'static>(&mut self) -> Box<T> {
        self.scratch
            .take()
            .and_then(|s| s.downcast::<T>().ok())
            .unwrap_or_default()
    }

    /// Return scratch state taken with [`ChunkBuilder::take_scratch`].
    pub fn put_scratch<T: Send + 'static>(&mut self, scratch: Box<T>) {
        self.scratch = Some(scratch);
    }

    /// Pack into brick form, detecting empty and uniform bricks.
    pub fn pack(&self) -> PackedChunk {
        let mut out = PackedChunk::empty();
        self.pack_into(&mut out);
        out
    }

    /// Pack into `out` (cleared first, allocation reused).
    pub fn pack_into(&self, out: &mut PackedChunk) {
        out.clear();
        let mut b = Brick::EMPTY;
        for bz in 0..8u32 {
            for by in 0..8u32 {
                for bx in 0..8u32 {
                    for z in 0..8u32 {
                        for y in 0..8u32 {
                            let src = chunk_voxel_index(bx * 8, by * 8 + y, bz * 8 + z);
                            let dst = (y * 8 + z * 64) as usize;
                            b.voxels[dst..dst + 8].copy_from_slice(&self.voxels[src..src + 8]);
                        }
                    }
                    b.rebuild_occupancy();
                    let r = if b.is_empty() {
                        BrickRef::EMPTY
                    } else if let Some(m) = b.is_uniform() {
                        BrickRef::uniform(m)
                    } else {
                        out.mixed.push(b);
                        out.materials.push(BrickMaterials::of(&b.voxels));
                        BrickRef::pool(out.mixed.len() as u32 - 1)
                    };
                    let i = lithium_core::consts::brick_index(bx, by, bz);
                    out.data.set_brick(i, r);
                }
            }
        }
    }

    /// Pack and insert into `world` at `level`/`coord`, allocating bricks
    /// from the world's pools. Returns what the chunk turned out to be.
    pub fn finish(
        &self,
        world: &mut World,
        level: usize,
        coord: IVec3,
    ) -> Result<ChunkKind, WorldError> {
        world.insert_packed(level, coord, &self.pack())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::config::{LevelConfig, WorldConfig};
    use lithium_core::testutil::mat::{DIRT, STONE};

    #[test]
    fn pack_detects_empty_uniform_and_mixed() {
        let mut b = ChunkBuilder::new();
        assert_eq!(b.pack().kind(), ChunkKind::Empty);
        b.fill(STONE);
        let p = b.pack();
        assert_eq!(p.kind(), ChunkKind::Uniform(STONE));
        assert!(p.mixed.is_empty());
        b.set(9, 0, 0, DIRT);
        b.set(63, 63, 63, 0);
        let p = b.pack();
        assert_eq!(p.kind(), ChunkKind::Mixed);
        assert_eq!(p.mixed.len(), 2);
        assert_eq!(p.uniform_brick_count(), 510);
        // The workers' material summaries ride along into the pool.
        let want: Vec<_> = p
            .mixed
            .iter()
            .map(|b| BrickMaterials::of(&b.voxels))
            .collect();
        assert_eq!(p.materials, want);

        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: glam::UVec3::splat(2),
            max_trace_distance: f32::INFINITY,
        }]));
        assert_eq!(b.finish(&mut w, 0, IVec3::ZERO).unwrap(), ChunkKind::Mixed);
        assert_eq!(w.bricks.used(), 2);
        assert!(w.bricks.materials().iter().all(|m| m.ids().is_some()));
        assert_eq!(w.get_voxel(0, IVec3::new(9, 0, 0)), DIRT);
        assert_eq!(w.get_voxel(0, IVec3::new(63, 63, 63)), 0);
        assert_eq!(w.get_voxel(0, IVec3::new(62, 63, 63)), STONE);
        for (i, &m) in b.voxels().iter().enumerate().step_by(997) {
            let v = IVec3::new((i % 64) as i32, ((i / 64) % 64) as i32, (i / 4096) as i32);
            assert_eq!(w.get_voxel(0, v), m);
        }
    }

    #[test]
    fn scratch_roundtrip() {
        let mut b = ChunkBuilder::new();
        let mut s = b.take_scratch::<Vec<u32>>();
        s.push(5);
        b.put_scratch(s);
        assert_eq!(*b.take_scratch::<Vec<u32>>(), vec![5]);
        // Wrong type yields a fresh default.
        assert_eq!(*b.take_scratch::<String>(), "");
    }
}
