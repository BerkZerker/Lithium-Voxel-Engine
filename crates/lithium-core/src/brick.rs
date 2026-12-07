//! The 8^3 brick: occupancy bitmask plus one material byte per voxel (§4.2).

use bytemuck::{Pod, Zeroable};

use crate::consts::{BRICK_VOXELS, brick_index};

/// The high bit of each byte of `x` that is zero: eight voxels (a brick
/// row's material bytes, little-endian) compared at once.
#[inline]
pub fn zero_bytes(x: u64) -> u64 {
    const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    !(((x & LOW) + LOW) | x | LOW)
}

/// An 8^3 block of voxels. The GPU buffer `bricks` is an array of these.
///
/// WGSL twin: `Brick` in `common.wgsl` (occupancy declared as
/// `array<vec2<u32>, 8>`, `.x` = low 32 bits).
///
/// Invariant: occupancy bit `i` is set iff `voxels[i] != 0`. Only mutate
/// through the methods to keep it.
#[repr(C, align(64))]
#[derive(Clone, Copy, Pod, Zeroable, PartialEq, Eq)]
pub struct Brick {
    /// One bit per voxel, bit index = x + y*8 + z*64. Word `w` holds bits
    /// `[w*64, w*64+64)`, i.e. word index == z, bit `y*8 + x` in that word.
    pub occupancy: [u64; 8],
    /// Material id per voxel, index = x + y*8 + z*64. 0 is air.
    pub voxels: [u8; BRICK_VOXELS],
}

const _: () = assert!(size_of::<Brick>() == 576);
const _: () = assert!(align_of::<Brick>() == 64);

impl Default for Brick {
    fn default() -> Self {
        Self::zeroed()
    }
}

impl std::fmt::Debug for Brick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Brick")
            .field("count", &self.count())
            .field("uniform", &self.is_uniform())
            .finish()
    }
}

impl Brick {
    /// An all-air brick.
    pub const EMPTY: Brick = Brick {
        occupancy: [0; 8],
        voxels: [0; BRICK_VOXELS],
    };

    /// A brick completely filled with `material` (air if `material == 0`).
    pub fn filled(material: u8) -> Self {
        let mut b = Self::EMPTY;
        b.fill(material);
        b
    }

    /// Material at brick-local `(x, y, z)`, each in `0..8`.
    #[inline]
    pub fn get(&self, x: u32, y: u32, z: u32) -> u8 {
        self.voxels[brick_index(x, y, z)]
    }

    /// Material at linear index `i` (`x + y*8 + z*64`).
    #[inline]
    pub fn get_index(&self, i: usize) -> u8 {
        self.voxels[i]
    }

    /// Whether the voxel at linear index `i` is solid, read from the mask only.
    #[inline]
    pub fn is_solid_index(&self, i: usize) -> bool {
        (self.occupancy[i >> 6] >> (i & 63)) & 1 != 0
    }

    /// Set the material at brick-local `(x, y, z)`, keeping the mask in sync.
    #[inline]
    pub fn set(&mut self, x: u32, y: u32, z: u32, material: u8) {
        self.set_index(brick_index(x, y, z), material);
    }

    /// Set the material at linear index `i`, keeping the mask in sync.
    #[inline]
    pub fn set_index(&mut self, i: usize, material: u8) {
        self.voxels[i] = material;
        let bit = 1u64 << (i & 63);
        if material != 0 {
            self.occupancy[i >> 6] |= bit;
        } else {
            self.occupancy[i >> 6] &= !bit;
        }
    }

    /// True if every voxel is air.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.occupancy.iter().all(|&w| w == 0)
    }

    /// True if every voxel is solid (any materials).
    #[inline]
    pub fn is_full(&self) -> bool {
        self.occupancy.iter().all(|&w| w == u64::MAX)
    }

    /// `Some(material)` if the brick is fully solid with a single material,
    /// i.e. it can be stored as a uniform `BrickRef` without allocation.
    /// Empty bricks return `None` (they are `BrickRef::EMPTY` instead).
    pub fn is_uniform(&self) -> Option<u8> {
        if !self.is_full() {
            return None;
        }
        let m = self.voxels[0];
        self.voxels.iter().all(|&v| v == m).then_some(m)
    }

    /// Fill every voxel with `material` (0 clears the brick).
    pub fn fill(&mut self, material: u8) {
        self.voxels = [material; BRICK_VOXELS];
        self.occupancy = if material != 0 { [u64::MAX; 8] } else { [0; 8] };
    }

    /// Number of solid voxels.
    #[inline]
    pub fn count(&self) -> u32 {
        self.occupancy.iter().map(|w| w.count_ones()).sum()
    }

    /// Rebuild the occupancy mask from `voxels`. Use after writing `voxels`
    /// directly in bulk (e.g. packing a generated chunk).
    pub fn rebuild_occupancy(&mut self) {
        // Eight voxels at a time (this runs for every brick the generator
        // packs): a byte's top bit says it is not zero, and the multiply
        // gathers the eight top bits into one byte.
        const LOW7: u64 = 0x7f7f_7f7f_7f7f_7f7f;
        const TOP: u64 = 0x8080_8080_8080_8080;
        const GATHER: u64 = 0x0102_0408_1020_4080;
        for (word, slab) in self
            .occupancy
            .iter_mut()
            .zip(self.voxels.as_chunks::<64>().0)
        {
            let mut w = 0u64;
            for (k, eight) in slab.as_chunks::<8>().0.iter().enumerate() {
                let v = u64::from_le_bytes(*eight);
                let set = (((v & LOW7) + LOW7) | v) & TOP;
                w |= ((set >> 7).wrapping_mul(GATHER) >> 56) << (k * 8);
            }
            *word = w;
        }
    }

    /// Check the mask/material invariant. Intended for tests and debug asserts.
    pub fn invariant_holds(&self) -> bool {
        (0..BRICK_VOXELS).all(|i| self.is_solid_index(i) == (self.voxels[i] != 0))
    }
}

/// The distinct non-air materials of a brick, when there are at most
/// [`BrickMaterials::MAX`] of them (97 % of generated mixed bricks), or
/// "unknown". Computed where a brick is built (the streaming workers), so
/// the main thread's per-upload bookkeeping (translucency census, sway
/// classes, light list) reads a few ids instead of scanning 512 voxels.
/// Palette-independent: the readers map the ids through their own
/// material tables.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BrickMaterials([u8; 8]);

impl BrickMaterials {
    /// Most ids held.
    pub const MAX: usize = 7;
    /// Not known (more than [`BrickMaterials::MAX`] materials, or written
    /// by a path that does not compute it): readers scan the voxels.
    pub const UNKNOWN: Self = Self([u8::MAX; 8]);

    /// The materials of `voxels`.
    pub fn of(voxels: &[u8; BRICK_VOXELS]) -> Self {
        let mut ids = [0u8; 8];
        let mut n = 0usize;
        let mut last = 0u8;
        for eight in voxels.as_chunks::<8>().0 {
            // Runs of one material are the common case: skip a word
            // that repeats the last material.
            if u64::from_ne_bytes(*eight) == u64::from_ne_bytes([last; 8]) {
                continue;
            }
            for &m in eight {
                if m == last {
                    continue;
                }
                last = m;
                if m == 0 || ids[1..=n].contains(&m) {
                    continue;
                }
                if n == Self::MAX {
                    return Self::UNKNOWN;
                }
                n += 1;
                ids[n] = m;
            }
        }
        ids[0] = n as u8;
        Self(ids)
    }

    /// The ids (ascending in first appearance, never 0), or `None` when
    /// unknown.
    pub fn ids(&self) -> Option<&[u8]> {
        let n = self.0[0] as usize;
        (n <= Self::MAX).then(|| &self.0[1..=n])
    }
}

/// A brick rewrite read and diffed ahead of its store
/// ([`crate::World::store_edited_brick`]): what the brick holds, what it
/// becomes, the voxels that change and the new materials. Made in
/// parallel, stored in order.
#[derive(Debug, Clone)]
pub struct BrickEdit {
    /// The brick as it is.
    pub old: Brick,
    /// The brick as it becomes.
    pub new: Brick,
    /// The voxels that differ (`journal::diff_mask`, never empty).
    pub changed: [u64; 8],
    /// [`BrickMaterials::of`] the new voxels.
    pub materials: BrickMaterials,
}

impl BrickEdit {
    /// The rewrite of `old` to `new`, or `None` when nothing changes.
    pub fn of(old: Brick, new: Brick) -> Option<Self> {
        let changed = crate::journal::diff_mask(&old, &new);
        (changed != [0; 8]).then(|| Self {
            old,
            materials: BrickMaterials::of(&new.voxels),
            new,
            changed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebuild_occupancy_matches_the_voxels() {
        let mut b = Brick::default();
        let mut x = 0x9e37_79b9_u32;
        for (i, v) in b.voxels.iter_mut().enumerate() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            // Sparse, dense and high-bit materials.
            *v = if x.is_multiple_of(3) {
                0
            } else {
                (x >> 8) as u8 | (i as u8 & 1)
            };
        }
        b.voxels[5] = 0x80;
        b.voxels[6] = 1;
        b.rebuild_occupancy();
        assert!(b.invariant_holds());
    }

    #[test]
    fn brick_materials_lists_the_distinct_materials() {
        let mut b = Brick::default();
        assert_eq!(BrickMaterials::of(&b.voxels).ids(), Some(&[][..]));
        b.set(1, 0, 0, 5);
        b.set(7, 7, 7, 3);
        b.set(2, 3, 4, 5);
        assert_eq!(BrickMaterials::of(&b.voxels).ids(), Some(&[5, 3][..]));
        let b = Brick::filled(9);
        assert_eq!(BrickMaterials::of(&b.voxels).ids(), Some(&[9][..]));
        let mut b = Brick::default();
        for m in 1..=7u8 {
            b.set_index(m as usize * 60, m);
        }
        assert_eq!(
            BrickMaterials::of(&b.voxels).ids().map(<[u8]>::len),
            Some(7)
        );
        b.set_index(1, 8);
        assert_eq!(BrickMaterials::of(&b.voxels), BrickMaterials::UNKNOWN);
        assert_eq!(BrickMaterials::UNKNOWN.ids(), None);
    }

    #[test]
    fn get_set_and_mask() {
        let mut b = Brick::default();
        assert!(b.is_empty());
        assert_eq!(b.is_uniform(), None);
        b.set(1, 2, 3, 7);
        assert_eq!(b.get(1, 2, 3), 7);
        assert_eq!(b.count(), 1);
        // word index == z, bit == y*8 + x
        assert_eq!(b.occupancy[3], 1u64 << (2 * 8 + 1));
        assert!(b.is_solid_index(brick_index(1, 2, 3)));
        b.set(1, 2, 3, 0);
        assert!(b.is_empty());
        assert!(b.invariant_holds());
    }

    #[test]
    fn uniform_detection() {
        let mut b = Brick::filled(4);
        assert_eq!(b.is_uniform(), Some(4));
        assert_eq!(b.count(), 512);
        b.set(7, 7, 7, 5);
        assert_eq!(b.is_uniform(), None);
        assert!(b.is_full());
        b.set(7, 7, 7, 0);
        assert_eq!(b.is_uniform(), None);
        assert!(!b.is_full());
        b.fill(0);
        assert!(b.is_empty());
    }

    #[test]
    fn rebuild_matches_incremental() {
        let mut a = Brick::default();
        let mut b = Brick::default();
        for i in (0..512).step_by(7) {
            a.set_index(i, (i % 5) as u8);
            b.voxels[i] = (i % 5) as u8;
        }
        b.rebuild_occupancy();
        assert_eq!(a, b);
        assert!(a.invariant_holds());
    }
}
