//! The structure pages of a level 0 chunk record
//! (`crate::attr::StructureLayer`): `u16 n`, then per page `u16 brick
//! index` (ascending) and its 512 bytes.

use std::io::{Read, Write};

use super::{Reader, SaveError, Writer};
use crate::attr::StructurePage;
use crate::consts::{BRICK_VOXELS, CHUNK_BRICK_COUNT};
use crate::packed::PackedChunk;

/// Write `pages` (in brick index order, as `PackedChunk::structure`
/// keeps them).
pub(crate) fn write_structure<W: Write>(
    w: &mut Writer<W>,
    pages: &[StructurePage],
) -> std::io::Result<()> {
    w.u16(pages.len() as u16)?;
    for p in pages {
        w.u16(p.brick)?;
        w.bytes(&p.bytes[..])?;
    }
    Ok(())
}

/// Read an object's pages (keys across its chunks,
/// [`crate::object::object_brick_key`]) and check them: keys ascending
/// and in range, no all-zero page, no byte on an air voxel of `p`.
pub(crate) fn read_object_structure<R: Read>(
    r: &mut Reader<R>,
    p: &PackedChunk,
    what: &str,
) -> Result<Vec<StructurePage>, SaveError> {
    use crate::object::grid::{OBJECT_BRICK_KEYS, key_origin};
    let n = r.u16()? as usize;
    if n > OBJECT_BRICK_KEYS {
        return Err(SaveError::Corrupt(format!(
            "{what} claims {n} structure pages"
        )));
    }
    let mut out: Vec<StructurePage> = Vec::with_capacity(n);
    for _ in 0..n {
        let brick = r.u16()?;
        let bytes = Box::new(r.array::<BRICK_VOXELS>()?);
        if brick as usize >= OBJECT_BRICK_KEYS || out.last().is_some_and(|q| q.brick >= brick) {
            return Err(SaveError::Corrupt(format!(
                "{what}: structure page of brick {brick} out of order"
            )));
        }
        if bytes.iter().all(|&b| b == 0) {
            return Err(SaveError::Corrupt(format!(
                "{what}: empty structure page {brick}"
            )));
        }
        let base = key_origin(brick);
        let on_air = bytes.iter().enumerate().any(|(i, &b)| {
            b != 0
                && crate::object::packed_voxel(p, base + crate::consts::brick_coord(i).as_ivec3())
                    == 0
        });
        if on_air {
            return Err(SaveError::Corrupt(format!(
                "{what}: structure byte on air in brick {brick}"
            )));
        }
        out.push(StructurePage { brick, bytes });
    }
    Ok(out)
}

/// The structure pages [`write_structure`] wrote for a level 0 record,
/// checked against what the chunk's delta alone says (a byte on a voxel
/// the delta leaves to the generator is not checked: that needs the
/// generator's chunk).
pub(crate) fn read_structure<R: Read>(
    r: &mut Reader<R>,
    d: &crate::edited::ChunkDelta,
    what: &str,
) -> Result<Vec<StructurePage>, SaveError> {
    read_structure_with(r, what, |brick, bytes| {
        bytes
            .iter()
            .enumerate()
            .any(|(v, &b)| b != 0 && d.known_material(brick, v) == Some(0))
    })
}

/// Structure pages, checked for order and emptiness; `on_air(brick,
/// page)` says whether a page puts a byte on an air voxel.
fn read_structure_with<R: Read>(
    r: &mut Reader<R>,
    what: &str,
    on_air: impl Fn(usize, &[u8; BRICK_VOXELS]) -> bool,
) -> Result<Vec<StructurePage>, SaveError> {
    let n = r.u16()? as usize;
    if n > CHUNK_BRICK_COUNT {
        return Err(SaveError::Corrupt(format!(
            "{what} claims {n} structure pages"
        )));
    }
    let mut out: Vec<StructurePage> = Vec::with_capacity(n);
    for _ in 0..n {
        let brick = r.u16()?;
        let bytes = Box::new(r.array::<BRICK_VOXELS>()?);
        if brick as usize >= CHUNK_BRICK_COUNT || out.last().is_some_and(|q| q.brick >= brick) {
            return Err(SaveError::Corrupt(format!(
                "{what}: structure page of brick {brick} out of order"
            )));
        }
        if bytes.iter().all(|&b| b == 0) {
            return Err(SaveError::Corrupt(format!(
                "{what}: empty structure page {brick}"
            )));
        }
        if on_air(brick as usize, &bytes) {
            return Err(SaveError::Corrupt(format!(
                "{what}: structure byte on air in brick {brick}"
            )));
        }
        out.push(StructurePage { brick, bytes });
    }
    Ok(out)
}
