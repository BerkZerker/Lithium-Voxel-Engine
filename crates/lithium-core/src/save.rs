//! Save files: the edited chunks of a world, its objects, its clock and
//! the tick simulation's pending work (§9 "Save/load").
//!
//! The generator is deterministic, so a save holds only what differs from
//! it: every edited level 0 chunk ([`crate::EditedChunks`], live and
//! stored) as its delta from the generator's chunk (a chunk whose edits
//! all restored the generator's voxels is not written; coarse chunks are
//! derived from level 0 when they load), the objects, and what the world
//! cannot derive (the clock, the object serial counter, the command-log
//! position, the simulation's records), plus the generator seed and
//! camera the caller passes in [`SaveMeta`]. The wind lists every setting
//! by name. Loading fills the edited store
//! of an unloaded world; the streamer then reinserts those chunks instead
//! of generating them as the windows reach them.
//!
//! There is exactly one format, [`SAVE_VERSION`]; a save of any other
//! version is refused (saves break freely until launch: no compatibility
//! reads). Anything cut from the engine (weather, ropes, joints,
//! blueprints, growing plants, simulation distance holds) has no field.
//! Layout, all integers little endian, strings as `u16` length plus
//! UTF-8:
//!
//! ```text
//! magic        8 bytes  "LITHSAVE"
//! version      u32      SAVE_VERSION
//! voxels/m     u32      VOXELS_PER_METER (must match)
//! levels       u32      level count, then per level dims x, y, z (u32)
//! seed         u64
//! generator    u32 GENERATOR_VERSION, u64 GeneratorPipeline::stable_hash
//! pack         str name, str version (the content pack)
//! registries   u32 material table version, u32 custom command table
//!              version (informational: names map ids)
//! clock        u64 step, u64 next object serial, u64 command-log position
//! day          u64 anchor step, u32 anchor phase, u64 steps per day: the
//!              time of day (`WorldClock::day`)
//! camera       3 x f64 position, f32 yaw, f32 pitch (radians)
//! materials    u16 count, per registered material: u8 id, str name
//! simulation   u8 present; if 1: u32 ticks per second, u32 rule
//!              registry version, u64 running hash, u16 rule count,
//!              per rule: u16 id, str name; then the water record
//!              (`save/water.rs`): u32 next body id, u32 journal entries
//!              booked, u32 body count, per body u32 id, i64 level, u8
//!              flags (bit 0 sea, bit 1 bed), u32 seed count, per seed 3
//!              x i32; u32 still chunk count, per chunk in key order 3 x
//!              i32 chunk, u32 piece count, per piece 3 x i32 seed, i64
//!              balance (format 45: a body's volume is its pieces); u32
//!              stream count, per stream 3 x i32 lip, u8 direction, 3 x
//!              i64 exit, 3 x i64 velocity, u32 width, u32 idle steps,
//!              u32 entry count, per entry u64 landing step, i64 fill,
//!              u32 shortened flight steps (0: the whole arc; format 49);
//!              u32 object count, per object u64 serial; the columns
//!              (`save/columns.rs`): u32 substeps, u32 snap looks, u32
//!              spans ready, u32 spans full, u32 tile count, per tile i32
//!              x 2 key, u8 frozen, u32 dry steps, u32 band count, per
//!              band i32 x 2, u32 span count, per span i64 fill, i64
//!              level, u32 quiet steps, i64 quiet level, u8 fed, u32 face
//!              count, per face i64 flux, i64 carry, i64 area, u32 width;
//!              u32 body link count, per link u32 body, i32 x 2 tile, u8
//!              cell, u8 span, u8 kind, the face as a tile's; u32 wake
//!              count, per wake u32 body, i32 x 2 tile; u32 woken body
//!              count, per entry u32 body, 3 x i32 voxel; the baked
//!              flows (`save/bake.rs`): u32 next bake id, u32 bake count,
//!              per bake u32 id, u64 frozen step, u32 + (i32 x 2) tiles,
//!              u32 + (u32, i64) bodies; the parked water: u32 n, per
//!              chunk in key order 3 x i32 chunk, 3 x i32 voxel, i64
//!              fill, i64 rate; i64 absorbed-water budget; then the heat
//!              field: u32 cell count, per cell in (z, y, x) brick order
//!              3 x i32 brick, i32 m°C, u32 last step tick, i32 wake
//!              threshold, u16 source weight, u8 hottest source material,
//!              u8 flags
//! wind         u16 n + n x (str name, f64 value): every setting of the
//!              world's `WindSettings` (a load takes the names a save
//!              lacks from the loading world, its pack), then the
//!              weather a command set (`Weather::to_pairs`, `weather*`)
//! sea          u16 n + n x (str name, f64 value): every setting of the
//!              world's `SeaSettings` (a load takes the names a save
//!              lacks from the loading world, its pack)
//! chunk count  u32
//! per chunk:   a level 0 chunk's delta record (`save/deltas.rs`: 3 x i32
//!              coord, u8 base, 8 x u64 touched mask, per touched brick
//!              its form and voxels, u64 content hash, u8 kind, u8
//!              material, u16 mixed bricks), then the structure pages:
//!              u16 n + n x (u16 brick index ascending, 512 bytes),
//!              `World::structure_layer`
//! object count u32
//! per object:  u64 serial, 3 x f64 position, 4 x f32 rotation (x, y, z,
//!              w), 3 x f32 velocity, 3 x f32 angular velocity, 3 x i32
//!              voxel origin, u8 flags (bit 0: asleep; others refused),
//!              u32 still steps, u32 rest steps, its bricks (512 x u32
//!              brick refs, u32 mixed brick count, 512 material bytes per
//!              mixed brick), u8 n + n x (3 x u8 chunk offset, its
//!              bricks): its further chunks, then its structure pages as
//!              a level 0 chunk's (keys of `object::object_brick_key`)
//! warm starts  u32 n, per cached contact in key order: u64 owner serial,
//!              u64 other serial (u64::MAX: the world), u32 sample, 3 x
//!              f32 normal, f32 normal impulse, 3 x f32 friction impulse
//!              (`World::contact_warm`)
//! placements   u64 next serial, u32 n, per record in serial order: u64
//!              serial, str pattern name, 3 x i64 anchor, u16 yaw, 3 x
//!              i32 extent, 4 x u8 materials, u32 seed, u8 overlap mode,
//!              u32 pieces (`World::placements`)
//! applied      u64: the counter of the serials commands take while they
//! serial       apply (`crate::serial`)
//! foliage      u64 next job serial, u32 n + n x (3 x i32, 3 x i32)
//!              queued checks oldest first, u32 n + n x (u64 serial, u32
//!              per tick, u32 m + m x 3 x i32 voxels in falling order)
//!              jobs in serial order (`crate::save::foliage`;
//!              `World::foliage`)
//! wear         u32 n + n x (3 x i32 voxel, u8 wear, u64 next fade step,
//!              u16 fade steps): the worn voxels, loaded then parked, in
//!              key order (`crate::save::wear`; `World::wear`)
//! journal      u32 n + n x (3 x i32 brick, 8 x u64 changed, 8 x u64 water
//!              before, u64 step, u8 source): level 0 writes the
//!              simulation has not seen yet (it reads them at its next
//!              tick)
//! record count u32      simulation records (`SimRecord`), per record:
//!              3 x i32 chunk, u64 tick, 8 x u64 awake bricks,
//!              u16 n + n x (u16 brick, u8 ticks) quiet counters,
//!              u16 n + n x (u16 brick, 8 x u64) disturbed masks,
//!              u16 n + n x (u16 brick, 8 x u64) command writes the
//!              on-place rules have not seen,
//!              u32 n + n x (i64 delay, i8 priority, u32 voxel, u16 rule,
//!              u16 payload) scheduled entries,
//!              u16 n + n x (u16 layer, u16 brick, 512 x u32) attributes
//! sections     u16 n + n x (str name, u32 length, bytes): opaque
//!              sections other crates fill ([`SaveSection`], e.g.
//!              `lithium.entities`, the players), in the order given
//! end magic    8 bytes  "LITHEND\0"
//! ```
//!
//! Material bytes and rule ids are those of the saving registries; the
//! name tables map them on load, so a content pack may renumber. A save
//! naming a material or rule this build lacks, or made with another pack
//! or generator, is refused (no shims). Wear is not written.
//!
//! A delta is only valid against the generator it was made with: the
//! caller's identity check (generator version, terrain hash, pack) is
//! what ties a save to it. A world without a chunk base (no generator:
//! unit tests, tools) writes its deltas against air, every non-empty
//! brick by content, and they load onto any world. A delta against the
//! generator loaded with renumbered materials has a stale content hash
//! (it covers the generator's voxels) until
//! [`World::resolve_stale_hashes`] regenerates its chunk; the streamer
//! does that on its next update, with the generator it installs.
//!
//! Chunks are written in key order (z, y, x; live and stored merged),
//! each delta in the one form its content and the generator's chunk give
//! (`World::save_delta`), objects in serial order, records in chunk key
//! order (z, y, x) with sorted entries, so the same world always gives
//! the same bytes, whatever its window position or history. Occupancy
//! masks are rebuilt on load. Files are written to a temporary name and
//! renamed, so a crash never leaves a truncated save. Loading is
//! two-phase ([`LoadedSave`]): the whole file is read and checked against
//! the world first, then installed by steps that cannot fail, so a bad
//! file leaves the world untouched.

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;

use glam::{DVec3, IVec3};
use thiserror::Error;

use crate::brick::Brick;
use crate::consts::{CHUNK_BRICK_COUNT, VOXELS_PER_METER};
use crate::edited::DeltaBase;
use crate::packed::PackedChunk;
use crate::refs::{BrickRef, BrickRefKind};
use crate::world::World;

pub(crate) const MAGIC: &[u8; 8] = b"LITHSAVE";
pub(crate) const END_MAGIC: &[u8; 8] = b"LITHEND\0";
/// The one save format version this build writes and reads. Bumped when
/// the layout changes; there are no compatibility reads. 48 dropped the
/// water record's ground stores; 49 keeps a fall stream entry's shortened
/// flight.
pub const SAVE_VERSION: u32 = 50;

mod bake;
mod columns;
pub(crate) mod deltas;
pub(crate) mod foliage;
mod objects;
mod placements;
mod sim;
pub(crate) mod structure;
mod warm;
mod water;
mod wear;

pub(crate) use objects::{read_object_voxels, write_object_voxels};
pub(crate) use sim::{read_sea, read_wind, write_sea, write_wind};

pub use bake::BakeRecord;
pub use columns::{ColumnLink, ColumnRecord, ColumnTile, FaceRecord, SpanRecord};
pub use sim::{HeatCellRecord, HeatRecord, SaveIdentity, SimSave, SimSaved};
pub use water::{BodyRecord, ParkRecord, StillRecord, StreamRecord, WaterRecord};

/// What a save records besides the chunks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SaveMeta {
    /// Seed of the generator the edits apply to.
    pub seed: u64,
    /// Camera position in metres.
    pub camera_position: DVec3,
    /// Camera yaw in radians.
    pub yaw: f32,
    /// Camera pitch in radians.
    pub pitch: f32,
}

/// A named block of bytes a crate core does not know writes into a save
/// and reads back (the entity store, `lithium_entity`): core keeps it
/// opaque, the owner's codec gives it meaning (characters.md §6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveSection {
    /// Who owns it (`lithium.entities`); unique within a save.
    pub name: String,
    /// Its contents.
    pub bytes: Vec<u8>,
}

/// Sizes of a written or loaded save.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SaveStats {
    /// Chunks in the file.
    pub chunks: usize,
    /// Bricks the file holds voxels for: chunk delta bricks stored sparse
    /// or full, and objects' mixed bricks.
    pub bricks: usize,
    /// Dynamic objects in the file.
    pub objects: usize,
    /// Simulation records in the file.
    pub records: usize,
    /// File size in bytes.
    pub bytes: u64,
}

/// Why a save could not be written or read.
#[derive(Debug, Error)]
pub enum SaveError {
    /// File system error.
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    /// Not a Lithium save.
    #[error("not a Lithium save file")]
    BadMagic,
    /// Written by another format version.
    #[error("unsupported format version {0}")]
    UnsupportedVersion(u32),
    /// Made with another generator, generator config or content pack.
    #[error("save was made with {0}")]
    Identity(String),
    /// Names a material or rule this build does not have.
    #[error("save names {kind} {name:?}, which this build lacks")]
    MissingName {
        /// "material", "rule", "wind setting" or "sea setting".
        kind: &'static str,
        /// The name.
        name: String,
    },
    /// The save's world layout differs from the configured one.
    #[error("save does not match the world config: {0}")]
    ConfigMismatch(String),
    /// Inconsistent contents.
    #[error("corrupt save: {0}")]
    Corrupt(String),
    /// A stored chunk could not be restored for writing.
    #[error("world: {0}")]
    World(#[from] crate::world::WorldError),
}

pub(crate) struct Writer<W: Write>(pub(crate) W);

impl<W: Write> Writer<W> {
    pub(crate) fn bytes(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.0.write_all(b)
    }
    pub(crate) fn u8(&mut self, v: u8) -> std::io::Result<()> {
        self.bytes(&[v])
    }
    pub(crate) fn u16(&mut self, v: u16) -> std::io::Result<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub(crate) fn str(&mut self, v: &str) -> std::io::Result<()> {
        let b = v.as_bytes();
        let n = u16::try_from(b.len())
            .map_err(|_| std::io::Error::other(format!("string of {} bytes", b.len())))?;
        self.u16(n)?;
        self.bytes(b)
    }
    pub(crate) fn u32(&mut self, v: u32) -> std::io::Result<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub(crate) fn i64(&mut self, v: i64) -> std::io::Result<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub(crate) fn i32(&mut self, v: i32) -> std::io::Result<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub(crate) fn u64(&mut self, v: u64) -> std::io::Result<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub(crate) fn f32(&mut self, v: f32) -> std::io::Result<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub(crate) fn f64(&mut self, v: f64) -> std::io::Result<()> {
        self.bytes(&v.to_le_bytes())
    }
}

pub(crate) struct Reader<R: Read>(pub(crate) R);

impl<R: Read> Reader<R> {
    pub(crate) fn array<const N: usize>(&mut self) -> std::io::Result<[u8; N]> {
        let mut b = [0; N];
        self.0.read_exact(&mut b)?;
        Ok(b)
    }
    pub(crate) fn u8(&mut self) -> std::io::Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    pub(crate) fn u16(&mut self) -> std::io::Result<u16> {
        self.array().map(u16::from_le_bytes)
    }
    pub(crate) fn str(&mut self) -> Result<String, SaveError> {
        let n = self.u16()? as usize;
        let mut b = vec![0; n];
        self.0.read_exact(&mut b)?;
        String::from_utf8(b).map_err(|_| SaveError::Corrupt("string is not UTF-8".into()))
    }
    pub(crate) fn u32(&mut self) -> std::io::Result<u32> {
        self.array().map(u32::from_le_bytes)
    }
    pub(crate) fn i64(&mut self) -> std::io::Result<i64> {
        self.array().map(i64::from_le_bytes)
    }
    pub(crate) fn i32(&mut self) -> std::io::Result<i32> {
        self.array().map(i32::from_le_bytes)
    }
    pub(crate) fn u64(&mut self) -> std::io::Result<u64> {
        self.array().map(u64::from_le_bytes)
    }
    pub(crate) fn f32(&mut self) -> std::io::Result<f32> {
        self.array().map(f32::from_le_bytes)
    }
    pub(crate) fn f64(&mut self) -> std::io::Result<f64> {
        self.array().map(f64::from_le_bytes)
    }
}

/// The named sections (see the module docs).
fn write_sections<W: Write>(w: &mut Writer<W>, sections: &[SaveSection]) -> std::io::Result<()> {
    let n = u16::try_from(sections.len())
        .map_err(|_| std::io::Error::other(format!("{} save sections", sections.len())))?;
    w.u16(n)?;
    for s in sections {
        if sections.iter().filter(|t| t.name == s.name).count() > 1 {
            return Err(std::io::Error::other(format!(
                "save section {:?} given twice",
                s.name
            )));
        }
        let len = u32::try_from(s.bytes.len())
            .map_err(|_| std::io::Error::other(format!("save section {:?} too long", s.name)))?;
        w.str(&s.name)?;
        w.u32(len)?;
        w.bytes(&s.bytes)?;
    }
    Ok(())
}

/// The sections [`write_sections`] wrote; `bytes` is the file size (a
/// corrupt length cannot reserve more).
pub(crate) fn read_sections<R: Read>(
    r: &mut Reader<R>,
    bytes: u64,
) -> Result<Vec<SaveSection>, SaveError> {
    let n = r.u16()? as usize;
    let mut out: Vec<SaveSection> = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.str()?;
        let len = r.u32()? as u64;
        if len > bytes {
            return Err(SaveError::Corrupt(format!(
                "section {name:?} of {len} bytes in a file of {bytes}"
            )));
        }
        if out.iter().any(|s| s.name == name) {
            return Err(SaveError::Corrupt(format!("section {name:?} twice")));
        }
        let mut b = vec![0; len as usize];
        r.0.read_exact(&mut b)?;
        out.push(SaveSection { name, bytes: b });
    }
    Ok(out)
}

/// A chunk's (or object's) brick refs and mixed bricks.
pub(crate) fn write_bricks<W: Write>(w: &mut Writer<W>, p: &PackedChunk) -> std::io::Result<()> {
    write_table(w, &p.data, &p.mixed)
}

/// A brick table's refs and its mixed bricks.
pub(crate) fn write_table<W: Write>(
    w: &mut Writer<W>,
    data: &crate::chunk::ChunkData,
    mixed: &[Brick],
) -> std::io::Result<()> {
    for r in &data.bricks {
        w.u32(r.0)?;
    }
    w.u32(mixed.len() as u32)?;
    for b in mixed {
        w.bytes(&b.voxels)?;
    }
    Ok(())
}

/// The brick refs and mixed bricks written by [`write_bricks`], checked;
/// `what` names the record in errors.
pub(crate) fn read_bricks<R: Read>(
    r: &mut Reader<R>,
    what: &str,
) -> Result<PackedChunk, SaveError> {
    let mut refs = [BrickRef::EMPTY; CHUNK_BRICK_COUNT];
    for slot in &mut refs {
        *slot = BrickRef(r.u32()?);
    }
    let mixed_count = r.u32()? as usize;
    if mixed_count > CHUNK_BRICK_COUNT {
        return Err(SaveError::Corrupt(format!(
            "{what} claims {mixed_count} bricks"
        )));
    }
    let mut p = PackedChunk::empty();
    for (i, br) in refs.into_iter().enumerate() {
        let br = match br.kind() {
            BrickRefKind::Pool(j) if j as usize >= mixed_count => {
                return Err(SaveError::Corrupt(format!(
                    "{what}: brick ref {j} >= {mixed_count}"
                )));
            }
            // A solid brick of air would break the occupancy invariant.
            BrickRefKind::Uniform(0) => {
                return Err(SaveError::Corrupt(format!("{what}: uniform brick of air")));
            }
            // Only the low byte is the material: store the canonical
            // encoding, since chunks compare raw refs (`ChunkData::uniform`).
            BrickRefKind::Uniform(m) => BrickRef::uniform(m),
            _ => br,
        };
        p.data.set_brick(i, br);
    }
    p.mixed.reserve_exact(mixed_count);
    for _ in 0..mixed_count {
        let mut b = Brick::EMPTY;
        r.0.read_exact(&mut b.voxels)?;
        b.rebuild_occupancy();
        // Pool bricks are mixed by invariant; an all-air one would also
        // make an object "solid" by its mask and then fail to install.
        if b.is_empty() {
            return Err(SaveError::Corrupt(format!("{what}: mixed brick of air")));
        }
        p.mixed.push(b);
    }
    Ok(p)
}

impl World {
    /// Write the world to `path` without simulation state and with an
    /// unnamed identity (tests, tools): [`World::save_with`] with
    /// [`SaveIdentity::default`] and no [`SimSave`].
    pub fn save(&self, path: &Path, meta: &SaveMeta) -> Result<SaveStats, SaveError> {
        self.save_with(path, meta, &SaveIdentity::default(), None)
    }

    /// Write every edited level 0 chunk (live and stored, as deltas), the
    /// objects, the clock, the simulation's records and `meta` to `path`,
    /// stamped with `identity`. See the module docs for the format.
    pub fn save_with(
        &self,
        path: &Path,
        meta: &SaveMeta,
        identity: &SaveIdentity,
        sim: Option<&SimSave>,
    ) -> Result<SaveStats, SaveError> {
        self.save_sections(path, meta, identity, sim, &[])
    }

    /// [`World::save_with`] plus the named `sections` (unique names),
    /// written after the simulation records and handed back by
    /// [`LoadedSave::section`].
    pub fn save_sections(
        &self,
        path: &Path,
        meta: &SaveMeta,
        identity: &SaveIdentity,
        sim: Option<&SimSave>,
        sections: &[SaveSection],
    ) -> Result<SaveStats, SaveError> {
        let tmp = path.with_extension("tmp");
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        let mut stats = match self.write_save(&tmp, meta, identity, sim, sections) {
            Ok(s) => s,
            Err(e) => {
                // Best effort: the write error is what the caller needs.
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        std::fs::rename(&tmp, path)?;
        stats.bytes = std::fs::metadata(path)?.len();
        Ok(stats)
    }

    /// Write the save to `tmp` (see [`World::save_with`]); `bytes` is
    /// left 0.
    fn write_save(
        &self,
        tmp: &Path,
        meta: &SaveMeta,
        identity: &SaveIdentity,
        sim: Option<&SimSave>,
        sections: &[SaveSection],
    ) -> Result<SaveStats, SaveError> {
        self.write_save_to(
            BufWriter::new(File::create(tmp)?),
            meta,
            identity,
            sim,
            sections,
        )
    }

    /// Write the save to `out` (a file or memory, `save/bytes.rs`);
    /// `bytes` is left 0.
    pub(crate) fn write_save_to<W: Write>(
        &self,
        out: W,
        meta: &SaveMeta,
        identity: &SaveIdentity,
        sim: Option<&SimSave>,
        sections: &[SaveSection],
    ) -> Result<SaveStats, SaveError> {
        let mut stats = SaveStats::default();
        let mut w = Writer(out);
        self.write_header(&mut w, meta, identity, sim)?;
        self.write_chunks(&mut w, &mut stats)?;
        self.write_rest(&mut w, sim, sections, &mut stats)?;
        w.0.flush()?;
        Ok(stats)
    }

    /// The chunk count and records: every edited level 0 chunk, live and
    /// stored, as its delta ([`World::save_delta`]) unless that delta is
    /// empty (edits that restored the generator's voxels), in key order
    /// (z, y, x; both sets iterate in it), so the file does not depend on
    /// where the windows are. Coarse chunks are not written: they are
    /// derived from level 0 when they load.
    fn write_chunks<W: Write>(
        &self,
        w: &mut Writer<W>,
        stats: &mut SaveStats,
    ) -> Result<(), SaveError> {
        let mut keys: Vec<IVec3> = self
            .edited
            .live()
            .chain(self.edited.stored().map(|(k, _)| k))
            .filter(|&(l, _)| l == 0)
            .map(|(_, c)| c)
            .collect();
        keys.sort_unstable_by_key(|c| (c.z, c.y, c.x));
        keys.dedup();
        let deltas: Vec<_> = keys
            .into_iter()
            .filter_map(|c| Some((c, self.save_delta(c)?)))
            .filter(|(_, d)| {
                d.base() == DeltaBase::Air
                    || d.touched_bricks().next().is_some()
                    || !d.structure.is_empty()
            })
            .collect();
        w.u32(deltas.len() as u32)?;
        for (c, d) in &deltas {
            stats.bricks += deltas::write_delta(w, *c, d)?;
            // Its structure pages.
            structure::write_structure(w, &d.structure)?;
        }
        stats.chunks = deltas.len();
        Ok(())
    }

    /// Everything after the chunk records (see the module docs), the end
    /// marker included.
    fn write_rest<W: Write>(
        &self,
        w: &mut Writer<W>,
        sim: Option<&SimSave>,
        sections: &[SaveSection],
        stats: &mut SaveStats,
    ) -> Result<(), SaveError> {
        let (objects, bricks) = objects::write_objects(w, self)?;
        stats.objects = objects;
        stats.bricks += bricks;
        warm::write_warm(w, self)?;
        placements::write_placements(w, self)?;
        w.u64(self.objects.applied_serial())?;
        foliage::write_foliage(w, self)?;
        wear::write_wear(w, self)?;
        sim::write_journal(w, self)?;
        stats.records = sim::write_records(w, self, sim)?;
        write_sections(w, sections)?;
        w.bytes(END_MAGIC)?;
        Ok(())
    }
}

impl World {
    /// Everything before the chunk count (see the module docs).
    pub(crate) fn write_header<W: Write>(
        &self,
        w: &mut Writer<W>,
        meta: &SaveMeta,
        identity: &SaveIdentity,
        sim: Option<&SimSave>,
    ) -> std::io::Result<()> {
        w.bytes(MAGIC)?;
        w.u32(SAVE_VERSION)?;
        w.u32(VOXELS_PER_METER)?;
        w.u32(self.levels.len() as u32)?;
        // The traced windows (the config's dims): the simulation margin
        // is a machine choice a save does not bind.
        for l in &self.levels {
            for d in l.trace_dims().to_array() {
                w.u32(d)?;
            }
        }
        w.u64(meta.seed)?;
        sim::write_identity(w, identity)?;
        w.u64(self.clock.step)?;
        w.u64(self.objects.next_serial())?;
        w.u64(self.log.position)?;
        crate::command::codec::write_day(w, &self.clock.day)?;
        for c in meta.camera_position.to_array() {
            w.f64(c)?;
        }
        w.f32(meta.yaw)?;
        w.f32(meta.pitch)?;
        sim::write_materials(w, &self.materials)?;
        sim::write_sim_header(w, sim)?;
        sim::write_wind_field(w, &self.wind)?;
        sim::write_sea(w, &self.sea)?;
        Ok(())
    }
}

mod bytes;
mod load;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_rest;

pub use bytes::SaveLayout;
pub use load::{LoadedSave, RETIRED_RULES};
