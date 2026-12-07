//! The CPU world: pools, levels, palette and dirty tracking (§4.5).

use glam::{DVec3, IVec3};
use thiserror::Error;

use crate::attr::AttributeSet;
use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::clock::WorldClock;
use crate::command::CommandLog;
use crate::config::WorldConfig;
use crate::consts::brick_index_v;
use crate::coords::{split_voxel, world_to_chunk_d};
use crate::destruct::material::MaterialPhysics;
use crate::dirty::DirtyTracker;
use crate::edited::EditedChunks;
use crate::journal::ChangeJournal;
use crate::level::{Level, RecenterDelta};
use crate::materials::{GpuMaterial, MaterialRegistry, PaletteError};
use crate::object::ObjectSet;
use crate::object::far::FarObjects;
use crate::pool::{Pool, PoolFull};
use crate::refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};

/// Pool of bricks; the index is the GPU `bricks` buffer index.
pub use crate::pool::BrickPool;
/// Pool of chunks; the index is the GPU `chunks` buffer index.
pub type ChunkPool = Pool<ChunkData>;

/// Errors from world mutation. None of them leave the world inconsistent.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum WorldError {
    /// The brick pool is exhausted.
    #[error("brick pool full: {0}")]
    BrickPoolFull(PoolFull),
    /// The chunk pool is exhausted.
    #[error("chunk pool full: {0}")]
    ChunkPoolFull(PoolFull),
    /// The level index does not exist.
    #[error("level {0} does not exist")]
    NoSuchLevel(usize),
    /// The chunk is outside the level's current window.
    #[error("chunk {coord} is outside level {level}'s window")]
    OutOfWindow {
        /// Level index.
        level: usize,
        /// Level-local chunk coordinate.
        coord: IVec3,
    },
    /// The world already holds `object::MAX_OBJECTS` objects.
    #[error("too many objects")]
    TooManyObjects,
    /// An object would span more than `object::OBJECT_GRID` voxels.
    #[error("the region is larger than an object can be (4 m)")]
    ObjectTooLarge,
    /// An object must hold at least one solid voxel.
    #[error("an object needs at least one solid voxel")]
    EmptyObject,
    /// The edited-chunk store is over
    /// [`WorldConfig::edited_store_cap_bytes`]; new edits are refused
    /// until it shrinks (save, or move back to the stored chunks).
    #[error("edited-chunk store full ({bytes} bytes, cap {cap})")]
    EditedStoreFull {
        /// Bytes stored.
        bytes: usize,
        /// The cap.
        cap: usize,
    },
    /// A stored level 0 chunk is kept against the generator's chunk, but
    /// no generator gave it ([`World::set_chunk_base`]).
    #[error("chunk {0} is stored against the generator, and the world has no chunk base")]
    NoChunkBase(IVec3),
}

/// The world: the CPU source of truth that the GPU mirrors.
#[derive(Debug, Clone)]
pub struct World {
    /// Configuration the world was built with.
    pub config: WorldConfig,
    /// Brick storage shared by all levels.
    pub bricks: BrickPool,
    /// Chunk storage shared by all levels.
    pub chunks: ChunkPool,
    /// Clipmap levels, finest first.
    pub levels: Vec<Level>,
    /// Propagation's reused buffers and its counters
    /// (`crate::propagate`). Presentation bookkeeping, never state.
    pub(crate) propagation: crate::propagate::PropagationScratch,
    /// Materials: GPU palette entries and destruction physics.
    pub materials: MaterialRegistry,
    /// What the GPU mirror must re-upload.
    pub dirty: DirtyTracker,
    /// Chunks that differ from the generator (kept across eviction).
    pub edited: EditedChunks,
    /// Dynamic voxel objects (§4.8); their bricks and brick tables live in
    /// `bricks` and `chunks`.
    pub objects: ObjectSet,
    /// Objects parked outside the level 0 window, by serial.
    pub far_objects: FarObjects,
    /// The contact solver's warm starts: last step's impulse per contact,
    /// keyed by serials (`crate::object::physics`). World state: saved
    /// (format 29) and folded into [`World::state_hash`], so a load goes
    /// on as the run that saved did.
    pub(crate) contact_warm: crate::object::physics::WarmCache,
    /// Per-voxel attribute layers keyed by level 0 brick coordinate, and
    /// their GPU page table (§4.7).
    pub attributes: AttributeSet,
    /// One CPU-only structure byte per level 0 voxel (grain, piece
    /// colour, built), keyed by storage-brick coordinate; it travels
    /// with the edited-chunk store (`crate::attr::StructureLayer`).
    pub structure_layer: crate::attr::StructureLayer,
    /// Wear points of level 0 voxels a hits tool struck and their fades
    /// (`crate::destruct::WearLayer`): world state, hashed, saved (D4).
    pub wear: crate::destruct::WearLayer,
    /// Applied commands, while recording (`crate::command`).
    pub log: CommandLog,
    /// The load track: recording which level 0 chunks are loaded at each
    /// step, or answering from a recorded one in a replay
    /// (`crate::residency`). Never saved or hashed.
    pub residency: crate::residency::Residency,
    /// Simulation time in whole steps (advanced by
    /// [`crate::Session::step`]; never by wall clock).
    pub clock: WorldClock,
    /// Level 0 writes as they happen, while a tick simulation records
    /// them (`crate::journal`; off by default).
    pub changes: ChangeJournal,
    /// What the world did, for presentation-only observers (sound):
    /// brick changes, applied commands, impacts. Never saved or hashed.
    pub observe: crate::observe::Observer,
    /// The tick simulation's running state hash (`lithium-sim` writes it
    /// every tick; 0 without a simulation), folded into
    /// [`World::state_hash`] so pending simulation work is state too.
    pub sim_hash: u64,
    /// The players' state hash (`lithium-entity` writes it every step:
    /// transforms and movement state; 0 without players), folded
    /// into [`World::state_hash`] when not 0, so a world without
    /// players hashes as before.
    pub entity_hash: u64,
    /// The level 0 chunks real brick writes changed since the last take
    /// (networking.md §11: a server hashes only those at a checkpoint).
    /// Off unless networking enables it, so single player pays one
    /// untaken branch per brick write.
    pub changed_chunks: ChangedChunks,
    /// The world's wind (`crate::wind`): a session setting shared by
    /// every participant (saves keep its settings by name); the tick
    /// simulation reads only its quantised prevailing term.
    pub wind: crate::wind::WindField,
    /// The world's sea (`crate::sea`, the pack's `wind.toml` `[sea]`): how
    /// high the wind raises still water's waves, their shape and their
    /// push. A session setting as the wind is (saves keep it by name;
    /// [`crate::CommandKind::SetSea`] changes it): the waves are drawn
    /// from it and move what floats and swims.
    pub sea: crate::sea::SeaSettings,
    /// Display levels of partial liquid voxels (`crate::water`), written
    /// by the water simulation, mirrored to a GPU attribute layer.
    pub water_levels: crate::water::WaterLevels,
    /// The liquid's flow where objects sample it (`crate::flow`):
    /// [`crate::flow::SurfaceFlow`] until the water simulation installs
    /// its own. Presentation-grade input to object physics, never state.
    pub flow: std::sync::Arc<dyn crate::flow::FlowSampler>,
    /// The sea's waves at the current step (`crate::sea`): what buoyancy
    /// and the swimmer read still water's surface. Derived from the
    /// settings, the wind and the clock by [`crate::sea::Sea::prepare`]
    /// before a step's entities and physics; never saved, never hashed.
    pub waves: crate::sea::Sea,
    /// Force events applied since the water simulation last took them
    /// ([`World::take_blasts`], at most
    /// [`crate::destruct::MAX_PENDING_BLASTS`]).
    pub(crate) blasts: Vec<crate::destruct::Blast>,
    /// The carried objects of the last step and the targets the players
    /// drove them to (`crate::object::carry`), by serial: presentation
    /// only (the app draws a carried object where the camera holds it);
    /// rebuilt every step, never saved or hashed.
    pub carried: Vec<(u64, glam::DVec3)>,
    /// Serials of the placements applied since the water
    /// simulation's last tick ([`World::mark_placements_taken`]; at most
    /// `place::MAX_UNTAKEN_PLACEMENTS`, oldest first). Not saved.
    pub(crate) untaken: Vec<u64>,
    /// The CPU tracer's object broad phase, built when the objects change
    /// (`crate::object::cull_cache`; presentation only, never state).
    pub(crate) object_cull: crate::object::ObjectCullCache,
    /// The handlers of game-defined commands (`crate::command::custom`):
    /// registered before the first step, closed with the materials.
    pub commands: crate::command::CommandRegistry,
    /// The placement patterns `CommandKind::Place` lays
    /// (`crate::place`): registered before the first step (the content
    /// pack's `patterns.toml`, a game's own), closed with the materials.
    pub patterns: crate::place::PatternRegistry,
    /// One record per placement, for snapping (`crate::place::records`,
    /// P10): world state, hashed and saved.
    pub placements: crate::place::Placements,
    /// Detached foliage waiting to be checked or falling
    /// (`crate::foliage`): world state, hashed (when not empty), saved
    /// and undoable.
    pub foliage: crate::foliage::FoliageFalls,
    /// Bricks written since the last ask that took ground from fixtures
    /// (`crate::fixture`); transient, never saved or hashed.
    pub fixtures: crate::fixture::Fixtures,
    /// Bumped on every palette change ([`World::register_material`],
    /// [`World::materials_changed`]) so the GPU mirror re-uploads it.
    palette_generation: u64,
}

impl World {
    /// Register a material with its look and physics (see
    /// [`MaterialRegistry::register`]) and mark the palette changed, so
    /// the renderer uploads it before the next frame.
    pub fn register_material(
        &mut self,
        name: &str,
        material: GpuMaterial,
        physics: MaterialPhysics,
    ) -> Result<u8, PaletteError> {
        let id = self.materials.register(name, material, physics)?;
        self.materials_changed();
        Ok(id)
    }

    /// Call after changing [`World::materials`] directly (replacing the
    /// palette, for example): the renderer re-uploads it.
    pub fn materials_changed(&mut self) {
        self.palette_generation += 1;
    }

    /// Changes whenever the palette changes; compare with the value seen
    /// at the last upload.
    pub fn palette_generation(&self) -> u64 {
        self.palette_generation
    }

    /// Close the registries the world's state depends on (materials,
    /// custom commands, placement patterns): registration happens before
    /// the first step, so every participant simulates the same tables.
    /// [`crate::Session::step`] calls it; calling it again is harmless.
    pub fn close_registration(&mut self) {
        self.materials.close();
        self.commands.close();
        self.patterns.close();
    }

    /// Whether [`World::close_registration`] ran.
    pub fn registration_closed(&self) -> bool {
        self.materials.is_closed() && self.commands.is_closed() && self.patterns.is_closed()
    }

    /// The object with serial `serial` (the stable name games and
    /// commands use; [`crate::ObjectSet`] slots are process-local).
    pub fn object(&self, serial: u64) -> Option<&crate::VoxelObject> {
        self.objects
            .find(serial)
            .and_then(|id| self.objects.get(id))
    }

    /// How many of object `serial`'s contacts last step start the next
    /// step warm (world state, saved and hashed): diagnostics and tests,
    /// e.g. whether a body is in contact.
    pub fn warm_contacts(&self, serial: u64) -> usize {
        self.contact_warm.of_owner(serial).len()
    }
}

impl World {
    /// An empty world whose level windows are centred on the world origin.
    /// Every slot starts `UNLOADED`.
    ///
    /// Panics unless [`WorldConfig::validate`] accepts the config
    /// (`1..=MAX_LEVELS` levels, windows the tracers can cross): editing
    /// works on level 0, the GPU uniform holds `MAX_LEVELS` levels and the
    /// chunk walk has a fixed step cap, so anything else is a programming
    /// error (configs from the command line are validated first).
    pub fn new(config: WorldConfig) -> Self {
        if let Err(e) = config.validate() {
            panic!("world config invariant: {e}");
        }
        let levels = resize::levels_for(&config);
        let slot_counts: Vec<usize> = levels.iter().map(|l| l.table.len()).collect();
        Self {
            bricks: BrickPool::new(config.brick_pool_capacity),
            chunks: Pool::new(config.chunk_pool_capacity),
            dirty: DirtyTracker::new(&slot_counts),
            levels,
            propagation: crate::propagate::PropagationScratch::default(),
            materials: MaterialRegistry::default(),
            edited: EditedChunks::default(),
            objects: ObjectSet::default(),
            far_objects: FarObjects::default(),
            contact_warm: Default::default(),
            clock: WorldClock::default(),
            changes: ChangeJournal::default(),
            observe: crate::observe::Observer::default(),
            sim_hash: 0,
            entity_hash: 0,
            changed_chunks: ChangedChunks::default(),
            wind: crate::wind::WindField::default(),
            sea: crate::sea::SeaSettings::default(),
            water_levels: crate::water::WaterLevels::default(),
            flow: std::sync::Arc::new(crate::flow::SurfaceFlow),
            waves: crate::sea::Sea::default(),
            blasts: Vec::new(),
            carried: Vec::new(),
            untaken: Vec::new(),
            object_cull: Default::default(),
            commands: crate::command::CommandRegistry::default(),
            patterns: crate::place::PatternRegistry::default(),
            placements: crate::place::Placements::default(),
            foliage: crate::foliage::FoliageFalls::default(),
            fixtures: crate::fixture::Fixtures::default(),
            log: CommandLog::default(),
            residency: Default::default(),
            attributes: AttributeSet::new(config.attribute_page_capacity),
            structure_layer: crate::attr::StructureLayer::default(),
            wear: crate::destruct::WearLayer::default(),
            palette_generation: 0,
            config,
        }
    }

    fn level_checked(&self, level: usize) -> Result<&Level, WorldError> {
        self.levels.get(level).ok_or(WorldError::NoSuchLevel(level))
    }

    fn slot_checked(&self, level: usize, coord: IVec3) -> Result<usize, WorldError> {
        let l = self.level_checked(level)?;
        if l.contains(coord) {
            Ok(l.slot_of(coord))
        } else {
            Err(WorldError::OutOfWindow { level, coord })
        }
    }

    /// The chunk reference for `coord` at `level` from the window;
    /// `UNLOADED` outside it.
    #[inline]
    pub fn chunk_ref(&self, level: usize, coord: IVec3) -> ChunkRef {
        match self.levels.get(level) {
            Some(l) if l.contains(coord) => l.table[l.slot_of(coord)],
            _ => ChunkRef::UNLOADED,
        }
    }

    /// Whether level 0 chunk `c` is loaded: inside the level 0 window and
    /// streamed, and in a replay also loaded at this step of the recorded
    /// run ([`World::residency`]). The simulation, physics and the
    /// players act only there; every such check goes through here, so all
    /// of them agree.
    #[inline]
    pub fn level0_resident(&self, c: IVec3) -> bool {
        self.chunk_ref(0, c) != ChunkRef::UNLOADED && self.residency.allows(c)
    }

    /// Brick table `ci` of a pool [`ChunkRef`].
    #[inline]
    pub fn chunk_data(&self, ci: u32) -> &ChunkData {
        self.chunks.get(ci)
    }

    /// Brick `i` of a pool [`BrickRef`].
    #[inline]
    pub fn brick_data(&self, i: u32) -> &Brick {
        self.bricks.get(i)
    }

    /// The brick reference at brick index `brick` of chunk `coord`: the
    /// stored ref for a pool chunk, a uniform ref for a uniform chunk, and
    /// `EMPTY` for empty, unloaded or out-of-window chunks.
    pub fn brick_ref(&self, level: usize, coord: IVec3, brick: usize) -> BrickRef {
        let r = match self.levels.get(level) {
            Some(l) if l.contains(coord) => l.table[l.slot_of(coord)],
            _ => return BrickRef::EMPTY,
        };
        match r.kind() {
            ChunkRefKind::Pool(ci) => self.chunks.get(ci).bricks[brick],
            ChunkRefKind::Uniform(m) => BrickRef::uniform(m),
            ChunkRefKind::Empty | ChunkRefKind::Unloaded => BrickRef::EMPTY,
        }
    }

    /// Bring [`World::waves`] to the clock's step under the world's sea
    /// settings and wind ([`crate::sea::Sea::prepare`]): a transform when
    /// the step enters a new hold of an unflat sea, nothing otherwise.
    pub fn prepare_waves(&mut self) {
        self.waves.prepare(&self.sea, &self.wind, self.clock.step);
    }

    /// Expand a brick reference into a full brick value.
    pub fn expand_brick(&self, r: BrickRef) -> Brick {
        match r.kind() {
            BrickRefKind::Empty => Brick::EMPTY,
            BrickRefKind::Uniform(m) => Brick::filled(m),
            BrickRefKind::Pool(i) => *self.brick_data(i),
        }
    }

    /// Material of voxel `v` at `level`; air if unloaded or outside the
    /// window.
    pub fn get_voxel(&self, level: usize, v: IVec3) -> u8 {
        let Some(l) = self.levels.get(level) else {
            return 0;
        };
        let (c, b, vx) = split_voxel(v);
        if !l.contains(c) {
            return 0;
        }
        let ci = match l.table[l.slot_of(c)].kind() {
            ChunkRefKind::Pool(ci) => ci,
            ChunkRefKind::Uniform(m) => return m,
            ChunkRefKind::Empty | ChunkRefKind::Unloaded => return 0,
        };
        match self.chunks.get(ci).bricks[brick_index_v(b)].kind() {
            BrickRefKind::Empty => 0,
            BrickRefKind::Uniform(m) => m,
            BrickRefKind::Pool(i) => self.bricks.get(i).get(vx.x, vx.y, vx.z),
        }
    }

    /// Whether voxel `v` at `level` is solid (for physics queries): not
    /// air and not a flowing material (water; glass and ice are solid).
    pub fn sample_solid(&self, level: usize, v: IVec3) -> bool {
        self.materials.solid(self.get_voxel(level, v))
    }

    /// Set voxel `v` at `level` to `material`. Allocates the chunk and brick
    /// on write, expands uniform chunks and bricks, and frees bricks and
    /// chunks that become empty (or collapse back to uniform). Returns
    /// whether anything changed. Writing into an unloaded chunk treats it
    /// as air (and the streamer then drops the late generation result).
    pub fn set_voxel(&mut self, level: usize, v: IVec3, material: u8) -> Result<bool, WorldError> {
        let (c, b, vx) = split_voxel(v);
        self.edit_brick(level, c, brick_index_v(b), |brick| {
            brick.set(vx.x, vx.y, vx.z, material)
        })
    }

    /// Read-modify-write one brick: `f` receives the expanded brick, and the
    /// result is stored back as empty, uniform or pooled. Returns whether the
    /// brick changed.
    pub fn edit_brick(
        &mut self,
        level: usize,
        coord: IVec3,
        brick: usize,
        f: impl FnOnce(&mut Brick),
    ) -> Result<bool, WorldError> {
        self.write_target(level, coord)?;
        let old = self.expand_brick(self.brick_ref(level, coord, brick));
        let mut b = old;
        f(&mut b);
        // One diff tells the store and the journal what changed (the
        // brick was compared twice and diffed again in the store).
        let changed = crate::journal::diff_mask(&old, &b);
        if changed == [0; 8] {
            return Ok(false);
        }
        self.store_brick_with(level, coord, brick, &b, store::Known::Diffed(changed, &old))?;
        Ok(true)
    }

    /// [`World::edit_brick`] with its reads done: brick `brick` of chunk
    /// `coord` at `level` holds `e.old` as it is now and becomes `e.new`.
    /// A pool brick keeps `e.materials` for the readers that filter by
    /// them (an edit's are unknown). For writes whose bricks were read and
    /// diffed in parallel first.
    pub fn store_edited_brick(
        &mut self,
        level: usize,
        coord: IVec3,
        brick: usize,
        e: &crate::brick::BrickEdit,
    ) -> Result<(), WorldError> {
        let known = store::Known::Diffed(e.changed, &e.old);
        self.store_brick_with(level, coord, brick, &e.new, known)?;
        if let BrickRefKind::Pool(i) = self.brick_ref(level, coord, brick).kind() {
            self.bricks.set_materials(i, e.materials);
        }
        Ok(())
    }

    /// Free chunk `coord` at `level` and mark it `UNLOADED`. No-op outside
    /// the window. An edited chunk is kept in the edited store first.
    pub fn evict_chunk(&mut self, level: usize, coord: IVec3) {
        let Ok(slot) = self.slot_checked(level, coord) else {
            return;
        };
        self.stash(level, coord);
        self.edited.forget_derived(level, coord);
        if level == 0 {
            self.attributes.drop_chunk(coord);
            self.water_levels.drop_chunk(coord);
            self.structure_layer.drop_chunk(coord);
            self.wear.drop_chunk(coord);
        }
        let old = std::mem::replace(&mut self.levels[level].table[slot], ChunkRef::UNLOADED);
        if old != ChunkRef::UNLOADED {
            self.release_chunk(old);
            self.dirty.mark_slot(level, slot);
        }
    }

    /// Move `level`'s window to `center` (a chunk coord), freeing chunks
    /// that left it (edited ones are packed into the edited store first).
    /// `delta` is cleared and filled (reuse it across frames).
    pub fn recenter_level(
        &mut self,
        level: usize,
        center: IVec3,
        delta: &mut RecenterDelta,
    ) -> Result<(), WorldError> {
        self.level_checked(level)?;
        self.move_window(level, center, delta);
        Ok(())
    }

    /// Centre every level on world point `pos_m`. `deltas` is resized to the
    /// level count and each entry filled as by [`World::recenter_level`].
    pub fn recenter_all(&mut self, pos_m: DVec3, deltas: &mut Vec<RecenterDelta>) {
        deltas.resize_with(self.levels.len(), RecenterDelta::default);
        for (level, delta) in deltas.iter_mut().enumerate() {
            let center = world_to_chunk_d(pos_m, self.levels[level].lod);
            self.move_window(level, center, delta);
        }
    }

    /// [`World::recenter_all`], but stepping at most `coarse` of the
    /// levels past 0 this call: the ones that waited longest (`waits`,
    /// calls per level, resized to the level count), the finer first
    /// among equals; a level that waits has an empty delta. Level 0
    /// always follows `pos_m`. When five or six levels stepped on one
    /// frame, that frame's upload built all their tables; a coarse window
    /// a frame or two late is off centre by the camera's travel, well
    /// inside the one-chunk margin its trace distance keeps.
    pub fn recenter_staggered(
        &mut self,
        pos_m: DVec3,
        deltas: &mut Vec<RecenterDelta>,
        waits: &mut Vec<u32>,
        coarse: usize,
    ) {
        let n = self.levels.len();
        deltas.resize_with(n, RecenterDelta::default);
        waits.resize(n, 0);
        assert!(n <= 64, "levels fit a bit set");
        let center = |l: &Level| world_to_chunk_d(pos_m, l.lod);
        // Bit li: level li's window would move; it moves this call.
        let due = self.levels.iter().enumerate().fold(0u64, |b, (li, l)| {
            b | (u64::from(Level::origin_for_center(l.dims, center(l)) != l.origin) << li)
        });
        let mut step = 1u64;
        for _ in 0..coarse {
            let next = (1..n)
                .filter(|&li| (due & !step) >> li & 1 == 1)
                .max_by_key(|&li| (waits[li], std::cmp::Reverse(li)));
            match next {
                Some(li) => step |= 1 << li,
                None => break,
            }
        }
        for (li, delta) in deltas.iter_mut().enumerate() {
            if step >> li & 1 == 1 {
                let c = center(&self.levels[li]);
                self.move_window(li, c, delta);
                waits[li] = 0;
            } else {
                delta.clear();
                waits[li] = if due >> li & 1 == 1 { waits[li] + 1 } else { 0 };
            }
        }
    }

    /// Recentre an existing `level`: stash the edited chunks that leave,
    /// move the window, free what was released and mark the vacated slots.
    fn move_window(&mut self, level: usize, center: IVec3, delta: &mut RecenterDelta) {
        let new_origin = Level::origin_for_center(self.levels[level].dims, center);
        self.stash_leaving(level, new_origin);
        self.levels[level].recenter_into(center, delta);
        for &r in &delta.released {
            self.release_chunk(r);
        }
        for &c in &delta.invalidated {
            let slot = self.levels[level].slot_of(c);
            self.dirty.mark_slot(level, slot);
            if level == 0 {
                self.attributes.drop_chunk(c);
                self.water_levels.drop_chunk(c);
                self.structure_layer.drop_chunk(c);
                self.wear.drop_chunk(c);
            } else {
                self.edited.forget_derived(level, c);
            }
        }
    }

    /// Global level 0 brick coordinate of brick index `brick` in chunk
    /// `coord` (what attribute pages are keyed by).
    pub fn brick_key(coord: IVec3, brick: usize) -> IVec3 {
        (coord << 3) + crate::consts::brick_coord(brick).as_ivec3()
    }
}

mod changes;
mod insert;
mod resize;
mod store;

pub use changes::ChangedChunks;
#[cfg(test)]
mod tests;
