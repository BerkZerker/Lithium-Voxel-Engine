//! Sparse per-voxel attribute layers keyed by global level 0 brick
//! coordinate (ARCHITECTURE §4.7): the extension point for data that is not a material (a water
//! fill level, a wind weight, a temperature, a colour).
//!
//! A layer stores one `T` per voxel, in *pages* of 512 values allocated
//! only for bricks that have data. Pages are keyed by the brick's global
//! level 0 coordinate (`voxel >> 3`), never by pool index: pool slots are
//! recycled when chunks stream and when `store_brick` collapses a brick
//! to a uniform reference, and they differ between machines, so a
//! pool-keyed layer would lose or misattribute data on exactly the bricks
//! that matter.
//!
//! [`AttributeLayer`] is the standalone container. The world's own layers
//! (`u32` per voxel, mirrored on the GPU) live in [`AttributeSet`]
//! ([`crate::World::attributes`]): see `attr/set.rs` for the page
//! lifecycle and the GPU index. The CPU-only structure layer (one byte
//! per voxel: grain, piece colour, built) is [`StructureLayer`]
//! ([`crate::World::structure_layer`], `attr/structure.rs`).

use std::collections::BTreeMap;

use bytemuck::{Pod, Zeroable};
use glam::IVec3;

use crate::consts::{BRICK_VOXELS, brick_index_v};

mod set;
mod structure;

pub use set::{AttrError, AttrLayerId, AttributeSet};
pub use structure::{StructureByte, StructureError, StructureLayer, StructurePage};

/// Page index meaning "this brick has no page" in the GPU indirection
/// table (`attr_index`, WGSL `ATTR_NONE` in `common.wgsl`).
pub const ATTR_NONE: u32 = 0xFFFF_FFFF;
/// Attribute layers the GPU mirrors (each GPU page holds all of them).
pub const MAX_GPU_ATTRIBUTE_LAYERS: usize = 4;
/// `u32` words per GPU page: [`MAX_GPU_ATTRIBUTE_LAYERS`] layers of 512
/// voxels, layer-major (WGSL `ATTR_PAGE_WORDS` in `common.wgsl`).
pub const ATTR_PAGE_WORDS: usize = MAX_GPU_ATTRIBUTE_LAYERS * BRICK_VOXELS;
const _: () = assert!(ATTR_PAGE_WORDS == 2048, "common.wgsl ATTR_PAGE_WORDS");

/// A level 0 brick's global coordinate (`voxel >> 3`): what attribute
/// pages are keyed by.
pub type BrickKey = IVec3;

/// The ordered form of a [`BrickKey`]: chunk z, y, x, then the brick's
/// linear index in its chunk (`x + y*8 + z*64`), so one chunk's bricks are
/// one contiguous range of the map.
pub(crate) type OrdKey = (i32, i32, i32, u16);

pub(crate) fn ord_key(k: BrickKey) -> OrdKey {
    let c = k >> 3i32;
    (c.z, c.y, c.x, brick_index_v((k & 7).as_uvec3()) as u16)
}

pub(crate) fn brick_key(k: &OrdKey) -> BrickKey {
    let c = IVec3::new(k.2, k.1, k.0);
    let b = crate::consts::brick_coord(k.3 as usize).as_ivec3();
    (c << 3) + b
}

/// The [`OrdKey`] range of chunk `c`'s 512 bricks.
pub(crate) fn chunk_range(c: IVec3) -> std::ops::RangeInclusive<OrdKey> {
    (c.z, c.y, c.x, 0)..=(c.z, c.y, c.x, u16::MAX)
}

/// One `T` per voxel, allocated per brick on first write, keyed by global
/// level 0 brick coordinate and iterated in key order.
#[derive(Debug, Clone)]
pub struct AttributeLayer<T: Pod> {
    /// Human-readable layer name (for tools and logs).
    pub name: String,
    pages: BTreeMap<OrdKey, Box<[T; BRICK_VOXELS]>>,
}

impl<T: Pod + Zeroable> AttributeLayer<T> {
    /// An empty layer.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            pages: BTreeMap::new(),
        }
    }

    /// The value of voxel `voxel_index` (`x + y*8 + z*64`) of brick `key`,
    /// if the brick has a page.
    pub fn get(&self, key: BrickKey, voxel_index: usize) -> Option<&T> {
        self.pages.get(&ord_key(key)).map(|p| &p[voxel_index])
    }

    /// The page of brick `key`, if it has one.
    pub fn page(&self, key: BrickKey) -> Option<&[T; BRICK_VOXELS]> {
        self.pages.get(&ord_key(key)).map(|p| &**p)
    }

    /// The page of brick `key`, allocating a zeroed one if needed.
    pub fn page_mut(&mut self, key: BrickKey) -> &mut [T; BRICK_VOXELS] {
        self.pages
            .entry(ord_key(key))
            .or_insert_with(|| Box::new([T::zeroed(); BRICK_VOXELS]))
    }

    /// The page of brick `key` to change, if it has one.
    pub fn existing_page_mut(&mut self, key: BrickKey) -> Option<&mut [T; BRICK_VOXELS]> {
        self.pages.get_mut(&ord_key(key)).map(|p| &mut **p)
    }

    /// Set one voxel's value, allocating the page if needed.
    pub fn set(&mut self, key: BrickKey, voxel_index: usize, value: T) {
        self.page_mut(key)[voxel_index] = value;
    }

    /// Drop the page of brick `key`. Returns whether there was one.
    pub fn remove(&mut self, key: BrickKey) -> bool {
        self.pages.remove(&ord_key(key)).is_some()
    }

    /// Whether brick `key` has a page.
    pub fn contains(&self, key: BrickKey) -> bool {
        self.pages.contains_key(&ord_key(key))
    }

    /// The pages of chunk `chunk`'s bricks, in brick index order.
    pub fn chunk_pages(
        &self,
        chunk: IVec3,
    ) -> impl Iterator<Item = (BrickKey, &[T; BRICK_VOXELS])> + '_ {
        self.pages
            .range(chunk_range(chunk))
            .map(|(k, p)| (brick_key(k), &**p))
    }

    /// Drop the pages of chunk `chunk`'s 512 bricks.
    pub fn remove_chunk(&mut self, chunk: IVec3) {
        let keys: Vec<OrdKey> = self
            .pages
            .range(chunk_range(chunk))
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            self.pages.remove(&k);
        }
    }

    /// Drop every page.
    pub fn clear(&mut self) {
        self.pages.clear();
    }

    /// Number of allocated pages.
    pub fn len(&self) -> usize {
        self.pages.len()
    }

    /// True if no page is allocated.
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// The pages in key order (chunk z, y, x, then brick index).
    pub fn iter(&self) -> impl Iterator<Item = (BrickKey, &[T; BRICK_VOXELS])> + '_ {
        self.pages.iter().map(|(k, p)| (brick_key(k), &**p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_pages_keyed_by_coordinate() {
        let mut l: AttributeLayer<u32> = AttributeLayer::new("colour");
        let (a, b) = (IVec3::new(-9, 3, 17), IVec3::new(8, 0, 0));
        assert_eq!(l.get(a, 0), None);
        l.set(a, 10, 99);
        l.set(b, 0, 1);
        assert_eq!(l.get(a, 10), Some(&99));
        assert_eq!(l.get(a, 11), Some(&0));
        assert_eq!(l.len(), 2);
        // Key order: chunk (z, y, x), then brick index.
        let keys: Vec<BrickKey> = l.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec![b, a]);
        for k in [a, b, IVec3::new(-1, -1, -1), IVec3::new(7, 7, 7)] {
            assert_eq!(brick_key(&ord_key(k)), k);
        }
        // Dropping a chunk drops exactly its bricks.
        l.set(IVec3::new(-16, 0, 24), 1, 5);
        l.remove_chunk(a >> 3);
        assert!(!l.contains(a) && l.contains(b) && l.contains(IVec3::new(-16, 0, 24)));
        assert!(l.remove(b));
        assert!(!l.remove(b));
    }
}
