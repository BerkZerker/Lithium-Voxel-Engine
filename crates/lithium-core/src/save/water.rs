//! The water's part of a save's simulation header (the core's bodies,
//! its fall streams, the objects in its water, its baked flows and its
//! columns): [`WaterRecord`].

use std::io::{Read, Write};

use glam::IVec3;

use super::sim::MAX_LIST;
use super::{Reader, SaveError, Writer};

/// The water's bookkeeping a save keeps: the water core's bodies, its
/// columns (the moving water), the water in its fall streams' delay
/// lines, its baked flows and the objects in its water.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WaterRecord {
    /// The next body id of the water core (water core).
    pub next_body: u32,
    /// The core's bodies, by id.
    pub bodies: Vec<BodyRecord>,
    /// The still water per chunk beyond its whole voxels, by chunk in
    /// key order (z, y, x): every finite body's volume as its pieces, and
    /// the pieces of water no body holds (still water per chunk, format
    /// 45).
    pub still: Vec<StillRecord>,
    /// Pending journal entries the core booked when it settled before
    /// the save (it skips them at its next tick).
    pub journal_seen: u32,
    /// The core's fall streams, in key order (water core, format 13).
    pub streams: Vec<StreamRecord>,
    /// Serials of the objects in the core's water at the save's
    /// tick, in order, each with the ticks since its box last held any
    /// (one entering water strikes it once).
    pub objects_in_water: Vec<(u64, u8)>,
    /// The core's columns: every tile (the baked flows' frozen ones
    /// too), the body links and the solver's counters (water core).
    pub columns: super::columns::ColumnRecord,
    /// The core's bodies woken at a voxel for the next tick's wake
    /// (body id, voxel), in order.
    pub woken: Vec<(u32, IVec3)>,
    /// The next bake id.
    pub next_bake: u32,
    /// Every baked flow, by id.
    pub bakes: Vec<super::bake::BakeRecord>,
    /// The water parked at the loaded window's edge, by chunk in key
    /// order.
    pub parked: Vec<ParkRecord>,
    /// The absorbed-water budget: fill units porous ground soaked up that
    /// a game has not spent.
    pub absorbed: i64,
}

/// Water parked at one chunk outside the loaded window: where it entered,
/// how much waits and the rate it pours back at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParkRecord {
    /// The level 0 chunk.
    pub chunk: IVec3,
    /// The voxel it entered at first.
    pub at: IVec3,
    /// Fill units waiting.
    pub fill: i64,
    /// Fill units it pours back per tick.
    pub rate: i64,
}

/// Write the park store.
fn write_parked<W: Write>(w: &mut Writer<W>, water: &WaterRecord) -> std::io::Result<()> {
    w.u32(water.parked.len() as u32)?;
    for p in &water.parked {
        for v in p.chunk.to_array().into_iter().chain(p.at.to_array()) {
            w.i32(v)?;
        }
        w.i64(p.fill)?;
        w.i64(p.rate)?;
    }
    Ok(())
}

/// Read the park store.
fn read_parked<R: Read>(r: &mut Reader<R>, water: &mut WaterRecord) -> Result<(), SaveError> {
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} parked waters")));
    }
    for _ in 0..n {
        let chunk = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let at = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let (fill, rate) = (r.i64()?, r.i64()?);
        water.parked.push(ParkRecord {
            chunk,
            at,
            fill,
            rate,
        });
    }
    Ok(())
}

/// One fall stream of the water core in a [`WaterRecord`]: its lip,
/// exit and the water in its delay line by absolute water step (its arc
/// is traced again from the world at load).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamRecord {
    /// The first voxel of its path.
    pub lip: IVec3,
    /// The direction it leaves in (0 +x, 1 -x, 2 +z, 3 -z, 4 down).
    pub dir: u8,
    /// Exit point, Q16 voxels.
    pub from: [i64; 3],
    /// Exit velocity, Q16 voxels per water step (y up).
    pub vel: [i64; 3],
    /// Open sub-rows it pours from.
    pub width: u32,
    /// Water steps since its last pour.
    pub idle: u32,
    /// The delay line: (water step it lands at, fill units, water steps
    /// of flight it was given when it lands short of the arc's end, 0
    /// when it flies the whole arc), in step order.
    pub ring: Vec<(u64, i64, u32)>,
}

/// One body of the water core in a [`WaterRecord`]: its water is in
/// the world's voxels and what they do not say of its volume is in the
/// record's still pieces ([`StillRecord`]), so the body keeps its id,
/// level and where to find its water again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodyRecord {
    /// Stable id.
    pub id: u32,
    /// The level, fill units above `y = 0` (one voxel of height is 1024).
    pub level: i64,
    /// A sea (infinite, fixed level).
    pub infinite: bool,
    /// A bed: kept while it holds no water.
    pub bed: bool,
    /// Voxels of its water to find it from, in key order.
    pub seeds: Vec<IVec3>,
}

/// The still water of one level 0 chunk beyond its whole voxels: per
/// piece a seed voxel of its water and its balance (its still volume
/// minus `FILL` per voxel, fill units), sorted by seed (y, z, x). A
/// chunk whose still water stands at whole voxels has none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StillRecord {
    /// The level 0 chunk.
    pub chunk: IVec3,
    /// (seed voxel, balance) per piece.
    pub pieces: Vec<(IVec3, i64)>,
}

/// Write the still water per chunk.
fn write_still<W: Write>(w: &mut Writer<W>, water: &WaterRecord) -> std::io::Result<()> {
    w.u32(water.still.len() as u32)?;
    for s in &water.still {
        for v in s.chunk.to_array() {
            w.i32(v)?;
        }
        w.u32(s.pieces.len() as u32)?;
        for (seed, balance) in &s.pieces {
            for v in seed.to_array() {
                w.i32(v)?;
            }
            w.i64(*balance)?;
        }
    }
    Ok(())
}

/// Read the still water per chunk.
fn read_still<R: Read>(r: &mut Reader<R>, water: &mut WaterRecord) -> Result<(), SaveError> {
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} still chunks")));
    }
    for _ in 0..n {
        let chunk = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let np = r.u32()? as usize;
        if np > MAX_LIST {
            return Err(SaveError::Corrupt(format!("{np} still pieces")));
        }
        let mut pieces = Vec::with_capacity(np.min(4096));
        for _ in 0..np {
            let seed = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
            pieces.push((seed, r.i64()?));
        }
        water.still.push(StillRecord { chunk, pieces });
    }
    Ok(())
}

pub(super) fn write_water<W: Write>(w: &mut Writer<W>, water: &WaterRecord) -> std::io::Result<()> {
    w.u32(water.next_body)?;
    w.u32(water.journal_seen)?;
    w.u32(water.bodies.len() as u32)?;
    for b in &water.bodies {
        w.u32(b.id)?;
        w.u64(b.level as u64)?;
        w.u8(b.infinite as u8 | (b.bed as u8) << 1)?;
        w.u32(b.seeds.len() as u32)?;
        for s in &b.seeds {
            for c in s.to_array() {
                w.u32(c as u32)?;
            }
        }
    }
    write_still(w, water)?;
    w.u32(water.streams.len() as u32)?;
    for s in &water.streams {
        for c in s.lip.to_array() {
            w.i32(c)?;
        }
        w.u8(s.dir)?;
        for c in s.from.iter().chain(&s.vel) {
            w.i64(*c)?;
        }
        w.u32(s.width)?;
        w.u32(s.idle)?;
        w.u32(s.ring.len() as u32)?;
        for &(due, fill, short) in &s.ring {
            w.u64(due)?;
            w.i64(fill)?;
            w.u32(short)?;
        }
    }
    w.u32(water.objects_in_water.len() as u32)?;
    for &(serial, out) in &water.objects_in_water {
        w.u64(serial)?;
        w.u8(out)?;
    }
    super::columns::write_columns(w, &water.columns)?;
    w.u32(water.woken.len() as u32)?;
    for &(id, v) in &water.woken {
        w.u32(id)?;
        for c in v.to_array() {
            w.i32(c)?;
        }
    }
    super::bake::write_bakes(w, water.next_bake, &water.bakes)?;
    write_parked(w, water)?;
    w.u64(water.absorbed as u64)
}

/// The water record [`write_water`] wrote.
pub(super) fn read_water<R: Read>(r: &mut Reader<R>) -> Result<WaterRecord, SaveError> {
    let mut water = WaterRecord {
        next_body: r.u32()?,
        journal_seen: r.u32()?,
        ..Default::default()
    };
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} water bodies")));
    }
    for _ in 0..n {
        let id = r.u32()?;
        let level = r.u64()? as i64;
        let flags = r.u8()?;
        if flags > 3 {
            return Err(SaveError::Corrupt(format!("body flags {flags}")));
        }
        let (infinite, bed) = (flags & 1 != 0, flags & 2 != 0);
        let ns = r.u32()? as usize;
        if ns > MAX_LIST {
            return Err(SaveError::Corrupt(format!("{ns} body seeds")));
        }
        let mut seeds = Vec::with_capacity(ns.min(4096));
        for _ in 0..ns {
            seeds.push(IVec3::new(
                r.u32()? as i32,
                r.u32()? as i32,
                r.u32()? as i32,
            ));
        }
        water.bodies.push(BodyRecord {
            id,
            level,
            infinite,
            bed,
            seeds,
        });
    }
    read_still(r, &mut water)?;
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} fall streams")));
    }
    for _ in 0..n {
        let lip = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let dir = r.u8()?;
        if dir > 4 {
            return Err(SaveError::Corrupt(format!("stream direction {dir}")));
        }
        let mut c = [0i64; 6];
        for v in &mut c {
            *v = r.i64()?;
        }
        let width = r.u32()?;
        let idle = r.u32()?;
        let nr = r.u32()? as usize;
        if nr > MAX_LIST {
            return Err(SaveError::Corrupt(format!("{nr} stream entries")));
        }
        let mut ring = Vec::with_capacity(nr.min(4096));
        for _ in 0..nr {
            ring.push((r.u64()?, r.i64()?, r.u32()?));
        }
        water.streams.push(StreamRecord {
            lip,
            dir,
            from: [c[0], c[1], c[2]],
            vel: [c[3], c[4], c[5]],
            width,
            idle,
            ring,
        });
    }
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} objects in water")));
    }
    for _ in 0..n {
        water.objects_in_water.push((r.u64()?, r.u8()?));
    }
    water.columns = super::columns::read_columns(r)?;
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} woken bodies")));
    }
    for _ in 0..n {
        let id = r.u32()?;
        water
            .woken
            .push((id, IVec3::new(r.i32()?, r.i32()?, r.i32()?)));
    }
    (water.next_bake, water.bakes) = super::bake::read_bakes(r)?;
    read_parked(r, &mut water)?;
    water.absorbed = r.u64()? as i64;
    Ok(water)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A record with a body, a stream in flight and an object in the
    /// water reads back as written.
    #[test]
    fn a_water_record_round_trips() {
        let rec = WaterRecord {
            next_body: 7,
            journal_seen: 3,
            bodies: vec![BodyRecord {
                id: 6,
                level: -5,
                infinite: false,
                bed: true,
                seeds: vec![IVec3::new(-1, 2, -3)],
            }],
            still: vec![StillRecord {
                chunk: IVec3::new(-1, 0, -1),
                pieces: vec![
                    (IVec3::new(-1, 2, -3), -(1 << 33)),
                    (IVec3::new(-4, 2, -3), 7),
                ],
            }],
            streams: vec![StreamRecord {
                lip: IVec3::new(-4, 9, 12),
                dir: 2,
                from: [-3 << 16, 9 << 16, 12 << 16],
                vel: [0, -1, 1 << 17],
                width: 3,
                idle: 0,
                ring: vec![(1_000_000_007, 512, 0), (1_000_000_009, -1, 7)],
            }],
            objects_in_water: vec![(2, 0), (1 << 40, 7)],
            woken: vec![(6, IVec3::new(1, -2, 3))],
            parked: vec![ParkRecord {
                chunk: IVec3::new(5, 0, -9),
                at: IVec3::new(330, 12, -570),
                fill: 1 << 33,
                rate: 4096,
            }],
            absorbed: 3 << 40,
            ..Default::default()
        };
        let mut bytes = Vec::new();
        write_water(&mut Writer(&mut bytes), &rec).expect("write");
        let back = read_water(&mut Reader(bytes.as_slice())).expect("read");
        assert_eq!(back, rec);
    }
}
