//! A chunk packed off-thread, ready to be inserted into a [`crate::World`],
//! and the simulation record a stored chunk carries ([`SimRecord`]).

use crate::attr::StructurePage;
use crate::brick::{Brick, BrickMaterials};
use crate::chunk::ChunkData;
use crate::refs::BrickRefKind;

/// What a generated or rebuilt chunk turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkKind {
    /// Entirely air; stored as `ChunkRef::EMPTY`, nothing allocated.
    Empty,
    /// Every brick is uniform with this material.
    Uniform(u8),
    /// Anything else.
    Mixed,
}

/// A chunk whose mixed bricks are not in the pool yet. `data`'s pool refs
/// are indices into `mixed`; [`crate::World::insert_packed`] allocates them
/// and rewrites the refs. Building one needs no access to the world, so it
/// can happen on any thread.
#[derive(Debug, Clone, Default)]
pub struct PackedChunk {
    /// Brick table with pool refs local to `mixed`.
    pub data: ChunkData,
    /// The non-uniform, non-empty bricks.
    pub mixed: Vec<Brick>,
    /// The materials of each of `mixed` (same order), when the packer
    /// computed them (the generator's workers do); empty otherwise, and
    /// the inserted bricks' materials are then unknown. A cache of
    /// `mixed`: not part of equality.
    pub materials: Vec<BrickMaterials>,
    /// Pending tick-simulation work of a level 0 chunk in the edited
    /// store (it left its window while the simulation had work in it);
    /// `None` for generated chunks and chunks with nothing pending.
    /// [`crate::World::restore_stored`] hands it back to
    /// [`crate::EditedChunks`]' frozen records.
    pub sim: Option<Box<SimRecord>>,
    /// The structure pages of a level 0 chunk (`crate::attr::StructureLayer`),
    /// in brick index order; empty for generated chunks and coarse
    /// chunks. An object's pages are keyed by
    /// [`crate::object::object_brick_key`] across all its chunks.
    pub structure: Vec<StructurePage>,
    /// An object's further chunks (objects larger than 4 m), sorted by
    /// offset `(z, y, x)`, none all air; empty for world chunks and
    /// objects of one chunk. `data` and `mixed` are the chunk at offset
    /// zero.
    pub parts: Vec<PackedPart>,
}

/// A further chunk of an object larger than one chunk: its place in the
/// object's grid of chunks and its voxels (pool refs local to `mixed`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackedPart {
    /// Chunk offset in the object grid, each axis in
    /// `0..crate::object::MAX_OBJECT_CHUNKS`, not all zero.
    pub offset: glam::IVec3,
    /// Brick table with pool refs local to `mixed`.
    pub data: ChunkData,
    /// The non-uniform, non-empty bricks.
    pub mixed: Vec<Brick>,
}

impl PartialEq for PackedChunk {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
            && self.mixed == other.mixed
            && self.sim == other.sim
            && self.structure == other.structure
            && self.parts == other.parts
    }
}

impl Eq for PackedChunk {}

/// A scheduled tick-simulation entry of a chunk that is not being
/// simulated, its due tick relative to [`SimRecord::tick`] (negative
/// when overdue).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScheduledRecord {
    /// `due - SimRecord::tick`.
    pub delay: i64,
    /// Priority within a tick (lower first).
    pub prio: i8,
    /// Chunk-local voxel index `x + y*64 + z*4096`.
    pub voxel: u32,
    /// Rule id (saves map ids through rule names).
    pub rule: u16,
    /// Rule data (what a burning voxel was, a growth stage, ...).
    pub payload: u16,
}

/// One page of per-voxel simulation data of a brick (water fill levels
/// and later rules; no rule needs one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimAttributePage {
    /// Attribute layer (assigned by the simulation; saves keep it).
    pub layer: u16,
    /// Brick index in the chunk (`x + y*8 + z*64`).
    pub brick: u16,
    /// One value per voxel.
    pub values: Box<[u32; 512]>,
}

/// The tick simulation's state of one level 0 chunk while it is not
/// simulated (its neighbourhood not loaded, evicted, or in a save): plain
/// data, so `lithium-core` stores and saves it without knowing the rules.
/// `lithium-sim` freezes a chunk into a record and thaws it when the
/// chunk is loaded again; its time stands still meanwhile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SimRecord {
    /// Simulation tick at which the chunk stopped being simulated.
    pub tick: u64,
    /// Awake bricks (bit = brick index, the occupancy layout).
    pub awake: [u64; 8],
    /// Ticks since a rule last reported activity, for the awake bricks
    /// whose count is not 0, by brick index (ascending): when they sleep.
    pub quiet: Vec<(u16, u8)>,
    /// Disturbed voxel masks of the bricks that have any, by brick index
    /// (ascending).
    pub disturbed: Vec<(u16, [u64; 8])>,
    /// Voxels commands wrote that the on-place rules have not seen yet,
    /// by brick index (ascending): a chunk that cannot simulate keeps its
    /// command writes, and their rules run when it thaws.
    pub placed: Vec<(u16, [u64; 8])>,
    /// Pending scheduled entries, sorted.
    pub scheduled: Vec<ScheduledRecord>,
    /// Per-voxel simulation data pages, sorted by (layer, brick).
    pub attributes: Vec<SimAttributePage>,
}

impl SimRecord {
    /// Whether the record holds nothing (no awake brick, no pending
    /// entry, no disturbed voxel, no attribute).
    pub fn is_empty(&self) -> bool {
        self.awake == [0; 8]
            && self.disturbed.is_empty()
            && self.placed.is_empty()
            && self.scheduled.is_empty()
            && self.attributes.is_empty()
    }
}

impl PackedChunk {
    /// An all-air chunk.
    pub fn empty() -> Self {
        Self::default()
    }

    /// A chunk whose every brick is uniform `material`.
    pub fn uniform(material: u8) -> Self {
        Self {
            data: ChunkData::uniform_of(material),
            mixed: Vec::new(),
            materials: Vec::new(),
            sim: None,
            structure: Vec::new(),
            parts: Vec::new(),
        }
    }

    /// Reset to all air, keeping the `mixed` allocation.
    pub fn clear(&mut self) {
        self.data = ChunkData::EMPTY;
        self.mixed.clear();
        self.materials.clear();
        self.sim = None;
        self.structure.clear();
        self.parts.clear();
    }

    /// Classify the chunk.
    pub fn kind(&self) -> ChunkKind {
        if self.data.is_empty() {
            ChunkKind::Empty
        } else if let Some(m) = self.data.uniform() {
            ChunkKind::Uniform(m)
        } else {
            ChunkKind::Mixed
        }
    }

    /// Number of bricks stored as uniform refs.
    pub fn uniform_brick_count(&self) -> u32 {
        self.data
            .bricks
            .iter()
            .filter(|b| matches!(b.kind(), BrickRefKind::Uniform(_)))
            .count() as u32
    }
}
