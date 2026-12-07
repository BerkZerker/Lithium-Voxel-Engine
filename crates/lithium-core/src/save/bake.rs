//! The water core's frozen still water in a save (water core): every
//! bake's tiles and bodies ([`BakeRecord`]; the frozen tiles are in the
//! columns' record, `columns.rs`).

use std::io::{Read, Write};

use super::sim::MAX_LIST;
use super::{Reader, SaveError, Writer};

/// One frozen group of still water of the water core in a save.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BakeRecord {
    /// Stable id.
    pub id: u32,
    /// The water step it froze at.
    pub since: u64,
    /// Its column tiles (z, x), in key order.
    pub tiles: Vec<(i32, i32)>,
    /// Its bodies (id, frozen volume), in id order.
    pub bodies: Vec<(u32, i64)>,
}

fn count<R: Read>(r: &mut Reader<R>, what: &str) -> Result<usize, SaveError> {
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} {what}")));
    }
    Ok(n)
}

pub(super) fn write_bakes<W: Write>(
    w: &mut Writer<W>,
    next_bake: u32,
    bakes: &[BakeRecord],
) -> std::io::Result<()> {
    w.u32(next_bake)?;
    w.u32(bakes.len() as u32)?;
    for b in bakes {
        w.u32(b.id)?;
        w.u64(b.since)?;
        w.u32(b.tiles.len() as u32)?;
        for &(z, x) in &b.tiles {
            w.i32(z)?;
            w.i32(x)?;
        }
        w.u32(b.bodies.len() as u32)?;
        for &(id, vol) in &b.bodies {
            w.u32(id)?;
            w.i64(vol)?;
        }
    }
    Ok(())
}

pub(super) fn read_bakes<R: Read>(r: &mut Reader<R>) -> Result<(u32, Vec<BakeRecord>), SaveError> {
    let next = r.u32()?;
    let mut bakes = Vec::new();
    for _ in 0..count(r, "baked flows")? {
        let mut b = BakeRecord {
            id: r.u32()?,
            since: r.u64()?,
            ..Default::default()
        };
        for _ in 0..count(r, "baked tiles")? {
            b.tiles.push((r.i32()?, r.i32()?));
        }
        for _ in 0..count(r, "baked bodies")? {
            b.bodies.push((r.u32()?, r.i64()?));
        }
        bakes.push(b);
    }
    Ok((next, bakes))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bake reads back as written.
    #[test]
    fn baked_still_water_round_trips() {
        let bakes = vec![BakeRecord {
            id: 2,
            since: 1 << 40,
            tiles: vec![(-1, 2)],
            bodies: vec![(4, 1 << 33)],
        }];
        let mut bytes = Vec::new();
        write_bakes(&mut Writer(&mut bytes), 3, &bakes).expect("write");
        let back = read_bakes(&mut Reader(bytes.as_slice())).expect("read");
        assert_eq!(back, (3, bakes));
    }
}
