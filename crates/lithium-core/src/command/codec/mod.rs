//! Binary form of commands and of recordings (`--record`, `--replay`):
//! the same little-endian, versioned style as save files. Only the
//! current [`RECORDING_VERSION`] is read: recordings break freely when
//! the format changes (no compatibility shims).
//!
//! A recording is what a replay needs besides the generator: the seed,
//! the step the log starts at, the log, the *anchor track* (where the
//! authority's level windows were centred, so a replay streams in the
//! same terrain before each command), the *load track* (which level 0
//! chunks the run had loaded at each step, so the replay's players,
//! objects and simulation hold still where the original's did) and,
//! optionally, the state hash at the end so a replay can say whether it
//! matched.
//!
//! ```text
//! magic        8 bytes  "LITHCMDS"
//! version      u32      33
//! seed         u64
//! generator    u32      generator version the log was recorded with
//! terrain      u64      the generator pipeline's stable hash
//! pack         str name, str version of the content pack
//! commands     u16 count, per custom command handler: u16 id, str name
//! patterns     u16 count, per placement pattern: u16 id, str name
//!              (`World::patterns`; a replay maps ids by name)
//! window       3 x u32  level 0's window in chunks, simulation margin
//!                       included: where the simulation ran
//! start step   u64
//! day          u64 anchor step, u32 anchor phase, u64 steps per day:
//!              the time of day at the start
//! wind         u8 flag, then the world's wind settings by name
//!              (the save's wind section)
//! end step     u64
//! end hash     u8 flag, u64
//! anchors      u32 count, per anchor: u64 step, 3 x f64 position (m),
//!              f32 radius (m)
//! load track   the changes grouped by step, each step's loaded and
//!              unloaded level 0 chunks as a list or a bitmap, then the
//!              level 0 window's moves ([`track`])
//! commands     u32 count, per command: u64 step, u16 origin, u32 seq,
//!              u8 kind, then the kind's fields ([`kinds`])
//! end magic    8 bytes  "LITHEND\0"
//! ```

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use glam::DVec3;

use crate::anchor::Anchor;
use crate::save::{END_MAGIC, Reader, SaveError, Writer};

use super::Command;

mod kinds;
mod restore;
#[cfg(test)]
mod tests;
mod track;

pub(crate) use kinds::{read_command, read_day, write_command, write_day};

/// One command in the binary form recordings use (`u16` origin, `u32`
/// seq, `u8` kind, then the kind's fields): what the network sends
/// (networking-math §2), so the wire and `--record` agree.
pub fn encode_command(c: &Command) -> Vec<u8> {
    let mut w = Writer(Vec::new());
    write_command(&mut w, c).expect("writing to a Vec cannot fail");
    w.0
}

/// Read a command [`encode_command`] wrote, checked; the bytes must hold
/// exactly one.
pub fn decode_command(bytes: &[u8]) -> Result<Command, SaveError> {
    let mut r = Reader(bytes);
    let c = read_command(&mut r)?;
    if !r.0.is_empty() {
        return Err(SaveError::Corrupt("trailing bytes after a command".into()));
    }
    Ok(c)
}

const MAGIC: &[u8; 8] = b"LITHCMDS";
/// Current recording format version, the only one read: bumped whenever
/// the header, a command's fields or the meaning of a replay change (a
/// recording from another version is refused, not converted). Command
/// kind numbers once used (7, 14, 18 to 24) are never reused.
pub const RECORDING_VERSION: u32 = 39;
/// Longest custom command payload a recording may hold.
const MAX_PAYLOAD: u32 = 1 << 20;
/// Most entries a recording may claim (a corrupt count cannot reserve
/// gigabytes).
const MAX_ENTRIES: u32 = 1 << 24;

/// A recorded session: everything a replay needs besides the generator.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recording {
    /// Generator seed.
    pub seed: u64,
    /// Generator version the log was recorded with.
    pub generator_version: u32,
    /// The generator pipeline's `stable_hash` (stages and parameters).
    pub terrain_hash: u64,
    /// Content pack name.
    pub pack_name: String,
    /// Content pack version.
    pub pack_version: String,
    /// `(id, name)` of the world's custom command handlers
    /// ([`super::CommandRegistry::table`]): a replay maps ids by name.
    pub custom_commands: Vec<(u16, String)>,
    /// `(id, name)` of the world's placement patterns
    /// ([`crate::place::PatternRegistry::table`]): a replay maps ids by
    /// name.
    pub patterns: Vec<(u16, String)>,
    /// Level 0's window in chunks, simulation margin included
    /// (`World::levels[0].dims`). The simulation runs in it, so a replay
    /// runs in the same one (it is no command, as each player of a
    /// multiplayer world keeps their own, a recording never spans a
    /// change, which reloads the world).
    pub level0_window: glam::UVec3,
    /// World clock step when recording started.
    pub start_step: u64,
    /// The time of day at the start (`WorldClock::day`).
    pub day: crate::clock::DayCycle,
    /// The world's wind: fire reads its quantised prevailing term, so a
    /// replay must run under it (`None`: the run's flags give it).
    pub wind: Option<crate::wind::WindSettings>,
    /// The world's sea at the start: its waves push what floats and
    /// swims, so a replay must run under it (`None`: the run's pack
    /// gives it).
    pub sea: Option<crate::sea::SeaSettings>,
    /// World clock step when recording stopped.
    pub end_step: u64,
    /// `World::state_hash` at `end_step`, if it was taken.
    pub end_hash: Option<u64>,
    /// `(step, anchor)`: where the level windows were centred from that
    /// step on.
    pub anchors: Vec<(u64, Anchor)>,
    /// The load track ([`crate::residency`]): every change of the loaded
    /// level 0 set and every move of its window, by step.
    pub residency: crate::residency::LoadTrack,
    /// The command log.
    pub commands: Vec<(u64, Command)>,
}

impl Recording {
    /// Write to `path` (through a temporary file, like saves).
    pub fn save(&self, path: &Path) -> Result<(), SaveError> {
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        {
            let mut w = Writer(BufWriter::new(File::create(&tmp)?));
            self.write(&mut w)?;
            w.0.flush()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Read from `path`, checking every field.
    pub fn load(path: &Path) -> Result<Self, SaveError> {
        let mut r = Reader(BufReader::new(File::open(path)?));
        Self::read(&mut r)
    }

    fn write<W: Write>(&self, w: &mut Writer<W>) -> std::io::Result<()> {
        w.bytes(MAGIC)?;
        w.u32(RECORDING_VERSION)?;
        w.u64(self.seed)?;
        w.u32(self.generator_version)?;
        w.u64(self.terrain_hash)?;
        w.str(&self.pack_name)?;
        w.str(&self.pack_version)?;
        for table in [&self.custom_commands, &self.patterns] {
            w.u16(table.len() as u16)?;
            for (id, name) in table {
                w.u16(*id)?;
                w.str(name)?;
            }
        }
        for d in self.level0_window.to_array() {
            w.u32(d)?;
        }
        w.u64(self.start_step)?;
        write_day(w, &self.day)?;
        w.u8(self.wind.is_some() as u8)?;
        if let Some(wind) = &self.wind {
            crate::save::write_wind(w, wind)?;
        }
        w.u8(self.sea.is_some() as u8)?;
        if let Some(sea) = &self.sea {
            crate::save::write_sea(w, sea)?;
        }
        w.u64(self.end_step)?;
        w.u8(self.end_hash.is_some() as u8)?;
        w.u64(self.end_hash.unwrap_or(0))?;
        w.u32(self.anchors.len() as u32)?;
        for (step, a) in &self.anchors {
            w.u64(*step)?;
            for c in a.pos.to_array() {
                w.f64(c)?;
            }
            w.f32(a.radius)?;
        }
        track::write_track(w, &self.residency)?;
        w.u32(self.commands.len() as u32)?;
        for (step, c) in &self.commands {
            w.u64(*step)?;
            write_command(w, c)?;
        }
        w.bytes(END_MAGIC)
    }

    fn read<R: Read>(r: &mut Reader<R>) -> Result<Self, SaveError> {
        if &r.array::<8>()? != MAGIC {
            return Err(SaveError::BadMagic);
        }
        let version = r.u32()?;
        if version != RECORDING_VERSION {
            return Err(SaveError::UnsupportedVersion(version));
        }
        let mut out = Recording {
            seed: r.u64()?,
            generator_version: r.u32()?,
            terrain_hash: r.u64()?,
            pack_name: r.str()?,
            pack_version: r.str()?,
            custom_commands: read_table(r)?,
            patterns: read_table(r)?,
            ..Default::default()
        };
        out.level0_window = glam::UVec3::new(r.u32()?, r.u32()?, r.u32()?);
        out.start_step = r.u64()?;
        out.day = read_day(r)?;
        if flag(r, "wind")? {
            out.wind = Some(crate::save::read_wind(r)?);
        }
        if flag(r, "sea")? {
            out.sea = Some(crate::save::read_sea(r)?);
        }
        out.end_step = r.u64()?;
        let has_hash = r.u8()? != 0;
        let hash = r.u64()?;
        out.end_hash = has_hash.then_some(hash);
        let n = count(r)?;
        for _ in 0..n {
            let step = r.u64()?;
            let p = DVec3::new(r.f64()?, r.f64()?, r.f64()?);
            let radius = r.f32()?;
            if !p.is_finite() || !radius.is_finite() {
                return Err(SaveError::Corrupt("anchor".into()));
            }
            out.anchors.push((step, Anchor::new(p, radius)));
        }
        out.residency = track::read_track(r)?;
        let n = count(r)?;
        let mut last = 0;
        for i in 0..n {
            let step = r.u64()?;
            if step < last {
                return Err(SaveError::Corrupt(format!("command {i} out of step order")));
            }
            last = step;
            out.commands.push((step, read_command(r)?));
        }
        if &r.array::<8>()? != END_MAGIC {
            return Err(SaveError::Corrupt("missing end marker".into()));
        }
        Ok(out)
    }
}

/// A `(u16 id, name)` table: custom command handlers, patterns.
fn read_table<R: Read>(r: &mut Reader<R>) -> Result<Vec<(u16, String)>, SaveError> {
    let n = r.u16()?;
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        out.push((r.u16()?, r.str()?));
    }
    Ok(out)
}

/// A u32 count, bounded by [`MAX_ENTRIES`].
fn count<R: Read>(r: &mut Reader<R>) -> Result<u32, SaveError> {
    let n = r.u32()?;
    if n > MAX_ENTRIES {
        return Err(SaveError::Corrupt(format!("count {n}")));
    }
    Ok(n)
}

/// A u8 that must be 0 or 1.
fn flag<R: Read>(r: &mut Reader<R>, what: &str) -> Result<bool, SaveError> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        v => Err(SaveError::Corrupt(format!("{what}: flag {v}"))),
    }
}
