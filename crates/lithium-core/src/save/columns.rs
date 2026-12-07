//! The water core's columns in a save (water core): every column
//! tile's state over its window, the body links into them and the
//! solver's carried counters ([`ColumnRecord`]). A tile's geometry is
//! built again from the world at load, so the record keeps only what the
//! world does not say: the water, the fluxes and the clocks.

use std::io::{Read, Write};

use super::sim::MAX_LIST;
use super::{Reader, SaveError, Writer};

/// The water core's columns: moving water on floors and in caves,
/// saved as it was (a save does not snap it to bodies).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnRecord {
    /// Every tile in key order (z, x).
    pub tiles: Vec<ColumnTile>,
    /// The body links into them, in key order.
    pub links: Vec<ColumnLink>,
    /// Substeps of the last water step (the next step's first guess).
    pub substeps: u32,
    /// Ticks the snap has looked for groups to snap (it looks every few).
    pub look: u32,
    /// Wet spans quiet for the snap time after the last tick.
    pub ready: u32,
    /// Spans full to their ceiling after the last tick.
    pub full: u32,
    /// Where the last tick's water stood on or beside a body past the
    /// wake head: (body id, tile (z, x)), for the next tick's wake.
    pub wakes: Vec<(u32, (i32, i32))>,
}

/// One column tile in a [`ColumnRecord`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnTile {
    /// Its key, (tile z, tile x).
    pub key: (i32, i32),
    /// Part of a baked steady flow (water core).
    pub frozen: bool,
    /// Water steps it has held no water.
    pub dry: u32,
    /// The vertical window it is built over: bands `[y0, y1)` in order,
    /// disjoint.
    pub bands: Vec<(i32, i32)>,
    /// Its spans in cell and span order.
    pub spans: Vec<SpanRecord>,
    /// Its faces in order.
    pub links: Vec<FaceRecord>,
}

/// One face of a [`ColumnTile`] or a [`ColumnLink`]: its flow at the last
/// substep (with the open area beside the flux).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FaceRecord {
    /// Flux, fill units a substep.
    pub flux: i64,
    /// Flux below the fill unit, Q16.
    pub carry: i64,
    /// Open area the flux ran through (sub-rows times fill units): the
    /// next step's substep count reads the speed from it.
    pub area: i64,
    /// Open width (sub-columns) of that area.
    pub width: u32,
}

/// One span of a [`ColumnTile`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpanRecord {
    /// Fill units.
    pub volume: i64,
    /// Its level after the last step, fill units above `y = 0`.
    pub level: i64,
    /// Water steps it has been quiet.
    pub quiet: u32,
    /// Its level when the quiet time began.
    pub anchor: i64,
    /// Its inflow came from a body over the last water step.
    pub fed: bool,
}

/// One body link into a column tile in a [`ColumnRecord`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnLink {
    /// The body's id.
    pub body: u32,
    /// The span's tile (z, x).
    pub tile: (i32, i32),
    /// The span's cell in its tile.
    pub cell: u8,
    /// The span's index in its cell.
    pub span: u8,
    /// 0 a side link, 1 a link down.
    pub kind: u8,
    /// Its flow at the last substep.
    pub face: FaceRecord,
}

fn count<R: Read>(r: &mut Reader<R>, what: &str) -> Result<usize, SaveError> {
    let n = r.u32()? as usize;
    if n > MAX_LIST {
        return Err(SaveError::Corrupt(format!("{n} {what}")));
    }
    Ok(n)
}

pub(super) fn write_columns<W: Write>(w: &mut Writer<W>, c: &ColumnRecord) -> std::io::Result<()> {
    w.u32(c.substeps)?;
    w.u32(c.look)?;
    w.u32(c.ready)?;
    w.u32(c.full)?;
    w.u32(c.tiles.len() as u32)?;
    for t in &c.tiles {
        w.i32(t.key.0)?;
        w.i32(t.key.1)?;
        w.u8(t.frozen as u8)?;
        w.u32(t.dry)?;
        w.u32(t.bands.len() as u32)?;
        for &(y0, y1) in &t.bands {
            w.i32(y0)?;
            w.i32(y1)?;
        }
        w.u32(t.spans.len() as u32)?;
        for s in &t.spans {
            write_span(w, s)?;
        }
        w.u32(t.links.len() as u32)?;
        for f in &t.links {
            write_face(w, f)?;
        }
    }
    w.u32(c.links.len() as u32)?;
    for l in &c.links {
        w.u32(l.body)?;
        w.i32(l.tile.0)?;
        w.i32(l.tile.1)?;
        w.u8(l.cell)?;
        w.u8(l.span)?;
        w.u8(l.kind)?;
        write_face(w, &l.face)?;
    }
    w.u32(c.wakes.len() as u32)?;
    for &(body, (z, x)) in &c.wakes {
        w.u32(body)?;
        w.i32(z)?;
        w.i32(x)?;
    }
    Ok(())
}

fn write_span<W: Write>(w: &mut Writer<W>, s: &SpanRecord) -> std::io::Result<()> {
    w.i64(s.volume)?;
    w.i64(s.level)?;
    w.u32(s.quiet)?;
    w.i64(s.anchor)?;
    w.u8(s.fed as u8)
}

fn read_span<R: Read>(r: &mut Reader<R>) -> Result<SpanRecord, SaveError> {
    Ok(SpanRecord {
        volume: r.i64()?,
        level: r.i64()?,
        quiet: r.u32()?,
        anchor: r.i64()?,
        fed: r.u8()? != 0,
    })
}

fn write_face<W: Write>(w: &mut Writer<W>, f: &FaceRecord) -> std::io::Result<()> {
    w.i64(f.flux)?;
    w.i64(f.carry)?;
    w.i64(f.area)?;
    w.u32(f.width)
}

fn read_face<R: Read>(r: &mut Reader<R>) -> Result<FaceRecord, SaveError> {
    Ok(FaceRecord {
        flux: r.i64()?,
        carry: r.i64()?,
        area: r.i64()?,
        width: r.u32()?,
    })
}

pub(super) fn read_columns<R: Read>(r: &mut Reader<R>) -> Result<ColumnRecord, SaveError> {
    let mut c = ColumnRecord {
        substeps: r.u32()?,
        look: r.u32()?,
        ready: r.u32()?,
        full: r.u32()?,
        ..Default::default()
    };
    for _ in 0..count(r, "column tiles")? {
        let mut t = ColumnTile {
            key: (r.i32()?, r.i32()?),
            frozen: r.u8()? != 0,
            dry: r.u32()?,
            ..Default::default()
        };
        for _ in 0..count(r, "column bands")? {
            t.bands.push((r.i32()?, r.i32()?));
        }
        for _ in 0..count(r, "column spans")? {
            t.spans.push(read_span(r)?);
        }
        for _ in 0..count(r, "column faces")? {
            t.links.push(read_face(r)?);
        }
        c.tiles.push(t);
    }
    for _ in 0..count(r, "column body links")? {
        c.links.push(ColumnLink {
            body: r.u32()?,
            tile: (r.i32()?, r.i32()?),
            cell: r.u8()?,
            span: r.u8()?,
            kind: r.u8()?,
            face: read_face(r)?,
        });
    }
    for _ in 0..count(r, "column wakes")? {
        c.wakes.push((r.u32()?, (r.i32()?, r.i32()?)));
    }
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A column record reads back as written.
    #[test]
    fn columns_round_trip() {
        let c = ColumnRecord {
            tiles: vec![ColumnTile {
                key: (-1, 2),
                frozen: true,
                dry: 7,
                bands: vec![(-64, 128), (1024, 1096)],
                spans: vec![
                    SpanRecord {
                        volume: 5000,
                        level: 17 * 1024 + 3,
                        quiet: 3,
                        anchor: -7,
                        fed: true,
                    },
                    SpanRecord::default(),
                ],
                links: vec![FaceRecord {
                    flux: -12,
                    carry: 1 << 15,
                    area: 4096,
                    width: 4,
                }],
            }],
            links: vec![ColumnLink {
                body: 4,
                tile: (-1, 2),
                cell: 9,
                span: 1,
                kind: 1,
                face: FaceRecord {
                    flux: 77,
                    carry: -3,
                    area: 0,
                    width: 0,
                },
            }],
            substeps: 3,
            look: 41,
            ready: 2,
            full: 1,
            wakes: vec![(4, (-1, 2))],
        };
        let mut bytes = Vec::new();
        write_columns(&mut Writer(&mut bytes), &c).expect("write");
        let back = read_columns(&mut Reader(bytes.as_slice())).expect("read");
        assert_eq!(back, c);
    }
}
