//! A restore's fields (undo and redo, [`super::super::Restore`]): u32
//! n brick patches (u8 level, 3 x i32 chunk, u16 brick, u8 value tag: 0
//! empty, 1 uniform with u8 material, 2 mixed with the 512 voxel bytes;
//! then u8 flag and, if 1, the 512 structure bytes, then u16 n worn
//! voxels: u16 voxel index, u8 wear, u64 next fade step, u16 fade
//! steps; recording 32), u32 n chunk patches
//! (u8 level, 3 x i32 coordinate, u8 flag and, if 1, the chunk's bricks
//! as a save holds them), u32 n removed serials, u32 n created objects
//! (u64 serial, object record, fixed state), u32 n placement patches
//! (u64 serial, u8 flag and, if 1, a placement record), u32 n
//! falling-foliage patches (u64 serial, u8 flag and, if 1, the job as a
//! save holds it, `crate::save::foliage`).
//!
//! A placement record is u16 pattern, 3 x i64 anchor, u16 yaw, 3 x i32
//! extent, 4 x u8 materials, u32 seed, u8 overlap mode, u32 pieces.

use std::io::{Read, Write};

use super::super::{BrickPatch, BrickValue, ChunkPatch, ObjectRecord, Restore};
use super::kinds::{
    i64vec, ivec, read_i64vec, read_ivec, read_object, read_state, write_object, write_state,
};
use super::{count, flag};
use crate::brick::Brick;
use crate::save::{Reader, SaveError, Writer, read_bricks, write_bricks};

pub(super) fn write_restore<W: Write>(w: &mut Writer<W>, r: &Restore) -> std::io::Result<()> {
    w.u32(r.bricks.len() as u32)?;
    for b in &r.bricks {
        w.u8(b.level)?;
        ivec(w, b.chunk)?;
        w.u16(b.brick)?;
        match &b.value {
            BrickValue::Empty => w.u8(0)?,
            BrickValue::Uniform(m) => {
                w.u8(1)?;
                w.u8(*m)?;
            }
            BrickValue::Mixed(brick) => {
                w.u8(2)?;
                w.bytes(&brick.voxels)?;
            }
        }
        match &b.structure {
            None => w.u8(0)?,
            Some(page) => {
                w.u8(1)?;
                w.bytes(&page[..])?;
            }
        }
        w.u16(b.wear.len() as u16)?;
        for e in &b.wear {
            w.u16(e.voxel.x as u16)?;
            w.u8(e.wear)?;
            w.u64(e.due)?;
            w.u16(e.fade)?;
        }
    }
    w.u32(r.chunks.len() as u32)?;
    for c in &r.chunks {
        w.u8(c.level)?;
        ivec(w, c.coord)?;
        match &c.packed {
            None => w.u8(0)?,
            Some(p) => {
                w.u8(1)?;
                write_bricks(w, p)?;
            }
        }
    }
    w.u32(r.remove.len() as u32)?;
    for s in &r.remove {
        w.u64(*s)?;
    }
    w.u32(r.create.len() as u32)?;
    for o in &r.create {
        w.u64(o.serial)?;
        write_object(w, &o.packed)?;
        write_state(w, &o.state)?;
    }
    w.u32(r.placements.len() as u32)?;
    for p in &r.placements {
        w.u64(p.serial)?;
        w.u8(p.record.is_some() as u8)?;
        if let Some(rec) = &p.record {
            write_record(w, rec)?;
        }
    }
    w.u32(r.foliage.len() as u32)?;
    for p in &r.foliage {
        w.u64(p.serial)?;
        w.u8(p.job.is_some() as u8)?;
        if let Some(j) = &p.job {
            crate::save::foliage::write_job(w, j)?;
        }
    }
    Ok(())
}

/// A placement record without its serial (written before it); the
/// pattern as its id, which recordings map through their table.
fn write_record<W: Write>(
    w: &mut Writer<W>,
    rec: &crate::place::PlacementRecord,
) -> std::io::Result<()> {
    w.u16(rec.pattern)?;
    i64vec(w, rec.anchor)?;
    w.u16(rec.yaw)?;
    for e in rec.extent {
        w.i32(e)?;
    }
    w.bytes(&rec.materials)?;
    w.u32(rec.seed)?;
    w.u8(rec.overlap.to_u8())?;
    w.u32(rec.pieces)
}

fn read_record<R: Read>(
    r: &mut Reader<R>,
    serial: u64,
) -> Result<crate::place::PlacementRecord, SaveError> {
    Ok(crate::place::PlacementRecord {
        serial,
        pattern: r.u16()?,
        anchor: read_i64vec(r)?,
        yaw: r.u16()?,
        extent: [r.i32()?, r.i32()?, r.i32()?],
        materials: r.array::<4>()?,
        seed: r.u32()?,
        overlap: read_overlap(r)?,
        pieces: r.u32()?,
    })
}

pub(super) fn read_overlap<R: Read>(r: &mut Reader<R>) -> Result<crate::place::Overlap, SaveError> {
    let v = r.u8()?;
    crate::place::Overlap::from_u8(v).ok_or_else(|| SaveError::Corrupt(format!("overlap mode {v}")))
}

pub(super) fn read_restore<R: Read>(r: &mut Reader<R>) -> Result<Restore, SaveError> {
    let mut out = Restore::default();
    for _ in 0..count(r)? {
        let level = r.u8()?;
        let chunk = read_ivec(r)?;
        let brick = r.u16()?;
        if brick >= 512 {
            return Err(SaveError::Corrupt(format!("brick index {brick}")));
        }
        let value = match r.u8()? {
            0 => BrickValue::Empty,
            1 => BrickValue::Uniform(r.u8()?),
            2 => {
                let mut b = Brick::EMPTY;
                r.0.read_exact(&mut b.voxels)?;
                b.rebuild_occupancy();
                BrickValue::Mixed(Box::new(b))
            }
            t => return Err(SaveError::Corrupt(format!("brick value {t}"))),
        };
        let structure = if flag(r, "structure page")? {
            Some(Box::new(r.array::<512>()?))
        } else {
            None
        };
        let n = r.u16()?;
        if n > 512 {
            return Err(SaveError::Corrupt(format!("{n} worn voxels in a brick")));
        }
        let mut wear = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let vi = r.u16()?;
            let (w, due, fade) = (r.u8()?, r.u64()?, r.u16()?);
            if vi >= 512 || w == 0 {
                return Err(SaveError::Corrupt(format!("worn voxel {vi}, wear {w}")));
            }
            wear.push(crate::destruct::WearEntry {
                voxel: glam::IVec3::new(vi as i32, 0, 0),
                wear: w,
                due,
                fade,
            });
        }
        out.bricks.push(BrickPatch {
            level,
            chunk,
            brick,
            value,
            structure,
            wear,
        });
    }
    for _ in 0..count(r)? {
        let level = r.u8()?;
        let coord = read_ivec(r)?;
        let packed = match r.u8()? {
            0 => None,
            _ => Some(read_bricks(r, "restored chunk")?),
        };
        out.chunks.push(ChunkPatch {
            level,
            coord,
            packed,
        });
    }
    for _ in 0..count(r)? {
        out.remove.push(r.u64()?);
    }
    for _ in 0..count(r)? {
        let o = ObjectRecord {
            serial: r.u64()?,
            packed: read_object(r, "restored object")?,
            state: read_state(r)?,
        };
        out.create.push(o);
    }
    for _ in 0..count(r)? {
        let serial = r.u64()?;
        let record = if flag(r, "placement patch")? {
            Some(read_record(r, serial)?)
        } else {
            None
        };
        out.placements
            .push(crate::place::PlacementPatch { serial, record });
    }
    for _ in 0..count(r)? {
        let serial = r.u64()?;
        let job = if flag(r, "foliage patch")? {
            Some(crate::save::foliage::read_job(r)?)
        } else {
            None
        };
        out.foliage
            .push(crate::foliage::FoliagePatch { serial, job });
    }
    Ok(out)
}
