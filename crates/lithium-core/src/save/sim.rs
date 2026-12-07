//! The parts of a save that identify what a save was made with
//! (generator, content pack, material and rule names) and the tick
//! simulation's records ([`SimRecord`]).

use std::io::{Read, Write};

use glam::IVec3;

use super::water::WaterRecord;
use super::{Reader, SaveError, Writer};
use crate::journal::{BrickChange, ChangeSource};
use crate::materials::MaterialRegistry;
use crate::packed::{ScheduledRecord, SimAttributePage, SimRecord};
use crate::world::World;

/// What a save must match to load: the generator version and pipeline
/// hash (`lithium-gen`, which core does not know), and the content pack's
/// name and version; plus the registry versions it was made with
/// (recorded, not compared: saves map material, rule and command ids by
/// name).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveIdentity {
    /// `lithium_gen::GENERATOR_VERSION`.
    pub generator_version: u32,
    /// `GeneratorPipeline::stable_hash` of the world's generator.
    pub terrain_hash: u64,
    /// Content pack name.
    pub pack_name: String,
    /// Content pack version.
    pub pack_version: String,
    /// [`MaterialRegistry::version`] when saved.
    pub material_version: u32,
    /// `CommandRegistry::version` when saved.
    pub command_version: u32,
}

impl SaveIdentity {
    /// `world`'s registry versions filled in (the generator and pack
    /// fields are the caller's).
    pub fn with_registries(mut self, world: &World) -> Self {
        self.material_version = world.materials.version();
        self.command_version = world.commands.version();
        self
    }
}

/// What a tick simulation adds to a save: its tick rate, rule table and
/// running hash, and the records of the chunks it is simulating (frozen
/// chunks' records are in the world's edited store already).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SimSave {
    /// Simulation ticks per simulated second.
    pub tps: u32,
    /// The rule registry's version (a hash of its table).
    pub registry_version: u32,
    /// `(id, name)` of every registered rule, by id.
    pub rules: Vec<(u16, String)>,
    /// The running per-tick hash.
    pub hash: u64,
    /// Records of the active chunks.
    pub active: Vec<(IVec3, SimRecord)>,
    /// The water's bookkeeping.
    pub water: WaterRecord,
    /// The heat field (save format 10).
    pub heat: HeatRecord,
}

/// The heat field a save keeps (`docs/systems/heat.md` §8): every hot
/// brick in key order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeatRecord {
    /// The cells, in (z, y, x) brick order.
    pub cells: Vec<HeatCellRecord>,
}

/// One hot brick of a [`HeatRecord`] (`lithium_sim::heat::HeatCell`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeatCellRecord {
    /// Global level 0 brick.
    pub brick: IVec3,
    /// Temperature, milli-degrees Celsius.
    pub t: i32,
    /// Low 32 bits of the tick of its last step.
    pub last: u32,
    /// Wake threshold, m°C.
    pub wake: i32,
    /// Source weight, per mille.
    pub weight: u16,
    /// Hottest source material (the saving registry's id; remapped on
    /// load).
    pub src: u8,
    /// Flags.
    pub flags: u8,
}

/// The simulation header read from a save.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SimSaved {
    /// Simulation ticks per simulated second.
    pub tps: u32,
    /// The saving registry's version.
    pub registry_version: u32,
    /// The running per-tick hash.
    pub hash: u64,
    /// The saving registry's `(id, name)` table.
    pub rules: Vec<(u16, String)>,
    /// The water's bookkeeping.
    pub water: WaterRecord,
    /// The heat field.
    pub heat: HeatRecord,
}

/// Most entries of any list in a record (a corrupt count guard).
pub(super) const MAX_LIST: usize = 1 << 24;

pub(super) fn write_identity<W: Write>(
    w: &mut Writer<W>,
    id: &SaveIdentity,
) -> std::io::Result<()> {
    w.u32(id.generator_version)?;
    w.u64(id.terrain_hash)?;
    w.str(&id.pack_name)?;
    w.str(&id.pack_version)?;
    w.u32(id.material_version)?;
    w.u32(id.command_version)
}

pub(super) fn read_identity<R: Read>(r: &mut Reader<R>) -> Result<SaveIdentity, SaveError> {
    Ok(SaveIdentity {
        generator_version: r.u32()?,
        terrain_hash: r.u64()?,
        pack_name: r.str()?,
        pack_version: r.str()?,
        material_version: r.u32()?,
        command_version: r.u32()?,
    })
}

/// Every registered material (id 1 and up) as `(id, name)`.
pub(super) fn write_materials<W: Write>(
    w: &mut Writer<W>,
    materials: &MaterialRegistry,
) -> std::io::Result<()> {
    let named: Vec<(u8, &str)> = (1..=255u8)
        .filter_map(|id| materials.name(id).map(|n| (id, n)))
        .collect();
    w.u16(named.len() as u16)?;
    for (id, name) in named {
        w.u8(id)?;
        w.str(name)?;
    }
    Ok(())
}

/// The map from the saving registry's material ids to `materials`' ids,
/// by name; `None` when it is the identity.
pub(super) fn read_materials<R: Read>(
    r: &mut Reader<R>,
    materials: &MaterialRegistry,
) -> Result<Option<[u8; 256]>, SaveError> {
    let n = r.u16()? as usize;
    let mut map: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut identity = true;
    for _ in 0..n {
        let id = r.u8()?;
        let name = r.str()?;
        let Some(cur) = materials.id_of(&name) else {
            return Err(SaveError::MissingName {
                kind: "material",
                name,
            });
        };
        map[id as usize] = cur;
        identity &= cur == id;
    }
    Ok((!identity).then_some(map))
}

/// The world's wind settings by name and value (the command recordings'
/// header).
pub(crate) fn write_wind<W: Write>(
    w: &mut Writer<W>,
    s: &crate::wind::WindSettings,
) -> std::io::Result<()> {
    write_pairs(w, &s.to_pairs())
}

/// The world's wind in a save: every setting by name and value, then
/// the weather a command set ([`crate::wind::Weather::to_pairs`]).
pub(super) fn write_wind_field<W: Write>(
    w: &mut Writer<W>,
    f: &crate::wind::WindField,
) -> std::io::Result<()> {
    let mut pairs = f.settings.to_pairs().to_vec();
    pairs.extend(f.weather.to_pairs());
    write_pairs(w, &pairs)
}

fn write_pairs<W: Write>(w: &mut Writer<W>, pairs: &[(&str, f64)]) -> std::io::Result<()> {
    w.u16(pairs.len() as u16)?;
    for (name, value) in pairs {
        w.str(name)?;
        w.f64(*value)?;
    }
    Ok(())
}

/// Read [`write_wind`]'s section: a name this build lacks or a value out
/// of range is refused (no shims); missing names keep their defaults.
pub(crate) fn read_wind<R: Read>(
    r: &mut Reader<R>,
) -> Result<crate::wind::WindSettings, SaveError> {
    let mut s = crate::wind::WindSettings::default();
    for (name, value) in read_wind_pairs(r)? {
        // Checked by the read (a weather name is not a setting).
        let _ = s.set(&name, value);
    }
    Ok(s)
}

/// [`write_wind`]'s section as its names and values, each checked as
/// [`read_wind`] checks it: a save keeps the names it was made with, and
/// a load takes any missing keys from the pack defaults (for example,
/// the storm keys).
pub(crate) fn read_wind_pairs<R: Read>(r: &mut Reader<R>) -> Result<Vec<(String, f64)>, SaveError> {
    let mut check = crate::wind::WindSettings::default();
    let mut weather = crate::wind::Weather::default();
    let n = r.u16()? as usize;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.str()?;
        let value = r.f64()?;
        if crate::wind::Weather::is_name(&name) {
            weather.set(&name, value).map_err(SaveError::Corrupt)?;
            out.push((name, value));
            continue;
        }
        check.set(&name, value).map_err(|e| match e {
            crate::wind::WindSettingError::Unknown(name) => SaveError::MissingName {
                kind: "wind setting",
                name,
            },
            e => SaveError::Corrupt(e.to_string()),
        })?;
        out.push((name, value));
    }
    Ok(out)
}

/// The names and values of sea `s` (a save's sea section, a recording's
/// header and the `SetSea` command).
fn sea_pairs(s: &crate::sea::SeaSettings) -> [(&'static str, f64); 12] {
    [
        ("height_per_ms", s.height_per_ms as f64),
        ("height_power", s.height_power as f64),
        ("height_max_m", s.height_max_m as f64),
        ("steepness", s.steepness as f64),
        ("spread", s.spread as f64),
        ("swell", s.swell as f64),
        ("swell_steepness", s.swell_steepness as f64),
        ("swell_spread", s.swell_spread as f64),
        ("choppiness", s.choppiness as f64),
        ("shoal_ratio", s.shoal_ratio as f64),
        ("shoal_depth_m", s.shoal_depth_m as f64),
        ("push", s.push as f64),
    ]
}

/// Set sea setting `name` of `s`; an unknown name is refused.
pub(super) fn set_sea(
    s: &mut crate::sea::SeaSettings,
    name: &str,
    value: f64,
) -> Result<(), SaveError> {
    let field = match name {
        "height_per_ms" => &mut s.height_per_ms,
        "height_power" => &mut s.height_power,
        "height_max_m" => &mut s.height_max_m,
        "steepness" => &mut s.steepness,
        "spread" => &mut s.spread,
        "swell" => &mut s.swell,
        "swell_steepness" => &mut s.swell_steepness,
        "swell_spread" => &mut s.swell_spread,
        "choppiness" => &mut s.choppiness,
        "shoal_ratio" => &mut s.shoal_ratio,
        "shoal_depth_m" => &mut s.shoal_depth_m,
        "push" => &mut s.push,
        _ => {
            return Err(SaveError::MissingName {
                kind: "sea setting",
                name: name.to_string(),
            });
        }
    };
    *field = value as f32;
    Ok(())
}

/// The world's sea: every setting by name and value (an `f32` is exact
/// in an `f64`).
pub(crate) fn write_sea<W: Write>(
    w: &mut Writer<W>,
    s: &crate::sea::SeaSettings,
) -> std::io::Result<()> {
    write_pairs(w, &sea_pairs(s))
}

/// [`write_sea`]'s section as its names and values: a name this build
/// lacks is refused (no shims). A load takes the names a save lacks
/// from the world it loads into (its pack), as the wind's.
pub(super) fn read_sea_pairs<R: Read>(r: &mut Reader<R>) -> Result<Vec<(String, f64)>, SaveError> {
    let mut check = crate::sea::SeaSettings::default();
    let n = r.u16()? as usize;
    if n > sea_pairs(&check).len() {
        return Err(SaveError::Corrupt(format!("{n} sea settings")));
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = r.str()?;
        let value = r.f64()?;
        set_sea(&mut check, &name, value)?;
        out.push((name, value));
    }
    Ok(out)
}

/// [`write_sea`]'s section over the engine's defaults, in range (a
/// recording's header, the `SetSea` command).
pub(crate) fn read_sea<R: Read>(r: &mut Reader<R>) -> Result<crate::sea::SeaSettings, SaveError> {
    let mut s = crate::sea::SeaSettings::default();
    for (name, value) in read_sea_pairs(r)? {
        set_sea(&mut s, &name, value)?;
    }
    s.check().map_err(SaveError::Corrupt)?;
    Ok(s)
}

pub(super) fn write_sim_header<W: Write>(
    w: &mut Writer<W>,
    sim: Option<&SimSave>,
) -> std::io::Result<()> {
    let Some(s) = sim else {
        return w.u8(0);
    };
    w.u8(1)?;
    w.u32(s.tps)?;
    w.u32(s.registry_version)?;
    w.u64(s.hash)?;
    w.u16(s.rules.len() as u16)?;
    for (id, name) in &s.rules {
        w.u16(*id)?;
        w.str(name)?;
    }
    super::water::write_water(w, &s.water)?;
    w.u32(s.heat.cells.len() as u32)?;
    for c in &s.heat.cells {
        for v in c.brick.to_array() {
            w.u32(v as u32)?;
        }
        w.u32(c.t as u32)?;
        w.u32(c.last)?;
        w.u32(c.wake as u32)?;
        w.u16(c.weight)?;
        w.u8(c.src)?;
        w.u8(c.flags)?;
    }
    Ok(())
}

pub(super) fn read_sim_header<R: Read>(r: &mut Reader<R>) -> Result<Option<SimSaved>, SaveError> {
    match r.u8()? {
        0 => return Ok(None),
        1 => {}
        f => return Err(SaveError::Corrupt(format!("simulation flag {f}"))),
    }
    let tps = r.u32()?;
    let registry_version = r.u32()?;
    let hash = r.u64()?;
    let n = r.u16()? as usize;
    let mut rules = Vec::with_capacity(n);
    for _ in 0..n {
        rules.push((r.u16()?, r.str()?));
    }
    let water = super::water::read_water(r)?;
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} heat cells")));
    }
    let mut heat = HeatRecord {
        cells: Vec::with_capacity(n.min(1 << 16)),
    };
    for _ in 0..n {
        heat.cells.push(HeatCellRecord {
            brick: IVec3::new(r.u32()? as i32, r.u32()? as i32, r.u32()? as i32),
            t: r.u32()? as i32,
            last: r.u32()?,
            wake: r.u32()? as i32,
            weight: r.u16()?,
            src: r.u8()?,
            flags: r.u8()?,
        });
    }
    Ok(Some(SimSaved {
        tps,
        registry_version,
        hash,
        rules,
        water,
        heat,
    }))
}

/// Write the change journal's pending entries (the simulation reads them
/// at its next tick, so a save between ticks loses nothing).
pub(super) fn write_journal<W: Write>(w: &mut Writer<W>, world: &World) -> std::io::Result<()> {
    let entries = world.changes.entries();
    w.u32(entries.len() as u32)?;
    for e in entries {
        for v in e.brick.to_array() {
            w.i32(v)?;
        }
        for m in e.changed {
            w.u64(m)?;
        }
        for m in e.water_before {
            w.u64(m)?;
        }
        w.u64(e.step)?;
        w.u8(match e.source {
            ChangeSource::Command => 0,
            ChangeSource::Simulation => 1,
            ChangeSource::Water => 2,
            ChangeSource::WaterLevel => 3,
        })?;
    }
    Ok(())
}

/// The pending journal [`write_journal`] wrote.
pub(super) fn read_journal<R: Read>(r: &mut Reader<R>) -> Result<Vec<BrickChange>, SaveError> {
    let n = count(r.u32()? as usize, "journal entries")?;
    let mut out = Vec::with_capacity(n.min(65536));
    for _ in 0..n {
        let brick = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let mut changed = [0u64; 8];
        for m in &mut changed {
            *m = r.u64()?;
        }
        let mut water_before = [0u64; 8];
        for m in &mut water_before {
            *m = r.u64()?;
        }
        let step = r.u64()?;
        let source = match r.u8()? {
            0 => ChangeSource::Command,
            1 => ChangeSource::Simulation,
            2 => ChangeSource::Water,
            3 => ChangeSource::WaterLevel,
            s => return Err(SaveError::Corrupt(format!("journal source {s}"))),
        };
        out.push(BrickChange {
            brick,
            changed,
            water_before,
            step,
            source,
        });
    }
    Ok(out)
}

/// Write the records: the edited store's frozen ones and the
/// simulation's active ones, in chunk key order (z, y, x). Returns how
/// many were written.
pub(super) fn write_records<W: Write>(
    w: &mut Writer<W>,
    world: &World,
    sim: Option<&SimSave>,
) -> std::io::Result<usize> {
    let mut recs: Vec<(IVec3, SimRecord)> = world
        .edited
        .sim_records()
        .into_iter()
        .map(|(c, r)| (c, r.clone()))
        .collect();
    if let Some(s) = sim {
        recs.extend(s.active.iter().cloned());
    }
    recs.retain(|(_, r)| !r.is_empty());
    recs.sort_by_key(|(c, _)| (c.z, c.y, c.x));
    w.u32(recs.len() as u32)?;
    for (c, r) in &recs {
        for v in c.to_array() {
            w.i32(v)?;
        }
        w.u64(r.tick)?;
        for m in r.awake {
            w.u64(m)?;
        }
        w.u16(r.quiet.len() as u16)?;
        for (b, q) in &r.quiet {
            w.u16(*b)?;
            w.u8(*q)?;
        }
        w.u16(r.disturbed.len() as u16)?;
        for (b, m) in &r.disturbed {
            w.u16(*b)?;
            for x in m {
                w.u64(*x)?;
            }
        }
        w.u16(r.placed.len() as u16)?;
        for (b, m) in &r.placed {
            w.u16(*b)?;
            for x in m {
                w.u64(*x)?;
            }
        }
        w.u32(r.scheduled.len() as u32)?;
        for e in &r.scheduled {
            w.i64(e.delay)?;
            w.u8(e.prio as u8)?;
            w.u32(e.voxel)?;
            w.u16(e.rule)?;
            w.u16(e.payload)?;
        }
        w.u16(r.attributes.len() as u16)?;
        for a in &r.attributes {
            w.u16(a.layer)?;
            w.u16(a.brick)?;
            for v in a.values.iter() {
                w.u32(*v)?;
            }
        }
    }
    Ok(recs.len())
}

/// `n` if it is a plausible list length.
fn count(n: usize, what: &str) -> Result<usize, SaveError> {
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} {what}")));
    }
    Ok(n)
}

pub(super) fn read_records<R: Read>(
    r: &mut Reader<R>,
) -> Result<Vec<(IVec3, SimRecord)>, SaveError> {
    let n = r.u32()? as usize;
    let n = count(n, "simulation records")?;
    let mut out = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        let c = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let tick = r.u64()?;
        let mut awake = [0u64; 8];
        for m in &mut awake {
            *m = r.u64()?;
        }
        let nq = r.u16()? as usize;
        let mut quiet = Vec::with_capacity(nq);
        for _ in 0..nq {
            let b = r.u16()?;
            if b >= 512 {
                return Err(SaveError::Corrupt(format!("record {c}: brick {b}")));
            }
            quiet.push((b, r.u8()?));
        }
        let nd = r.u16()? as usize;
        let mut disturbed = Vec::with_capacity(nd);
        for _ in 0..nd {
            let b = r.u16()?;
            if b >= 512 {
                return Err(SaveError::Corrupt(format!("record {c}: brick {b}")));
            }
            let mut m = [0u64; 8];
            for x in &mut m {
                *x = r.u64()?;
            }
            disturbed.push((b, m));
        }
        let np = r.u16()? as usize;
        let mut placed = Vec::with_capacity(np);
        for _ in 0..np {
            let b = r.u16()?;
            if b >= 512 {
                return Err(SaveError::Corrupt(format!("record {c}: brick {b}")));
            }
            let mut m = [0u64; 8];
            for x in &mut m {
                *x = r.u64()?;
            }
            placed.push((b, m));
        }
        let ns = r.u32()? as usize;
        let ns = count(ns, "scheduled entries")?;
        let mut scheduled = Vec::with_capacity(ns.min(65536));
        for _ in 0..ns {
            let e = ScheduledRecord {
                delay: r.i64()?,
                prio: r.u8()? as i8,
                voxel: r.u32()?,
                rule: r.u16()?,
                payload: r.u16()?,
            };
            if e.voxel >= 64 * 64 * 64 {
                return Err(SaveError::Corrupt(format!("record {c}: voxel {}", e.voxel)));
            }
            scheduled.push(e);
        }
        let na = r.u16()? as usize;
        let mut attributes = Vec::with_capacity(na);
        for _ in 0..na {
            let layer = r.u16()?;
            let brick = r.u16()?;
            let mut values = Box::new([0u32; 512]);
            for v in values.iter_mut() {
                *v = r.u32()?;
            }
            attributes.push(SimAttributePage {
                layer,
                brick,
                values,
            });
        }
        out.push((
            c,
            SimRecord {
                tick,
                awake,
                quiet,
                disturbed,
                placed,
                scheduled,
                attributes,
            },
        ));
    }
    Ok(out)
}
