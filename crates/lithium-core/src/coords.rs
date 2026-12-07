//! Conversions between world metres, level voxel coords and the
//! `(chunk, brick, voxel)` decomposition (§3). All integer splits use floor
//! semantics, so negative coordinates work.

use glam::{DVec3, IVec3, UVec3, Vec3};

use crate::consts::{BRICK_SHIFT, CHUNK_SHIFT, CHUNK_SIZE, VOXELS_PER_METER, WORLD_LIMIT_M};

/// Voxel edge length in metres at `lod`.
#[inline]
pub fn voxel_size_m(lod: u8) -> f32 {
    (1u32 << lod) as f32 / VOXELS_PER_METER as f32
}

/// Chunk edge length in metres at `lod`.
#[inline]
pub fn chunk_size_m(lod: u8) -> f32 {
    voxel_size_m(lod) * CHUNK_SIZE as f32
}

/// Voxels per metre at `lod` (the world -> voxel space scale).
#[inline]
pub fn voxels_per_m(lod: u8) -> f32 {
    VOXELS_PER_METER as f32 / (1u32 << lod) as f32
}

/// Continuous voxel-space position of world point `p` at `lod`.
#[inline]
pub fn world_to_voxel_f(p: Vec3, lod: u8) -> Vec3 {
    p * voxels_per_m(lod)
}

/// The level voxel containing world point `p` (floor).
#[inline]
pub fn world_to_voxel(p: Vec3, lod: u8) -> IVec3 {
    world_to_voxel_f(p, lod).floor().as_ivec3()
}

/// The level chunk containing world point `p`.
#[inline]
pub fn world_to_chunk(p: Vec3, lod: u8) -> IVec3 {
    voxel_to_chunk(world_to_voxel(p, lod))
}

/// The level voxel containing world point `p` (floor), from an `f64`
/// position: exact to the voxel anywhere inside [`WORLD_LIMIT_M`] (the
/// `f32` form is a voxel off from about 524 km).
#[inline]
pub fn world_to_voxel_d(p: DVec3, lod: u8) -> IVec3 {
    (p * voxels_per_m(lod) as f64).floor().as_ivec3()
}

/// The level chunk containing world point `p` (an `f64` position).
#[inline]
pub fn world_to_chunk_d(p: DVec3, lod: u8) -> IVec3 {
    voxel_to_chunk(world_to_voxel_d(p, lod))
}

/// Whether `p` lies within the world's edge, `|x|, |y|, |z| <=`
/// [`WORLD_LIMIT_M`].
#[inline]
pub fn inside_world(p: DVec3) -> bool {
    p.abs().max_element() <= WORLD_LIMIT_M
}

/// `p` clamped into the world's edge on every axis (a NaN component
/// becomes 0).
#[inline]
pub fn clamp_to_world(p: DVec3) -> DVec3 {
    let c = |x: f64| {
        if x.is_nan() {
            0.0
        } else {
            x.clamp(-WORLD_LIMIT_M, WORLD_LIMIT_M)
        }
    };
    DVec3::new(c(p.x), c(p.y), c(p.z))
}

/// The lattice that anchored `f32` frames snap to, in level 0 voxels:
/// 1,024 m, a whole number of chunks at every level (the coarsest chunk
/// of eight levels is 512 m), so an anchor converts exactly to chunks and
/// voxels at any level. Within 512 m of the world origin the anchor is
/// zero and an anchored value equals the world value.
pub const ANCHOR_LATTICE_VOXELS: i32 = 16 * 1024;
const _: () = assert!(ANCHOR_LATTICE_VOXELS % (64 << (crate::consts::MAX_LEVELS - 1)) == 0);

/// The [`ANCHOR_LATTICE_VOXELS`] lattice point nearest world point `p`
/// (a level 0 voxel).
#[inline]
pub fn lattice_anchor(p: DVec3) -> IVec3 {
    let lattice = ANCHOR_LATTICE_VOXELS as f64 / VOXELS_PER_METER as f64;
    (p / lattice).round().as_ivec3() * ANCHOR_LATTICE_VOXELS
}

/// The [`ANCHOR_LATTICE_VOXELS`] lattice point nearest level 0 voxel `v`
/// (zero within 512 m of the world origin), for frames anchored on whole
/// voxels (the water simulation's particles).
#[inline]
pub fn lattice_anchor_voxel(v: IVec3) -> IVec3 {
    let l = ANCHOR_LATTICE_VOXELS;
    (v + IVec3::splat(l / 2)).div_euclid(IVec3::splat(l)) * l
}

/// World point `p` in `f32` metres from level 0 voxel `anchor`.
#[inline]
pub fn offset_from(p: DVec3, anchor: IVec3) -> Vec3 {
    (p - anchor.as_dvec3() / VOXELS_PER_METER as f64).as_vec3()
}

/// World-space centre of voxel `v` at `lod`.
#[inline]
pub fn voxel_center_m(v: IVec3, lod: u8) -> Vec3 {
    (v.as_vec3() + 0.5) * voxel_size_m(lod)
}

/// Chunk containing voxel `v` (`v >> 6`, floor).
#[inline]
pub fn voxel_to_chunk(v: IVec3) -> IVec3 {
    v >> CHUNK_SHIFT as i32
}

/// Brick coordinate (`0..8` per axis) of voxel `v` inside its chunk.
#[inline]
pub fn voxel_brick_in_chunk(v: IVec3) -> UVec3 {
    ((v >> BRICK_SHIFT as i32) & 7).as_uvec3()
}

/// Voxel coordinate (`0..8` per axis) of voxel `v` inside its brick.
#[inline]
pub fn voxel_in_brick(v: IVec3) -> UVec3 {
    (v & 7).as_uvec3()
}

/// Split a level voxel coordinate into `(chunk, brick in chunk, voxel in brick)`.
#[inline]
pub fn split_voxel(v: IVec3) -> (IVec3, UVec3, UVec3) {
    (
        voxel_to_chunk(v),
        voxel_brick_in_chunk(v),
        voxel_in_brick(v),
    )
}

/// Inverse of [`split_voxel`].
#[inline]
pub fn join_voxel(chunk: IVec3, brick: UVec3, voxel: UVec3) -> IVec3 {
    (chunk << CHUNK_SHIFT as i32) + (brick.as_ivec3() << BRICK_SHIFT as i32) + voxel.as_ivec3()
}

/// First voxel of chunk `c`.
#[inline]
pub fn chunk_min_voxel(c: IVec3) -> IVec3 {
    c << CHUNK_SHIFT as i32
}

/// Convert a voxel coordinate from `from_lod` to the voxel containing it at
/// the coarser `to_lod` (floor). `to_lod >= from_lod`.
#[inline]
pub fn voxel_to_coarser(v: IVec3, from_lod: u8, to_lod: u8) -> IVec3 {
    debug_assert!(to_lod >= from_lod);
    v >> (to_lod - from_lod) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_semantics_for_negatives() {
        let (c, b, v) = split_voxel(IVec3::new(-1, 0, 64));
        assert_eq!(c, IVec3::new(-1, 0, 1));
        assert_eq!(b, UVec3::new(7, 0, 0));
        assert_eq!(v, UVec3::new(7, 0, 0));
        let (c, b, v) = split_voxel(IVec3::new(-64, -65, -9));
        assert_eq!(c, IVec3::new(-1, -2, -1));
        assert_eq!(b, UVec3::new(0, 7, 6));
        assert_eq!(v, UVec3::new(0, 7, 7));
        for x in -200..200 {
            let p = IVec3::new(x, -x * 3, x * 7 + 5);
            let (c, b, v) = split_voxel(p);
            assert_eq!(join_voxel(c, b, v), p);
        }
    }

    #[test]
    fn world_voxel_conversions() {
        assert_eq!(
            world_to_voxel(Vec3::new(-0.01, 0.0, 0.0624), 0),
            IVec3::new(-1, 0, 0)
        );
        assert_eq!(
            world_to_voxel(Vec3::new(-0.01, 0.0, 0.0626), 0),
            IVec3::new(-1, 0, 1)
        );
        assert_eq!(world_to_voxel(Vec3::splat(-0.6), 3), IVec3::splat(-2));
        assert_eq!(
            world_to_chunk(Vec3::new(-0.01, 3.99, 4.0), 0),
            IVec3::new(-1, 0, 1)
        );
        assert_eq!(voxel_size_m(2), 0.25);
        assert_eq!(chunk_size_m(1), 8.0);
        assert_eq!(voxel_center_m(IVec3::new(-1, 0, 0), 0).x, -0.03125);
        assert_eq!(
            voxel_to_coarser(IVec3::new(-1, 3, 4), 0, 1),
            IVec3::new(-1, 1, 2)
        );
    }

    /// The voxel lattice anchor is zero near the origin, a whole number
    /// of water blocks (cell sizes 2, 4 and 8), and the nearest lattice
    /// point to the voxel, also at the world's edge.
    #[test]
    fn voxel_lattice_anchor_is_zero_near_the_origin_and_whole_blocks() {
        let l = ANCHOR_LATTICE_VOXELS;
        assert_eq!(lattice_anchor_voxel(IVec3::splat(l / 2 - 1)), IVec3::ZERO);
        assert_eq!(lattice_anchor_voxel(IVec3::splat(-l / 2)), IVec3::ZERO);
        assert_eq!(lattice_anchor_voxel(IVec3::splat(l / 2)), IVec3::splat(l));
        let edge = (WORLD_LIMIT_M * VOXELS_PER_METER as f64) as i32;
        for v in [
            IVec3::new(edge, -edge, 3),
            IVec3::new(-edge, 1, edge),
            IVec3::splat(123_457),
        ] {
            let a = lattice_anchor_voxel(v);
            assert!((v - a).abs().max_element() <= l / 2, "{v} {a}");
            for cv in [2, 4, 8] {
                assert_eq!(a % (4 * cv), IVec3::ZERO);
            }
        }
    }

    /// Every key derived from a position at the world's edge (plus the
    /// farthest window reach) stays in `i32` and round-trips.
    #[test]
    fn keys_round_trip_at_the_world_limit() {
        use crate::consts::{MAX_LEVELS, WORLD_LIMIT_MARGIN_VOXELS};
        for s in [-1.0, 1.0] {
            let p = DVec3::splat(s * WORLD_LIMIT_M);
            assert!(inside_world(p));
            for lod in 0..MAX_LEVELS as u8 {
                let v = world_to_voxel_d(p, lod);
                let back = v.as_dvec3() / voxels_per_m(lod) as f64;
                let size = voxel_size_m(lod) as f64;
                assert!(back.cmple(p).all() && (p - back).max_element() < size);
                let reach = (WORLD_LIMIT_MARGIN_VOXELS >> lod) as i32;
                for far in [v + reach * s as i32, v - reach * s as i32] {
                    let (c, b, i) = split_voxel(far);
                    assert_eq!(join_voxel(c, b, i), far);
                    assert_eq!(chunk_min_voxel(c) >> CHUNK_SHIFT as i32, c);
                    let lvl0 = far.as_i64vec3() << lod as i64;
                    assert!(lvl0.abs().max_element() < i32::MAX as i64);
                }
            }
        }
        let past = DVec3::new(2.0e8, -1.0, f64::NAN);
        assert!(!inside_world(past));
        assert_eq!(clamp_to_world(past), DVec3::new(WORLD_LIMIT_M, -1.0, 0.0));
    }
}
