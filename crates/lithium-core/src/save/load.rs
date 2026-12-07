//! Loading a save in two phases: [`World::read_save`] reads and checks the
//! whole file without touching the world, [`World::apply_save`] installs
//! it. The split lets a caller prepare everything else that can fail (the
//! app restarts its streamer for the save's seed) between the two, so a
//! failed load changes nothing.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use glam::{DVec3, IVec3, UVec3};

use super::objects::{self, SavedObject};
use super::sim::{self, SaveIdentity, SimSaved};
use super::{END_MAGIC, MAGIC, Reader, SAVE_VERSION, SaveError, SaveMeta, SaveStats};
use crate::config::WorldConfig;
use crate::consts::VOXELS_PER_METER;
use crate::edited::{ChunkDelta, StoredChunk};
use crate::object::MAX_OBJECTS;
use crate::packed::{PackedChunk, SimRecord};
use crate::refs::{BrickRef, BrickRefKind};
use crate::world::World;

/// Names of built-in rules that were removed (`lithium-sim`; their ids
/// are never reused): a save naming one loads without it, dropping any
/// entries it had. `damage_heal` went with the damage variants.
pub const RETIRED_RULES: &[&str] = &["damage_heal"];

/// A save file read into memory and checked against a world's layout,
/// not yet installed. Made by [`World::read_save`], consumed by
/// [`World::apply_save`].
#[derive(Debug)]
pub struct LoadedSave {
    meta: SaveMeta,
    identity: SaveIdentity,
    stats: SaveStats,
    /// Level dims the save was written with.
    dims: Vec<UVec3>,
    step: u64,
    day: crate::clock::DayCycle,
    next_serial: u64,
    log_position: u64,
    sim: Option<SimSaved>,
    wind: crate::wind::WindSettings,
    /// The wind settings the save names (the rest are the loading
    /// world's).
    pub(super) wind_pairs: Vec<(String, f64)>,
    /// The sea settings the save names (the rest are the loading
    /// world's).
    pub(super) sea_pairs: Vec<(String, f64)>,
    /// The level 0 chunks as deltas (coarse chunks are derived from level
    /// 0).
    chunks: Vec<(IVec3, ChunkDelta)>,
    /// Some delta's hash needs the generator's chunk (renumbered
    /// materials, [`ChunkDelta::remap`]).
    stale_hashes: bool,
    objects: Vec<SavedObject>,
    /// The contact warm starts, in key order.
    warm: Vec<crate::object::physics::WarmStart>,
    /// The placement records and their serial counter.
    placements: (u64, Vec<crate::place::PlacementRecord>),
    /// The objects' applied range's counter.
    applied_serial: u64,
    foliage: super::foliage::SavedFoliage,
    wear: Vec<crate::destruct::WearEntry>,
    records: Vec<(IVec3, SimRecord)>,
    journal: Vec<crate::journal::BrickChange>,
    /// The named sections ([`SaveSection`]).
    sections: Vec<super::SaveSection>,
    /// Whether the record's rule ids were mapped to a registry
    /// ([`LoadedSave::map_rules`]); a save with records must be.
    rules_mapped: bool,
    /// What [`World::apply_save`] checks the world's layout against.
    layout: super::SaveLayout,
}

impl std::fmt::Debug for SavedObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SavedObject")
            .field("state", &self.state)
            .field("voxels", &self.shape.voxel_count)
            .finish_non_exhaustive()
    }
}

impl LoadedSave {
    /// Seed and camera recorded in the save.
    pub fn meta(&self) -> &SaveMeta {
        &self.meta
    }

    /// Chunk, brick, object and byte counts of the save.
    pub fn stats(&self) -> &SaveStats {
        &self.stats
    }

    /// The generator and content pack the save was made with.
    pub fn identity(&self) -> &SaveIdentity {
        &self.identity
    }

    /// The simulation header, if the save was made with a simulation.
    pub fn sim(&self) -> Option<&SimSaved> {
        self.sim.as_ref()
    }

    /// The wind settings the save was made with, over the engine's
    /// defaults ([`World::apply_save`] installs the names it holds over
    /// the loading world's).
    pub fn wind(&self) -> &crate::wind::WindSettings {
        &self.wind
    }

    /// The section named `name`, if the save has one
    /// ([`World::save_sections`]).
    pub fn section(&self, name: &str) -> Option<&[u8]> {
        self.sections
            .iter()
            .find(|s| s.name == name)
            .map(|s| &s.bytes[..])
    }

    /// The world clock step the save was made at.
    pub fn step(&self) -> u64 {
        self.step
    }

    /// The time of day the save was made with ([`World::apply_save`]
    /// installs it).
    pub fn day(&self) -> &crate::clock::DayCycle {
        &self.day
    }

    /// Refuse the save unless it was made with `expected`'s generator
    /// version, generator config and content pack.
    pub fn check_identity(&self, expected: &SaveIdentity) -> Result<(), SaveError> {
        let s = &self.identity;
        if s.generator_version != expected.generator_version {
            return Err(SaveError::Identity(format!(
                "generator version {}, this build has {}",
                s.generator_version, expected.generator_version
            )));
        }
        if s.terrain_hash != expected.terrain_hash {
            return Err(SaveError::Identity(format!(
                "terrain config {:#018x}, this world's is {:#018x}",
                s.terrain_hash, expected.terrain_hash
            )));
        }
        if (s.pack_name.as_str(), s.pack_version.as_str())
            != (expected.pack_name.as_str(), expected.pack_version.as_str())
        {
            return Err(SaveError::Identity(format!(
                "content pack {:?} {:?}, this run uses {:?} {:?}",
                s.pack_name, s.pack_version, expected.pack_name, expected.pack_version
            )));
        }
        Ok(())
    }

    /// Map the records' rule ids from the saving registry's to `rules`'
    /// (`(id, name)`, a `lithium-sim` registry's table) by name. Every
    /// rule the save names must exist, or be one of [`RETIRED_RULES`].
    pub fn map_rules(&mut self, rules: &[(u16, String)]) -> Result<(), SaveError> {
        let saved = self.sim.as_ref().map_or(&[][..], |s| &s.rules[..]);
        let mut map = std::collections::BTreeMap::new();
        let mut retired = Vec::new();
        for (id, name) in saved {
            match rules.iter().find(|(_, n)| n == name) {
                Some((cur, _)) => {
                    map.insert(*id, *cur);
                }
                None if RETIRED_RULES.contains(&name.as_str()) => {
                    log::info!("save: rule {name:?} was retired; loading without it");
                    retired.push(*id);
                }
                None => {
                    return Err(SaveError::MissingName {
                        kind: "rule",
                        name: name.clone(),
                    });
                }
            }
        }
        for (c, r) in &mut self.records {
            r.scheduled.retain(|e| !retired.contains(&e.rule));
            for e in &mut r.scheduled {
                e.rule = *map.get(&e.rule).ok_or_else(|| {
                    SaveError::Corrupt(format!("record {c}: unnamed rule id {}", e.rule))
                })?;
            }
            r.scheduled.sort_unstable();
        }
        self.rules_mapped = true;
        Ok(())
    }

    /// Whether a world with `config` can take this save: same level dims
    /// (with [`super::SaveLayout::Exact`]), and room for the objects in
    /// an emptied world's pools.
    fn check_fits(&self, config: &WorldConfig) -> Result<(), SaveError> {
        if self.layout == super::SaveLayout::Content {
            return self.check_objects_fit(config);
        }
        if config.levels.len() != self.dims.len() {
            return Err(SaveError::ConfigMismatch(format!(
                "{} levels saved, world has {}",
                self.dims.len(),
                config.levels.len()
            )));
        }
        for (i, (l, &dims)) in config.levels.iter().zip(&self.dims).enumerate() {
            if l.dims != dims {
                return Err(SaveError::ConfigMismatch(format!(
                    "level {i} dims {dims} saved, world has {}",
                    l.dims
                )));
            }
        }
        self.check_objects_fit(config)
    }

    /// Whether the objects fit an emptied world with `config`'s pools.
    fn check_objects_fit(&self, config: &WorldConfig) -> Result<(), SaveError> {
        // Objects past MAX_OBJECTS are parked on load and take no pool
        // room.
        let live = &self.objects[..self.objects.len().min(MAX_OBJECTS)];
        let bricks: usize = live
            .iter()
            .map(|o| {
                o.packed.mixed.len() + o.packed.parts.iter().map(|p| p.mixed.len()).sum::<usize>()
            })
            .sum();
        let tables: usize = live.iter().map(|o| 1 + o.packed.parts.len()).sum();
        if tables > config.chunk_pool_capacity as usize
            || bricks > config.brick_pool_capacity as usize
        {
            return Err(SaveError::ConfigMismatch(format!(
                "{} objects with {bricks} bricks do not fit the pools",
                self.objects.len()
            )));
        }
        Ok(())
    }
}

impl World {
    /// A new, unloaded world for `config` with the material table
    /// `materials` (the content pack's: saves map materials by name)
    /// whose edited store holds the chunks saved in `path`. Stream it to
    /// fill the windows.
    pub fn load(
        path: &Path,
        config: WorldConfig,
        materials: crate::MaterialRegistry,
    ) -> Result<(World, SaveMeta, SaveStats), SaveError> {
        let mut w = World::new(config);
        w.materials = materials;
        let (meta, stats) = w.load_edits(path)?;
        Ok((w, meta, stats))
    }

    /// Replace this world's contents with the save at `path`
    /// ([`World::read_save`] then [`World::apply_save`]). On error the
    /// world is unchanged. A streamer must rescan afterwards
    /// (`Streamer::invalidate`).
    pub fn load_edits(&mut self, path: &Path) -> Result<(SaveMeta, SaveStats), SaveError> {
        let save = self.read_save(path)?;
        self.apply_save(save)
    }

    /// Read and check the save at `path` against this world's layout
    /// without changing anything: format, version, voxel scale, level
    /// dims, every chunk and object record, and that the objects fit the
    /// pools once the world is emptied.
    pub fn read_save(&self, path: &Path) -> Result<LoadedSave, SaveError> {
        let file = File::open(path)?;
        let bytes = file.metadata()?.len();
        self.read_save_from(BufReader::new(file), bytes, super::SaveLayout::Exact)
    }

    /// [`World::read_save`] of a save of `bytes` bytes read from
    /// `source`, checked against this world's layout as `layout` says.
    pub(crate) fn read_save_from<R: std::io::Read>(
        &self,
        source: R,
        bytes: u64,
        layout: super::SaveLayout,
    ) -> Result<LoadedSave, SaveError> {
        let mut r = Reader(source);
        if &r.array::<8>()? != MAGIC {
            return Err(SaveError::BadMagic);
        }
        let version = r.u32()?;
        if version != SAVE_VERSION {
            return Err(SaveError::UnsupportedVersion(version));
        }
        let vpm = r.u32()?;
        if vpm != VOXELS_PER_METER {
            return Err(SaveError::ConfigMismatch(format!(
                "{vpm} voxels per metre, this build uses {VOXELS_PER_METER}"
            )));
        }
        let levels = r.u32()? as usize;
        if layout == super::SaveLayout::Exact && levels != self.levels.len() {
            return Err(SaveError::ConfigMismatch(format!(
                "{levels} levels saved, world has {}",
                self.levels.len()
            )));
        }
        let mut dims = Vec::with_capacity(levels);
        for _ in 0..levels {
            dims.push(UVec3::new(r.u32()?, r.u32()?, r.u32()?));
        }
        let seed = r.u64()?;
        let identity = sim::read_identity(&mut r)?;
        let step = r.u64()?;
        let next_serial = r.u64()?;
        let log_position = r.u64()?;
        let day = crate::command::codec::read_day(&mut r)?;
        let meta = SaveMeta {
            seed,
            camera_position: DVec3::new(r.f64()?, r.f64()?, r.f64()?),
            yaw: r.f32()?,
            pitch: r.f32()?,
        };
        let materials = sim::read_materials(&mut r, &self.materials)?;
        let mut sim_header = sim::read_sim_header(&mut r)?;
        if let (Some(map), Some(h)) = (&materials, &mut sim_header) {
            for c in &mut h.heat.cells {
                c.src = map[c.src as usize];
            }
        }
        let wind_pairs = sim::read_wind_pairs(&mut r)?;
        let mut wind = crate::wind::WindSettings::default();
        for (name, value) in &wind_pairs {
            // Checked by the read (a weather name is not a setting).
            let _ = wind.set(name, *value);
        }
        let sea_pairs = sim::read_sea_pairs(&mut r)?;
        let count = r.u32()? as usize;
        if count as u64 * super::deltas::MIN_DELTA_RECORD_BYTES > bytes {
            return Err(SaveError::Corrupt(format!(
                "{count} chunks cannot fit in {bytes} bytes"
            )));
        }
        let mut chunks = Vec::with_capacity(count);
        let mut stats = SaveStats {
            chunks: count,
            bytes,
            ..Default::default()
        };
        let mut stale_hashes = false;
        for _ in 0..count {
            let (coord, mut d, voxel_bricks) = super::deltas::read_delta(&mut r)?;
            if let Some(map) = &materials {
                if map[0] != 0 {
                    return Err(SaveError::Corrupt("air maps to a material".into()));
                }
                d.remap(map);
                stale_hashes |= d.hash_is_stale();
            }
            let what = format!("chunk {coord} at L0");
            d.structure = super::structure::read_structure(&mut r, &d, &what)?;
            stats.bricks += voxel_bricks;
            chunks.push((coord, d));
        }
        let objects = objects::read_objects(&mut r, &self.materials, materials.as_ref())?;
        let applied = crate::serial::is_applied;
        if objects
            .iter()
            .any(|o| !applied(o.serial) && o.serial >= next_serial)
        {
            return Err(SaveError::Corrupt("object serial past the counter".into()));
        }
        stats.objects = objects.len();
        let warm = super::warm::read_warm(&mut r)?;
        let placements =
            super::placements::read_placements(&mut r, &self.patterns, materials.as_ref())?;
        let base = crate::serial::APPLIED_SERIAL_BASE;
        let applied_serial = r.u64()?;
        if applied_serial < base
            || objects
                .iter()
                .any(|o| applied(o.serial) && o.serial >= applied_serial)
        {
            return Err(SaveError::Corrupt("serial past its counter".into()));
        }
        let foliage = super::foliage::read_foliage(&mut r)?;
        let wear = super::wear::read_wear(&mut r)?;
        let journal = sim::read_journal(&mut r)?;
        let records = sim::read_records(&mut r)?;
        let sections = super::read_sections(&mut r, bytes)?;
        stats.records = records.len();
        stats.bricks += objects.iter().map(|o| o.packed.mixed.len()).sum::<usize>();
        if &r.array::<8>()? != END_MAGIC {
            return Err(SaveError::Corrupt("missing end marker".into()));
        }
        let rules_mapped = records.is_empty();
        let save = LoadedSave {
            meta,
            identity,
            stats,
            dims,
            step,
            day,
            next_serial,
            log_position,
            sim: sim_header,
            wind,
            wind_pairs,
            sea_pairs,
            chunks,
            stale_hashes,
            objects,
            warm,
            placements,
            applied_serial,
            foliage,
            wear,
            records,
            journal,
            sections,
            rules_mapped,
            layout,
        };
        save.check_fits(&self.config)?;
        Ok(save)
    }

    /// Replace this world's contents with `save`: every chunk is unloaded
    /// ([`World::reset`]), the saved chunks go into the edited store and
    /// the saved objects are created. Fails, before changing anything,
    /// only if `save` was read for a world with another layout.
    pub fn apply_save(&mut self, save: LoadedSave) -> Result<(SaveMeta, SaveStats), SaveError> {
        save.check_fits(&self.config)?;
        // The names a save lacks keep this world's wind (its pack's).
        let mut wind = self.wind.settings;
        if !save.rules_mapped {
            return Err(SaveError::Corrupt(
                "simulation records need LoadedSave::map_rules before applying".into(),
            ));
        }
        self.reset();
        debug_assert!(
            self.bricks.used() == 0 && self.chunks.used() == 0,
            "reset invariant: an emptied world holds no pool entries"
        );
        for (coord, d) in save.chunks {
            self.edited.store_entry(0, coord, StoredChunk::Delta(d));
        }
        // Resolved with the generator the streamer installs (the app
        // may switch seeds after this call), or with this world's base by
        // `World::resolve_stale_hashes`.
        self.edited.stale_hashes = save.stale_hashes;
        // After the chunks: a record of a stored chunk rides with it.
        for (c, r) in save.records {
            self.edited.put_sim_record(c, r);
        }
        self.changes.restore(save.journal);
        self.clock = crate::clock::WorldClock {
            step: save.step,
            day: save.day,
        };
        // The save's wind (a session setting); emitters are transient.
        let mut weather = crate::wind::Weather::default();
        for (name, value) in &save.wind_pairs {
            // Checked by the read.
            if crate::wind::Weather::is_name(name) {
                let _ = weather.set(name, *value);
            } else {
                let _ = wind.set(name, *value);
            }
        }
        self.wind = crate::wind::WindField::new(wind);
        self.wind.weather = weather;
        // The save's sea over this world's (its pack's), as the wind's;
        // a mix out of range keeps this world's.
        let mut sea = self.sea;
        for (name, value) in &save.sea_pairs {
            // Checked by the read.
            let _ = sim::set_sea(&mut sea, name, *value);
        }
        if sea.check().is_ok() {
            self.sea = sea;
        }
        self.log.position = save.log_position;
        self.objects
            .set_serials(save.next_serial, save.applied_serial);
        // Cannot fail: objects were measured on read and check_fits found
        // room in the empty pools for the first MAX_OBJECTS; the rest are
        // parked.
        objects::install(self, save.objects)?;
        self.contact_warm.restore(save.warm);
        let (next, records) = save.placements;
        for r in records {
            self.insert_placement(r);
        }
        self.placements.set_next_serial(next);
        self.untaken.clear();
        self.install_foliage(save.foliage);
        // Parked until its chunks stream in (`World::unpark_wear`).
        self.install_wear(save.wear);
        Ok((save.meta, save.stats))
    }
}

/// Map a chunk's material ids through `map` (the saving registry's ids to
/// this one's).
pub(super) fn remap(p: &mut PackedChunk, map: &[u8; 256]) -> Result<(), SaveError> {
    for i in 0..p.data.bricks.len() {
        if let BrickRefKind::Uniform(m) = p.data.bricks[i].kind() {
            p.data.set_brick(i, BrickRef::uniform(map[m as usize]));
        }
    }
    for b in &mut p.mixed {
        for v in b.voxels.iter_mut() {
            *v = map[*v as usize];
        }
        b.rebuild_occupancy();
    }
    if map[0] != 0 {
        return Err(SaveError::Corrupt("air maps to a material".into()));
    }
    for part in &mut p.parts {
        let mut q = PackedChunk {
            data: part.data,
            mixed: std::mem::take(&mut part.mixed),
            ..Default::default()
        };
        remap(&mut q, map)?;
        part.data = q.data;
        part.mixed = q.mixed;
    }
    Ok(())
}
