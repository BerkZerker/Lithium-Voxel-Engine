//! What the edited store keeps per chunk ([`StoredChunk`]) and where the
//! base of a level 0 delta comes from ([`ChunkBase`]).

use std::fmt;
use std::mem::size_of;
use std::sync::Arc;

use glam::IVec3;

use super::delta::ChunkDelta;
use crate::attr::StructurePage;
use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::consts::BRICK_VOXELS;
use crate::packed::{ChunkKind, PackedChunk, SimRecord};

/// The generator's chunks: the base every level 0 [`ChunkDelta`] against
/// [`super::DeltaBase::Generated`] is restored onto, and the coarse
/// chunks a derivation patches ([`crate::World::derive_coarse_now`]). The
/// streamer installs its generator ([`crate::World::set_chunk_base`]); a
/// world without one stores its edited chunks against air. A game's
/// generator must stay a pure function of the level and chunk coordinate
/// for the world's seed, generator version, pipeline and material table
/// (`docs/systems/extending.md`).
pub trait ChunkBase: Send + Sync {
    /// Generate chunk `coord` of level `lod` into `out` (its allocations
    /// kept).
    fn base_chunk(&self, lod: u8, coord: IVec3, out: &mut PackedChunk);
}

/// The world's [`ChunkBase`], if it has one.
#[derive(Clone, Default)]
pub(crate) struct BaseSource(pub(crate) Option<Arc<dyn ChunkBase>>);

impl fmt::Debug for BaseSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "BaseSource(generator)"
        } else {
            "BaseSource(none)"
        })
    }
}

/// An edited level 0 chunk kept outside its window. Coarse chunks are
/// never stored: they are derived from level 0 when they load
/// (`derive.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredChunk {
    /// A level 0 chunk as its difference from its base.
    Delta(ChunkDelta),
}

/// Bytes a whole chunk would take in the store: its brick table, mixed
/// bricks and structure pages (what the store held per chunk before; size
/// reports compare against it).
pub fn whole_chunk_bytes(p: &PackedChunk) -> usize {
    size_of::<ChunkData>()
        + p.mixed.len() * size_of::<Brick>()
        + p.structure.len() * (size_of::<StructurePage>() + BRICK_VOXELS)
}

impl StoredChunk {
    /// What the chunk is once restored.
    pub fn kind(&self) -> ChunkKind {
        match self {
            StoredChunk::Delta(d) => d.kind(),
        }
    }

    /// Mixed bricks of the restored chunk (the pool room it needs).
    pub fn mixed_count(&self) -> usize {
        match self {
            StoredChunk::Delta(d) => d.mixed_count(),
        }
    }

    /// Content hash of the chunk ([`crate::state_hash::packed_hash`]),
    /// without restoring it.
    pub fn content_hash(&self) -> u64 {
        match self {
            StoredChunk::Delta(d) => d.content_hash(),
        }
    }

    /// The chunk's structure pages.
    pub fn structure(&self) -> &[StructurePage] {
        match self {
            StoredChunk::Delta(d) => &d.structure,
        }
    }

    /// The chunk's frozen simulation record.
    pub fn sim(&self) -> Option<&SimRecord> {
        match self {
            StoredChunk::Delta(d) => d.sim.as_deref(),
        }
    }

    pub(crate) fn sim_slot(&mut self) -> &mut Option<Box<SimRecord>> {
        match self {
            StoredChunk::Delta(d) => &mut d.sim,
        }
    }

    /// The delta of a level 0 chunk.
    pub fn delta(&self) -> Option<&ChunkDelta> {
        match self {
            StoredChunk::Delta(d) => Some(d),
        }
    }

    /// Bytes held.
    pub fn bytes(&self) -> usize {
        match self {
            StoredChunk::Delta(d) => d.bytes(),
        }
    }
}
