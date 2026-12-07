//! Objects larger than one chunk (ARCHITECTURE §4.8): an object's voxels
//! are a grid of up to [`MAX_OBJECT_CHUNKS`]³ chunks (16 m). The chunk at
//! offset zero is the object's own table ([`super::VoxelObject::chunk`],
//! [`PackedChunk::data`]); the others are its parts
//! ([`super::VoxelObject::parts`], [`PackedChunk::parts`]), only where
//! they hold a voxel. Object voxel `v` lies in chunk `v >> 6` at `v &
//! 63`, so an object of one chunk is exactly what it was before.
//!
//! Every user of an object's voxels reads them through
//! [`packed_voxel`] or [`crate::World::object_voxel`]: physics, stamping,
//! cuts, the structure pages. The tracers walk each chunk as its own
//! grid (the GPU list holds one entry per chunk, posed by the object's
//! transform moved by the chunk's offset), so no shader changed.

use glam::IVec3;

use super::{MAX_OBJECT_CHUNKS, MAX_OBJECT_VOXELS, OBJECT_GRID};
use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::consts::{CHUNK_BRICK_COUNT, brick_coord, brick_index_v};
use crate::packed::PackedChunk;
use crate::refs::{BrickRef, BrickRefKind};

/// Structure page keys of an object: chunk index times 512 plus the
/// brick index in the chunk (below 32,768, a `u16`).
pub const OBJECT_BRICK_KEYS: usize =
    CHUNK_BRICK_COUNT * (MAX_OBJECT_CHUNKS * MAX_OBJECT_CHUNKS * MAX_OBJECT_CHUNKS) as usize;

/// Index of chunk offset `c` in the object grid (`x + y*4 + z*16`).
#[inline]
pub fn chunk_index(c: IVec3) -> usize {
    (c.x + MAX_OBJECT_CHUNKS * (c.y + MAX_OBJECT_CHUNKS * c.z)) as usize
}

/// Whether object voxel `v` lies in the largest object grid.
#[inline]
pub fn in_grid(v: IVec3) -> bool {
    v.cmpge(IVec3::ZERO).all() && v.cmplt(IVec3::splat(MAX_OBJECT_VOXELS)).all()
}

/// The structure page key of object voxel `v` (`None` outside the
/// grid): for an object of one chunk, its brick index as before.
#[inline]
pub fn object_brick_key(v: IVec3) -> Option<u16> {
    if !in_grid(v) {
        return None;
    }
    let local = brick_index_v(((v & (OBJECT_GRID - 1)) >> 3i32).as_uvec3());
    Some((chunk_index(v >> 6i32) * CHUNK_BRICK_COUNT + local) as u16)
}

/// Object voxel of the first voxel of the brick with page key `key`.
#[inline]
pub fn key_origin(key: u16) -> IVec3 {
    let (chunk, brick) = (
        key as i32 / CHUNK_BRICK_COUNT as i32,
        key as usize % CHUNK_BRICK_COUNT,
    );
    let n = MAX_OBJECT_CHUNKS;
    let c = IVec3::new(chunk % n, (chunk / n) % n, chunk / (n * n));
    c * OBJECT_GRID + (brick_coord(brick) * 8).as_ivec3()
}

/// The chunks of `packed`: (offset, table, mixed bricks), offset zero
/// first.
pub fn packed_chunks(packed: &PackedChunk) -> impl Iterator<Item = (IVec3, &ChunkData, &[Brick])> {
    std::iter::once((IVec3::ZERO, &packed.data, packed.mixed.as_slice())).chain(
        packed
            .parts
            .iter()
            .map(|p| (p.offset, &p.data, p.mixed.as_slice())),
    )
}

/// Material of object voxel `v` of `packed` (air outside its chunks).
pub fn packed_voxel(packed: &PackedChunk, v: IVec3) -> u8 {
    if !in_grid(v) {
        return 0;
    }
    let c = v >> 6i32;
    let (data, mixed) = if c == IVec3::ZERO {
        (&packed.data, packed.mixed.as_slice())
    } else {
        match packed.parts.iter().find(|p| p.offset == c) {
            Some(p) => (&p.data, p.mixed.as_slice()),
            None => return 0,
        }
    };
    let l = v & (OBJECT_GRID - 1);
    match data.bricks[brick_index_v((l >> 3i32).as_uvec3())].kind() {
        BrickRefKind::Empty => 0,
        BrickRefKind::Uniform(m) => m,
        BrickRefKind::Pool(i) => {
            let l = (l & 7).as_uvec3();
            mixed[i as usize].get(l.x, l.y, l.z)
        }
    }
}

/// Store `b` as brick `bi` of a table: empty, uniform or a new mixed
/// brick.
pub(crate) fn push_brick_to(data: &mut ChunkData, mixed: &mut Vec<Brick>, bi: usize, b: &Brick) {
    let r = if b.is_empty() {
        BrickRef::EMPTY
    } else if let Some(m) = b.is_uniform() {
        BrickRef::uniform(m)
    } else {
        mixed.push(*b);
        BrickRef::pool(mixed.len() as u32 - 1)
    };
    data.set_brick(bi, r);
}
