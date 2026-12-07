//! The level 0 chunk records of a save: each edited level 0 chunk as its
//! [`ChunkDelta`] against the generator's chunk (or against air, from a
//! world without a chunk base), with the restored chunk's content hash,
//! kind and mixed brick count, so loading needs no generation:
//!
//! ```text
//! coord        3 x i32
//! base         u8: 0 the generator's chunk, 1 air
//! touched      8 x u64, bit x + y*8 + z*64 per brick that differs
//! per touched brick, ascending: u8 form; 0 empty; 1 uniform: u8
//!              material; 2 sparse: 8 x u64 mask of the voxels that differ
//!              from the base brick, then one material per set bit in
//!              voxel order; 3 full: 512 materials
//! hash         u64 `state_hash::packed_hash` of the restored chunk
//! kind         u8 (0 empty, 1 uniform, 2 mixed), u8 material (uniform)
//! mixed        u16 mixed bricks of the restored chunk
//! ```
//!
//! The structure pages follow, as in every level 0 record.

use std::io::{Read, Write};

use glam::IVec3;

use super::{Reader, SaveError, Writer};
use crate::consts::{BRICK_VOXELS, CHUNK_BRICK_COUNT};
use crate::edited::{ChunkDelta, DeltaBase, DeltaBrick};
use crate::packed::ChunkKind;

/// Smallest level 0 record: coordinate, base, touched mask, hash, kind,
/// mixed count and structure page count.
pub(crate) const MIN_DELTA_RECORD_BYTES: u64 = 12 + 1 + 64 + 8 + 2 + 2 + 2;

/// Write chunk `coord`'s delta record (without the built mask and
/// structure pages). Returns the bricks it wrote voxels for (sparse and
/// full).
pub(crate) fn write_delta<W: Write>(
    w: &mut Writer<W>,
    coord: IVec3,
    d: &ChunkDelta,
) -> std::io::Result<usize> {
    for c in coord.to_array() {
        w.i32(c)?;
    }
    w.u8(match d.base() {
        DeltaBase::Generated => 0,
        DeltaBase::Air => 1,
    })?;
    for m in d.touched() {
        w.u64(m)?;
    }
    let mut bricks = 0;
    for &b in d.bricks() {
        match b {
            DeltaBrick::Empty => w.u8(0)?,
            DeltaBrick::Uniform(m) => {
                w.u8(1)?;
                w.u8(m)?;
            }
            DeltaBrick::Sparse(_) | DeltaBrick::Full(_) => {
                w.u8(if matches!(b, DeltaBrick::Sparse(_)) {
                    2
                } else {
                    3
                })?;
                w.bytes(d.entry_bytes(b))?;
                bricks += 1;
            }
        }
    }
    w.u64(d.content_hash())?;
    let (kind, m) = match d.kind() {
        ChunkKind::Empty => (0, 0),
        ChunkKind::Uniform(m) => (1, m),
        ChunkKind::Mixed => (2, 0),
    };
    w.u8(kind)?;
    w.u8(m)?;
    w.u16(d.mixed_count() as u16)?;
    Ok(bricks)
}

/// Read a record [`write_delta`] wrote, checked. Returns the coordinate,
/// the delta and the bricks it holds voxels for.
pub(crate) fn read_delta<R: Read>(
    r: &mut Reader<R>,
) -> Result<(IVec3, ChunkDelta, usize), SaveError> {
    let coord = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
    let what = format!("chunk {coord}");
    let corrupt = |m: String| SaveError::Corrupt(format!("{what}: {m}"));
    let base = match r.u8()? {
        0 => DeltaBase::Generated,
        1 => DeltaBase::Air,
        b => return Err(corrupt(format!("delta base {b}"))),
    };
    let mut touched = [0u64; 8];
    for m in &mut touched {
        *m = r.u64()?;
    }
    let n: usize = touched.iter().map(|w| w.count_ones() as usize).sum();
    let mut bricks = Vec::with_capacity(n);
    let mut payload = Vec::new();
    let mut voxel_bricks = 0;
    for _ in 0..n {
        let at = payload.len() as u32;
        let b = match r.u8()? {
            0 => DeltaBrick::Empty,
            1 => match r.u8()? {
                0 => return Err(corrupt("uniform brick of air".into())),
                m => DeltaBrick::Uniform(m),
            },
            2 => {
                let mask = r.array::<64>()?;
                let k: usize = mask.iter().map(|b| b.count_ones() as usize).sum();
                if k == 0 {
                    return Err(corrupt("sparse brick without voxels".into()));
                }
                payload.extend_from_slice(&mask);
                let start = payload.len();
                payload.resize(start + k, 0);
                r.0.read_exact(&mut payload[start..])?;
                DeltaBrick::Sparse(at)
            }
            3 => {
                let voxels = r.array::<BRICK_VOXELS>()?;
                if voxels.iter().all(|&m| m == 0) {
                    return Err(corrupt("mixed brick of air".into()));
                }
                payload.extend_from_slice(&voxels);
                DeltaBrick::Full(at)
            }
            f => return Err(corrupt(format!("brick form {f}"))),
        };
        voxel_bricks += usize::from(matches!(b, DeltaBrick::Sparse(_) | DeltaBrick::Full(_)));
        bricks.push(b);
    }
    let hash = r.u64()?;
    let kind = match (r.u8()?, r.u8()?) {
        (0, _) => ChunkKind::Empty,
        (1, m) if m != 0 => ChunkKind::Uniform(m),
        (2, _) => ChunkKind::Mixed,
        (k, m) => return Err(corrupt(format!("chunk kind {k} ({m})"))),
    };
    let mixed = r.u16()?;
    if mixed as usize > CHUNK_BRICK_COUNT {
        return Err(corrupt(format!("{mixed} mixed bricks")));
    }
    let d = ChunkDelta::from_saved(base, touched, bricks, payload, hash, kind, mixed.into())
        .map_err(corrupt)?;
    Ok((coord, d, voxel_bricks))
}
