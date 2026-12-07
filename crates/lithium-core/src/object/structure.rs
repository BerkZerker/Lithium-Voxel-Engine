//! Objects' structure pages: the structure bytes
//! (`crate::attr::StructureLayer`: grain, piece colour, built) of an
//! object's voxels, carried from the world into the object by cuts and
//! debris and back by stamps.
//!
//! An object keeps its pages in [`super::VoxelObject::structure`], keyed
//! by object brick key ([`super::object_brick_key`]: the brick index `x +
//! y*8 + z*64` in its chunk, plus 512 per chunk of a larger object), in
//! key order, a page only where a byte is non-zero and no byte on an air
//! voxel. Kept on the CPU record, not in the pools: nothing renders the
//! bytes, so the object's chunk table, bricks and GPU mirror are exactly
//! what they were before. Packing an object puts them in
//! [`PackedChunk::structure`], so parking, saves and undo records carry
//! them with the voxels.
//!
//! A stamp turns the grain with the object: [`grain_turn_table`] maps each
//! of the 13 axes to the axis nearest its image under the stamp rotation,
//! in integer arithmetic after one scalar quantisation of the rotation.

use glam::{I64Vec3, IVec3, Quat};

use super::grid::{OBJECT_BRICK_KEYS, key_origin, object_brick_key};
use super::packed_voxel;
use crate::attr::{StructureByte, StructurePage};
use crate::consts::{BRICK_VOXELS, brick_coord, brick_index_v};
use crate::destruct::grain::AXES;
use crate::packed::PackedChunk;
use crate::world::World;

/// Fixed-point scale of the quantised rotation matrix (2^20).
const TURN_ONE: f64 = (1u64 << 20) as f64;

/// The byte of object voxel `v` in `pages` (0 outside the grid or where
/// there is no page).
pub(crate) fn page_byte(pages: &[StructurePage], v: IVec3) -> u8 {
    let Some(b) = object_brick_key(v) else {
        return 0;
    };
    pages
        .binary_search_by_key(&b, |p| p.brick)
        .map_or(0, |j| pages[j].bytes[brick_index_v((v & 7).as_uvec3())])
}

/// `packed`'s structure pages made valid for an object: in brick order
/// (the first of duplicate bricks wins), bricks in range, no byte on an
/// air voxel and no all-zero page. A spawn command's pages come from a
/// peer, so nothing about them is trusted.
pub(crate) fn object_pages(packed: &PackedChunk) -> Vec<StructurePage> {
    if packed.structure.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<StructurePage> = packed
        .structure
        .iter()
        .filter(|p| (p.brick as usize) < OBJECT_BRICK_KEYS)
        .cloned()
        .collect();
    out.sort_by_key(|p| p.brick);
    out.dedup_by_key(|p| p.brick);
    for p in &mut out {
        let base = key_origin(p.brick);
        for (i, b) in p.bytes.iter_mut().enumerate() {
            if *b != 0 && packed_voxel(packed, base + brick_coord(i).as_ivec3()) == 0 {
                *b = 0;
            }
        }
    }
    out.retain(|p| p.bytes.iter().any(|&b| b != 0));
    out
}

/// Pages for object voxels with structure bytes (object grid
/// coordinates inside the grid); a later entry for the same voxel wins.
/// Empty when every byte is zero.
pub(crate) fn pages_from_bytes(
    voxels: impl Iterator<Item = (IVec3, StructureByte)>,
) -> Vec<StructurePage> {
    let mut out: Vec<StructurePage> = Vec::new();
    for (v, b) in voxels {
        let Some(brick) = object_brick_key(v) else {
            continue;
        };
        let j = match out.binary_search_by_key(&brick, |p| p.brick) {
            Ok(j) => j,
            Err(_) if b.0 == 0 => continue,
            Err(j) => {
                out.insert(
                    j,
                    StructurePage {
                        brick,
                        bytes: Box::new([0; BRICK_VOXELS]),
                    },
                );
                j
            }
        };
        out[j].bytes[brick_index_v((v & 7).as_uvec3())] = b.0;
    }
    out.retain(|p| p.bytes.iter().any(|&b| b != 0));
    out
}

/// Where each grain axis goes under `rotation` (object space to world):
/// entry `g` is the structure grain (0 none, `1..=13` the axis) a voxel of
/// grain `g` has after a stamp in that rotation. The axis's image is
/// compared with all 13 axes by squared cosine, exactly in integers; ties
/// go to the lower axis. The rotation is quantised once to a 2^-20
/// fixed-point matrix in scalar `f64` (deterministic on every machine).
pub fn grain_turn_table(rotation: Quat) -> [u8; 14] {
    grain_turn_matrix(quantised_matrix(rotation))
}

/// [`grain_turn_table`] of a rotation given as integer matrix rows (any
/// common scale; a placement's yaw, `crate::place::rotate::Yaw`).
pub fn grain_turn_matrix(m: [I64Vec3; 3]) -> [u8; 14] {
    let mut out = [0u8; 14];
    for (g, a) in AXES.iter().enumerate() {
        let a = a.as_i64vec3();
        let image = I64Vec3::new(m[0].dot(a), m[1].dot(a), m[2].dot(a));
        let mut best = 0usize;
        // Squared cosine as a fraction: dot^2 / |axis|^2 (the image's
        // length is common to all candidates).
        let (mut best_num, mut best_den) = (-1i128, 1i128);
        for (k, b) in AXES.iter().enumerate() {
            let b = b.as_i64vec3();
            let d = image.dot(b) as i128;
            let (num, den) = (d * d, b.length_squared() as i128);
            if num * best_den > best_num * den {
                (best, best_num, best_den) = (k, num, den);
            }
        }
        out[g + 1] = best as u8 + 1;
    }
    out
}

/// `byte` with its grain turned by `table` ([`grain_turn_table`]); colour
/// and built bits unchanged, residue untouched.
pub fn turn_byte(byte: StructureByte, table: &[u8; 14]) -> StructureByte {
    let g = byte.grain();
    if g > StructureByte::GRAIN_AXES {
        // Residue: not an axis.
        return byte;
    }
    StructureByte(byte.0 & !StructureByte::GRAIN_MASK | table[g as usize])
}

/// Rows of `rotation`'s matrix scaled by 2^20 and rounded.
fn quantised_matrix(rotation: Quat) -> [I64Vec3; 3] {
    let [x, y, z, w] = rotation.to_array().map(f64::from);
    let n = x * x + y * y + z * z + w * w;
    let s = if n > 0.0 { 2.0 / n } else { 0.0 };
    let r = [
        [
            1.0 - s * (y * y + z * z),
            s * (x * y - z * w),
            s * (x * z + y * w),
        ],
        [
            s * (x * y + z * w),
            1.0 - s * (x * x + z * z),
            s * (y * z - x * w),
        ],
        [
            s * (x * z - y * w),
            s * (y * z + x * w),
            1.0 - s * (x * x + y * y),
        ],
    ];
    r.map(|row| {
        let [a, b, c] = row.map(|e| (e * TURN_ONE).round() as i64);
        I64Vec3::new(a, b, c)
    })
}

impl World {
    /// The structure bytes of global level 0 voxels `voxels` (same order),
    /// read now: what a cut or debris object takes along. Empty (no
    /// allocation) while the world has no structure byte at all.
    pub fn structure_of(&self, voxels: &[(IVec3, u8)]) -> Vec<StructureByte> {
        if self.structure_layer.is_empty() {
            return Vec::new();
        }
        voxels.iter().map(|&(v, _)| self.structure(v)).collect()
    }

    /// Clear the world's bytes at `voxels` where `structure` (read before
    /// the event's writes, [`World::structure_of`]) had one: those voxels
    /// left as debris, and a voxel the same write moved into the cell (a
    /// settle) must not inherit the byte.
    pub(crate) fn drop_taken_structure(
        &mut self,
        voxels: &[(IVec3, u8)],
        structure: &[StructureByte],
    ) {
        for (&(v, _), b) in voxels.iter().zip(structure) {
            if b.0 != 0 {
                // The event just wrote this chunk, so it is loaded; an
                // unloaded one would have no byte to drop.
                self.set_structure(v, StructureByte::NONE).ok();
            }
        }
    }
}
