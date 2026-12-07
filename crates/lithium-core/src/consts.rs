//! Engine-wide constants and the linear index convention (ARCHITECTURE §3).
//!
//! Every constant here is mirrored in `common.wgsl`; change both
//! together.

use glam::UVec3;

/// LOD 0 voxels per metre: a level 0 voxel edge is 1/16 m (6.25 cm).
pub const VOXELS_PER_METER: u32 = 16;
/// Voxels per brick edge.
pub const BRICK_SIZE: u32 = 8;
/// `log2(BRICK_SIZE)`, used for floor shifts from voxel to brick coords.
pub const BRICK_SHIFT: u32 = 3;
/// Voxels in one brick (`BRICK_SIZE^3`).
pub const BRICK_VOXELS: usize = 512;
/// Bricks per chunk edge.
pub const CHUNK_BRICKS: u32 = 8;
/// Bricks in one chunk (`CHUNK_BRICKS^3`).
pub const CHUNK_BRICK_COUNT: usize = 512;
/// Voxels per chunk edge (`BRICK_SIZE * CHUNK_BRICKS`).
pub const CHUNK_SIZE: u32 = 64;
/// `log2(CHUNK_SIZE)`, used for floor shifts from voxel to chunk coords.
pub const CHUNK_SHIFT: u32 = 6;
/// Voxels in one chunk (`CHUNK_SIZE^3`).
pub const CHUNK_VOXELS: usize = 64 * 64 * 64;
/// Maximum number of clipmap levels the tracer supports. Eight is also
/// the ceiling of the per-level bit fields: the ray-query instance mask
/// (8 bits, one per level) and the 3-bit level of the ray-query instance
/// data and of the streaming priority key.
pub const MAX_LEVELS: usize = 8;

/// The world's edge in metres on every axis: positions are kept within
/// `±WORLD_LIMIT_M` so that level 0 voxel, chunk and `chunk << 6`
/// arithmetic stays inside `i32` at every level, including the farthest
/// window corner a level can have ([`WORLD_LIMIT_MARGIN_VOXELS`]). The
/// camera, flying, walking, loads and replays clamp to it with a logged
/// message, `--camera` refuses a point outside it and commands past it
/// are refused (`CommandError::OutsideWorld`), so nothing saturates
/// silently. CPU only: the GPU sees camera-relative positions and window
/// origins that stay in range by construction (not mirrored in
/// `common.wgsl`).
pub const WORLD_LIMIT_M: f64 = 134_000_000.0;

/// Level 0 voxels a window may reach beyond the camera at the coarsest
/// level, expressed in level 0 voxels: a window axis is at most
/// `MAX_CHUNK_STEPS` (96) chunks (`WorldConfig::validate`), a chunk is 64
/// voxels and the coarsest of [`MAX_LEVELS`] levels has voxels
/// `2^(MAX_LEVELS - 1)` level 0 voxels wide.
pub const WORLD_LIMIT_MARGIN_VOXELS: i64 = 96 * 64 * (1 << (MAX_LEVELS - 1));

const _: () = assert!(
    (WORLD_LIMIT_M as i64) * VOXELS_PER_METER as i64 + 2 * WORLD_LIMIT_MARGIN_VOXELS
        < i32::MAX as i64
);

/// Linear index of a cell inside an 8^3 grid (a brick's voxels or a chunk's
/// bricks): `x + y*8 + z*64`, x fastest. Shared with the GPU and occupancy
/// masks, so it must never change.
#[inline]
pub const fn brick_index(x: u32, y: u32, z: u32) -> usize {
    debug_assert!(x < 8 && y < 8 && z < 8);
    (x + y * 8 + z * 64) as usize
}

/// [`brick_index`] for a `UVec3`.
#[inline]
pub const fn brick_index_v(p: UVec3) -> usize {
    brick_index(p.x, p.y, p.z)
}

/// Inverse of [`brick_index`]: the 8^3 cell coordinate of a linear index.
#[inline]
pub const fn brick_coord(index: usize) -> UVec3 {
    debug_assert!(index < 512);
    let i = index as u32;
    UVec3::new(i & 7, (i >> 3) & 7, i >> 6)
}

/// Linear index of a voxel inside a 64^3 chunk scratch buffer:
/// `x + y*64 + z*4096` (same x-fastest convention, wider stride).
#[inline]
pub const fn chunk_voxel_index(x: u32, y: u32, z: u32) -> usize {
    debug_assert!(x < 64 && y < 64 && z < 64);
    (x + y * 64 + z * 4096) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_roundtrip() {
        for i in 0..512 {
            assert_eq!(brick_index_v(brick_coord(i)), i);
        }
        assert_eq!(brick_index(1, 2, 3), 1 + 16 + 192);
        assert_eq!(CHUNK_SIZE, BRICK_SIZE * CHUNK_BRICKS);
        assert_eq!(1 << CHUNK_SHIFT, CHUNK_SIZE);
        assert_eq!(1 << BRICK_SHIFT, BRICK_SIZE);
    }
}
