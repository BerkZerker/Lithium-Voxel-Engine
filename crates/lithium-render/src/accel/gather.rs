//! The primitives of one chunk's bottom-level acceleration structure
//! (traversal.md §10b).

use lithium_core::coords::chunk_size_m;
use lithium_core::raycast::bounds::{BrickBox, pack_brick_box};
use lithium_core::world::BrickPool;
use lithium_core::{BrickRefKind, ChunkData};

/// One AABB primitive in chunk-local metres, in wgpu's AABB layout (min
/// x, y, z, then max x, y, z; `wgpu::AABB_GEOMETRY_MIN_STRIDE` bytes).
pub(super) type Aabb = [f32; 6];

/// The packed tight box ([`pack_brick_box`]) of pool brick `pi`'s solid
/// voxels.
pub(super) fn brick_box(pool: &BrickPool, pi: u32) -> u32 {
    pack_brick_box(BrickBox::of_mask(&pool.get(pi).occupancy))
}

/// Append the primitives of a pool chunk of level `lod`: one AABB per
/// non-empty brick, in brick index order, to `aabbs`, the brick index
/// (`x + y*8 + z*64`) of each to `bricks`, and `(pool slot, packed box)`
/// of each pool brick to `boxes`. Returns how many primitives were
/// appended.
///
/// A pool brick's AABB is clamped to its solid voxels (yielding ~1.5
/// rather than several candidates per ray, about a third of the lighting
/// pass); a uniform brick's is its whole cell. A
/// brick whose voxels change in place keeps its slot, so the structures
/// watch the dirty bricks and rebuild a chunk when one of its boxes
/// changed ([`super::Accel::update`]).
pub(super) fn chunk_prims(
    data: &ChunkData,
    lod: u8,
    pool: &BrickPool,
    aabbs: &mut Vec<Aabb>,
    bricks: &mut Vec<u32>,
    boxes: &mut Vec<(u32, u32)>,
) -> u32 {
    let brick_m = chunk_size_m(lod) / 8.0;
    let voxel_m = brick_m / 8.0;
    let mut n = 0;
    for bi in 0..512usize {
        if !data.is_occupied(bi) {
            continue;
        }
        let (lo, hi) = match data.bricks[bi].kind() {
            BrickRefKind::Empty => continue,
            BrickRefKind::Uniform(_) => ([0.0; 3], [brick_m; 3]),
            BrickRefKind::Pool(pi) => {
                let packed = brick_box(pool, pi);
                boxes.push((pi, packed));
                let b = BrickBox::of_mask(&pool.get(pi).occupancy);
                (
                    b.lo.as_vec3().to_array().map(|v| v * voxel_m),
                    (b.hi + 1).as_vec3().to_array().map(|v| v * voxel_m),
                )
            }
        };
        let cell = [bi & 7, (bi >> 3) & 7, bi >> 6].map(|c| c as f32 * brick_m);
        aabbs.push([
            cell[0] + lo[0],
            cell[1] + lo[1],
            cell[2] + lo[2],
            cell[0] + hi[0],
            cell[1] + hi[1],
            cell[2] + hi[2],
        ]);
        bricks.push(bi as u32);
        n += 1;
    }
    n
}

/// The single AABB of a whole chunk of level `lod` (uniform and unloaded
/// chunks, chunk-local metres).
pub(super) fn chunk_box(lod: u8) -> Aabb {
    let m = chunk_size_m(lod);
    [0.0, 0.0, 0.0, m, m, m]
}

#[cfg(test)]
mod tests {
    use lithium_core::{Brick, BrickRef, ChunkData, WorldConfig};

    use super::*;

    #[test]
    fn one_aabb_per_non_empty_brick_clamped_to_its_voxels() {
        let mut w = lithium_core::testutil::world(WorldConfig::default());
        let mut b = Brick::EMPTY;
        b.set(1, 2, 3, 4);
        b.set(2, 2, 5, 4);
        let pi = w.bricks.alloc_with(b).expect("pool has room");
        let mut c = ChunkData::EMPTY;
        c.set_brick(3 + 2 * 8 + 64, BrickRef::pool(pi));
        c.set_brick(0, BrickRef::uniform(5));
        let (mut aabbs, mut bricks, mut boxes) = (Vec::new(), Vec::new(), Vec::new());
        assert_eq!(
            chunk_prims(&c, 0, &w.bricks, &mut aabbs, &mut bricks, &mut boxes),
            2
        );
        assert_eq!(bricks, vec![0, 3 + 2 * 8 + 64]);
        // Level 0: 16 voxels per metre, a brick is 0.5 m.
        assert_eq!(aabbs[0], [0.0, 0.0, 0.0, 0.5, 0.5, 0.5]);
        let v = 1.0 / 16.0;
        assert_eq!(
            aabbs[1],
            [
                1.5 + v,
                1.0 + 2.0 * v,
                0.5 + 3.0 * v,
                1.5 + 3.0 * v,
                1.0 + 3.0 * v,
                0.5 + 6.0 * v
            ]
        );
        assert_eq!(boxes, vec![(pi, brick_box(&w.bricks, pi))]);
        assert_eq!(chunk_box(2), [0.0, 0.0, 0.0, 16.0, 16.0, 16.0]);
    }
}
