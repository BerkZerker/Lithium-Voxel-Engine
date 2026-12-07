//! Lithium core: the world data model shared by generation, streaming,
//! rendering and gameplay. Headless (no GPU or windowing dependency), so
//! everything here is unit tested with plain `cargo test`.
//!
//! The world is a stack of clipmap levels of 64^3-voxel chunks of 8^3-voxel
//! bricks, one material byte per voxel, held in pools whose indices are
//! also the GPU buffer indices:
//!
//! - [`Brick`] (occupancy mask + materials), [`ChunkData`] (512
//!   [`BrickRef`]s + a brick mask) and the packed `u32` references
//!   [`BrickRef`] / [`ChunkRef`] with their empty, uniform and unloaded
//!   sentinels; [`Pool`] stores bricks and chunks with a free list.
//! - [`Level`]: one toroidally addressed clipmap window of [`ChunkRef`]s;
//!   [`World`] owns the pools, the levels, the [`MaterialRegistry`], the
//!   [`DirtyTracker`] the GPU mirror reads and the [`EditedChunks`] store.
//! - Editing: [`Edit`] brushes applied at level 0 and propagated to the
//!   coarser levels with the any-rule (`lod`, `propagate`), undo/redo with
//!   [`EditHistory`], and edit-only save files (`save`).
//! - [`World::raycast`] / [`World::trace_from_level`]: the CPU twin of
//!   `trace.wgsl` (picking, physics, tests).
//! - Dynamic objects ([`object`]): pieces cut out of the world
//!   ([`World::cut_to_object`]) that move as rigid bodies
//!   ([`object::physics`]) and are traced like chunks.
//! - [`PackedChunk`]: a chunk built off-thread, inserted with
//!   [`World::insert_packed`]; [`AttributeLayer`] is the sparse per-voxel
//!   data extension point.
//!
//! See `ARCHITECTURE.md` §3-§5 for the design this implements.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

pub mod anchor;
pub mod attr;
pub mod brick;
pub mod chunk;
pub mod clock;
pub mod clouds;
pub mod command;
pub mod config;
pub mod console;
pub mod consts;
pub mod coords;
pub mod destruct;
pub mod dirty;
pub mod edit;
pub mod edited;
pub mod fixture;
pub mod flow;
pub mod foliage;
pub mod hash;
pub mod history;
pub mod journal;
pub mod level;
pub mod lod;
pub mod look;
pub mod materials;
pub mod object;
pub mod observe;
pub mod packed;
pub mod particle;
pub mod place;
pub mod pool;
pub mod propagate;
pub mod raycast;
pub mod refs;
pub mod residency;
pub mod save;
pub mod sea;
pub mod serial;
pub mod session;
pub mod sky;
pub mod state_hash;
pub mod stats;
pub mod sway;
pub mod sweep;
pub mod torch;
pub mod viewmodel;
pub mod water;
pub mod wind;
pub mod work;
pub mod world;

#[cfg(test)]
mod tests_cross;
#[cfg(any(test, feature = "testutil"))]
pub mod testutil;

pub use anchor::Anchor;
pub use attr::{AttributeLayer, StructureByte, StructureLayer, StructurePage};
pub use brick::Brick;
pub use chunk::ChunkData;
pub use clock::{DayCycle, DayPhase, StepPacer, WorldClock};
pub use command::{
    ClientId, Command, CommandError, CommandKind, CommandLog, CommandOutcome, CutCommand,
    FixedEdit, FixedPose, FixedState, Restore, SpawnCommand, SpawnShape,
};
pub use config::{ConfigError, DEFAULT_WINDOW, LevelConfig, WorldConfig};
pub use dirty::{DirtyTracker, IndexSet};
pub use edit::{ChunkRange, Edit, EditWrite};
pub use edited::{
    ChunkBase, ChunkDelta, ChunkKey, CoarseDerive, DeltaBase, DeltaBrick, EditedChunks, SPARSE_MAX,
    StoredChunk,
};
pub use history::EditHistory;
pub use level::{Level, RecenterDelta};
pub use materials::{GpuMaterial, MaterialRegistry};
pub use object::{ObjectId, ObjectSet, ObjectState, VoxelObject};
pub use packed::{
    ChunkKind, PackedChunk, PackedPart, ScheduledRecord, SimAttributePage, SimRecord,
};
pub use pool::{Pool, PoolFull};
pub use raycast::{Hit, Ray, TraceResult};
pub use refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};
pub use save::{
    BakeRecord, BodyRecord, ColumnLink, ColumnRecord, ColumnTile, FaceRecord, HeatCellRecord,
    HeatRecord, LoadedSave, ParkRecord, SaveError, SaveIdentity, SaveLayout, SaveMeta, SaveSection,
    SaveStats, SimSave, SimSaved, SpanRecord, StillRecord, StreamRecord, WaterRecord,
};
pub use session::{
    Beat, EntityStep, Host, HostStats, Session, SessionSlot, Slot, TickSystem, WorldSlot,
};
pub use stats::LevelStats;
pub use wind::{PrevailingWind, WindField, WindSettings};
pub use world::{BrickPool, ChunkPool, World, WorldError};

/// The game-facing API (API review): what a game built on Lithium uses to
/// configure a world, change it through commands, query it and register
/// content. Pools, brick and chunk references, the dirty tracker and
/// `ObjectId` slots are engine internals shared with `lithium-render` and
/// `lithium-stream` and are left out on purpose: games name things by
/// global coordinates and object serials.
pub mod prelude {
    pub use crate::command::{
        CommandHandler, CommandRegistry, CustomCommand, GustPreset, GustRegistry, Payload,
        PayloadReader,
    };
    pub use crate::consts::*;
    pub use crate::coords::*;
    pub use crate::destruct::{DebrisMode, MaterialPhysics, ToolPreset, ToolRegistry};
    pub use crate::materials::{self, Look};
    pub use crate::object::physics::{ExternalForces, Wrench};
    pub use crate::sweep::{Aabb, Sweep, SweepOptions, sweep_aabb};
    pub use crate::wind::WindSettings;
    pub use crate::{
        Anchor, AttributeLayer, ChunkKind, ChunkRange, Command, CommandError, CommandKind,
        CommandOutcome, CutCommand, Edit, EditHistory, EditWrite, FixedEdit, FixedState,
        GpuMaterial, Hit, LevelConfig, MaterialRegistry, ObjectState, PackedChunk, Ray,
        SaveIdentity, SaveMeta, Session, SpawnCommand, SpawnShape, TickSystem, TraceResult,
        VoxelObject, WindField, World, WorldConfig, WorldError,
    };
    pub use crate::{DayCycle, DayPhase, WorldClock};
}
