//! The placement records of a save (format 14): patterns by name,
//! materials through the save's material table.

use std::io::{Read, Write};

use glam::I64Vec3;

use super::{Reader, SaveError, Writer};
use crate::place::{Overlap, PatternRegistry, PlacementRecord};
use crate::world::World;

/// Most records a save may claim (a corrupt count cannot reserve
/// gigabytes).
const MAX_RECORDS: u32 = 1 << 24;

/// `u64` next serial, `u32` count, then per record in serial order: `u64`
/// serial, str pattern name, 3 x i64 anchor, u16 yaw, 3 x i32 extent,
/// 4 x u8 materials, u32 seed, u8 overlap mode, u32 pieces.
pub(super) fn write_placements<W: Write>(w: &mut Writer<W>, world: &World) -> std::io::Result<()> {
    w.u64(world.placements.next_serial())?;
    w.u32(world.placements.len() as u32)?;
    for r in world.placements.iter() {
        let name = world.patterns.get(r.pattern).map_or("", |p| p.name());
        w.u64(r.serial)?;
        w.str(name)?;
        for c in r.anchor.to_array() {
            w.i64(c)?;
        }
        w.u16(r.yaw)?;
        for e in r.extent {
            w.i32(e)?;
        }
        w.bytes(&r.materials)?;
        w.u32(r.seed)?;
        w.u8(r.overlap.to_u8())?;
        w.u32(r.pieces)?;
    }
    Ok(())
}

/// What [`write_placements`] wrote: the next serial and the records, with
/// pattern ids of `patterns` and materials mapped through `map`.
pub(super) fn read_placements<R: Read>(
    r: &mut Reader<R>,
    patterns: &PatternRegistry,
    map: Option<&[u8; 256]>,
) -> Result<(u64, Vec<PlacementRecord>), SaveError> {
    let next = r.u64()?;
    let n = r.u32()?;
    if n > MAX_RECORDS {
        return Err(SaveError::Corrupt(format!("{n} placement records")));
    }
    let mut out: Vec<PlacementRecord> = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let serial = r.u64()?;
        let name = r.str()?;
        let pattern = patterns.id_of(&name).ok_or(SaveError::MissingName {
            kind: "pattern",
            name,
        })?;
        let anchor = I64Vec3::new(r.i64()?, r.i64()?, r.i64()?);
        let yaw = r.u16()?;
        let extent = [r.i32()?, r.i32()?, r.i32()?];
        let mut materials = r.array::<4>()?;
        if let Some(map) = map {
            materials = materials.map(|m| map[m as usize]);
        }
        let seed = r.u32()?;
        let o = r.u8()?;
        let overlap =
            Overlap::from_u8(o).ok_or_else(|| SaveError::Corrupt(format!("overlap mode {o}")))?;
        let pieces = r.u32()?;
        if out.last().is_some_and(|p| p.serial >= serial) || serial >= next {
            return Err(SaveError::Corrupt("placement serials out of order".into()));
        }
        out.push(PlacementRecord {
            serial,
            pattern,
            anchor,
            yaw,
            extent,
            materials,
            seed,
            overlap,
            pieces,
        });
    }
    Ok((next, out))
}
