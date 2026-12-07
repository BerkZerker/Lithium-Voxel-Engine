//! The world's attribute layers and their GPU pages (§4.7, §6.1).
//!
//! [`AttributeSet`] holds up to [`MAX_GPU_ATTRIBUTE_LAYERS`] `u32` layers
//! and one *page table* shared by them: a level 0 brick that has data in
//! any layer gets a stable GPU page index for as long as it has data. The
//! GPU mirror uploads dirty pages (all layers of the brick, layer-major)
//! and fills the per-pool-slot `attr_index` table for bricks that have a
//! pool slot.
//!
//! Page lifecycle:
//! - created on the first [`World::set_attribute`] to a brick (a uniform
//!   brick is first materialised into a pool brick, so the GPU can index
//!   it; writes to an empty brick are refused);
//! - kept when `store_brick` rewrites or reallocates the brick (the new
//!   pool slot is bound to the page), and while the brick is stored as a
//!   uniform reference (the CPU keeps the data; the GPU sees `ATTR_NONE`
//!   there until the next write materialises the brick again);
//! - dropped when the brick becomes empty, and for every brick of a level
//!   0 chunk that is evicted, leaves the window or is replaced whole, and
//!   by `World::reset`. (A layer that must survive eviction keeps its own
//!   store, as water will)
//!
//! The pool slot to page binding is only a hint: [`World::attr_page_of_slot`]
//! checks that the page's brick still lives in that slot, so a slot freed
//! and recycled for another chunk never shows the old page.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use thiserror::Error;

use super::{
    ATTR_NONE, ATTR_PAGE_WORDS, AttributeLayer, BrickKey, MAX_GPU_ATTRIBUTE_LAYERS, OrdKey,
    brick_key, chunk_range, ord_key,
};
use crate::brick::Brick;
use crate::chunk::ChunkData;
use crate::consts::{BRICK_VOXELS, brick_index_v};
use crate::coords::split_voxel;
use crate::refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};
use crate::world::{World, WorldError};

/// A layer of [`AttributeSet`] (its index; also its position in a GPU
/// page).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AttrLayerId(pub u8);

/// Why an attribute write failed. Nothing changed.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum AttrError {
    /// [`MAX_GPU_ATTRIBUTE_LAYERS`] layers already exist.
    #[error("at most {MAX_GPU_ATTRIBUTE_LAYERS} attribute layers")]
    TooManyLayers,
    /// No layer has this id.
    #[error("no attribute layer {0}")]
    NoSuchLayer(u8),
    /// Every GPU page is in use ([`crate::WorldConfig::attribute_page_capacity`]).
    #[error("attribute pages full ({0})")]
    PagesFull(u32),
    /// The voxel's level 0 chunk is outside the window or not loaded.
    #[error("the voxel's level 0 chunk is not loaded")]
    Unloaded,
    /// The voxel's brick is empty (pages are dropped when bricks empty).
    #[error("the voxel's brick is empty")]
    EmptyBrick,
    /// The world refused to materialise the brick (pool exhaustion).
    #[error(transparent)]
    World(#[from] WorldError),
}

/// The world's `u32` attribute layers and the GPU page table they share.
#[derive(Debug, Clone)]
pub struct AttributeSet {
    layers: Vec<AttributeLayer<u32>>,
    /// Brick to GPU page, for bricks with data in any layer.
    pages: BTreeMap<OrdKey, u32>,
    /// GPU page to brick (`None`: free).
    page_keys: Vec<Option<OrdKey>>,
    /// Free page indices, lowest first.
    free: BTreeSet<u32>,
    capacity: u32,
    /// Pool slot to page, a hint validated on read
    /// ([`World::attr_page_of_slot`]).
    slot_page: Vec<u32>,
    /// Pages whose GPU copy is stale.
    dirty: BTreeSet<u32>,
}

impl AttributeSet {
    /// An empty set with room for `capacity` GPU pages.
    pub fn new(capacity: u32) -> Self {
        Self {
            layers: Vec::new(),
            pages: BTreeMap::new(),
            page_keys: Vec::new(),
            free: BTreeSet::new(),
            capacity,
            slot_page: Vec::new(),
            dirty: BTreeSet::new(),
        }
    }

    /// The layers, by id.
    pub fn layers(&self) -> &[AttributeLayer<u32>] {
        &self.layers
    }

    /// Layer `id`.
    pub fn layer(&self, id: AttrLayerId) -> Option<&AttributeLayer<u32>> {
        self.layers.get(id.0 as usize)
    }

    /// The id of the layer called `name`.
    pub fn id_of(&self, name: &str) -> Option<AttrLayerId> {
        self.layers
            .iter()
            .position(|l| l.name == name)
            .map(|i| AttrLayerId(i as u8))
    }

    /// GPU page capacity.
    pub fn page_capacity(&self) -> u32 {
        self.capacity
    }

    /// Pages in use.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// The GPU page of brick `key`, if it has data.
    pub fn page_of(&self, key: BrickKey) -> Option<u32> {
        self.pages.get(&ord_key(key)).copied()
    }

    /// The dirty pages, ascending (the GPU mirror reads them).
    pub fn dirty_pages(&self) -> impl Iterator<Item = u32> + '_ {
        self.dirty.iter().copied()
    }

    /// Forget the dirty set (after an upload).
    pub fn clear_dirty(&mut self) {
        self.dirty.clear();
    }

    /// Mark every live page dirty (initial upload).
    pub fn mark_all_dirty(&mut self) {
        self.dirty.extend(self.pages.values().copied());
    }

    /// The GPU contents of `page`: every layer's 512 values, layer-major,
    /// zero for layers without data or that do not exist; all zero for a
    /// free page.
    pub fn page_words(&self, page: u32, out: &mut [u32; ATTR_PAGE_WORDS]) {
        out.fill(0);
        let Some(Some(k)) = self.page_keys.get(page as usize) else {
            return;
        };
        let key = brick_key(k);
        for (li, l) in self.layers.iter().enumerate() {
            if let Some(p) = l.page(key) {
                out[li * BRICK_VOXELS..(li + 1) * BRICK_VOXELS].copy_from_slice(p);
            }
        }
    }

    /// The page for `key`, allocated if needed.
    fn ensure_page(&mut self, key: BrickKey) -> Result<u32, AttrError> {
        let k = ord_key(key);
        if let Some(&p) = self.pages.get(&k) {
            return Ok(p);
        }
        let p = match self.free.pop_first() {
            Some(p) => p,
            None if (self.page_keys.len() as u32) < self.capacity => {
                self.page_keys.push(None);
                self.page_keys.len() as u32 - 1
            }
            None => return Err(AttrError::PagesFull(self.capacity)),
        };
        self.page_keys[p as usize] = Some(k);
        self.pages.insert(k, p);
        Ok(p)
    }

    /// Remember that pool slot `slot` holds the brick of `page`.
    fn bind_slot(&mut self, slot: u32, page: u32) {
        let i = slot as usize;
        if self.slot_page.len() <= i {
            self.slot_page.resize(i + 1, ATTR_NONE);
        }
        self.slot_page[i] = page;
    }

    /// Drop brick `k`'s data in every layer and free its page.
    fn drop_ord(&mut self, k: OrdKey) {
        let Some(p) = self.pages.remove(&k) else {
            return;
        };
        let key = brick_key(&k);
        for l in &mut self.layers {
            l.remove(key);
        }
        self.page_keys[p as usize] = None;
        self.free.insert(p);
        // The GPU copy is not cleared: nothing indexes a free page.
        self.dirty.remove(&p);
    }

    /// Drop brick `key`'s data (it became empty).
    pub(crate) fn drop_brick(&mut self, key: BrickKey) {
        self.drop_ord(ord_key(key));
    }

    /// Drop the data of level 0 chunk `chunk`'s bricks (evicted, left the
    /// window or replaced whole).
    pub(crate) fn drop_chunk(&mut self, chunk: IVec3) {
        if self.pages.is_empty() {
            return;
        }
        let keys: Vec<OrdKey> = self
            .pages
            .range(chunk_range(chunk))
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            self.drop_ord(k);
        }
    }

    /// Drop every page (the world was reset).
    pub(crate) fn drop_all(&mut self) {
        let keys: Vec<OrdKey> = self.pages.keys().copied().collect();
        for k in keys {
            self.drop_ord(k);
        }
    }

    /// `store_brick` gave brick `key` the new pool slot `slot`.
    pub(crate) fn moved(&mut self, key: BrickKey, slot: u32) {
        if let Some(p) = self.page_of(key) {
            self.bind_slot(slot, p);
        }
    }
}

impl World {
    /// Add a `u32` attribute layer called `name` (or return the existing
    /// one with that name). At most [`MAX_GPU_ATTRIBUTE_LAYERS`].
    pub fn register_attribute_layer(&mut self, name: &str) -> Result<AttrLayerId, AttrError> {
        if let Some(id) = self.attributes.id_of(name) {
            return Ok(id);
        }
        let a = &mut self.attributes;
        if a.layers.len() >= MAX_GPU_ATTRIBUTE_LAYERS {
            return Err(AttrError::TooManyLayers);
        }
        a.layers.push(AttributeLayer::new(name));
        Ok(AttrLayerId(a.layers.len() as u8 - 1))
    }

    /// Set layer `layer`'s values `(brick index, value)` in global level 0
    /// brick `key` in one go ([`World::set_attribute`] per voxel, with the
    /// brick's checks, page and re-upload done once): the water's display
    /// pages change many voxels of a brick per tick.
    pub fn set_attribute_brick(
        &mut self,
        layer: AttrLayerId,
        key: IVec3,
        values: &[(usize, u32)],
    ) -> Result<(), AttrError> {
        if values.is_empty() {
            return Ok(());
        }
        if layer.0 as usize >= self.attributes.layers.len() {
            return Err(AttrError::NoSuchLayer(layer.0));
        }
        let (c, b, _) = split_voxel(key * 8);
        let bi = brick_index_v(b);
        let l0 = &self.levels[0];
        if !l0.contains(c) || l0.chunk_ref(c) == ChunkRef::UNLOADED {
            return Err(AttrError::Unloaded);
        }
        if self.brick_ref(0, c, bi).is_empty() {
            return Err(AttrError::EmptyBrick);
        }
        let page = self.attributes.ensure_page(key)?;
        let slot = match self.materialise_brick(c, bi) {
            Ok(slot) => slot,
            Err(e) => {
                if self.attributes.layers.iter().all(|l| !l.contains(key)) {
                    self.attributes.drop_brick(key);
                }
                return Err(e.into());
            }
        };
        let a = &mut self.attributes;
        for &(i, value) in values {
            a.layers[layer.0 as usize].set(key, i, value);
        }
        a.bind_slot(slot, page);
        a.dirty.insert(page);
        self.dirty.mark_brick(slot);
        Ok(())
    }

    /// Set layer `layer`'s value at global level 0 voxel `v`. The voxel's
    /// chunk must be loaded and its brick not empty; a uniform brick is
    /// materialised into a pool brick so the GPU can index it. The brick's
    /// page is created on first write and uploaded with the next frame.
    pub fn set_attribute(
        &mut self,
        layer: AttrLayerId,
        v: IVec3,
        value: u32,
    ) -> Result<(), AttrError> {
        if layer.0 as usize >= self.attributes.layers.len() {
            return Err(AttrError::NoSuchLayer(layer.0));
        }
        let (c, b, _) = split_voxel(v);
        let bi = brick_index_v(b);
        let l0 = &self.levels[0];
        if !l0.contains(c) || l0.chunk_ref(c) == ChunkRef::UNLOADED {
            return Err(AttrError::Unloaded);
        }
        if self.brick_ref(0, c, bi).is_empty() {
            return Err(AttrError::EmptyBrick);
        }
        let key = v >> 3i32;
        let page = self.attributes.ensure_page(key)?;
        let slot = match self.materialise_brick(c, bi) {
            Ok(slot) => slot,
            Err(e) => {
                // Do not leave an empty page behind.
                if self.attributes.layers.iter().all(|l| !l.contains(key)) {
                    self.attributes.drop_brick(key);
                }
                return Err(e.into());
            }
        };
        let a = &mut self.attributes;
        a.layers[layer.0 as usize].set(key, brick_index_v((v & 7).as_uvec3()), value);
        a.bind_slot(slot, page);
        a.dirty.insert(page);
        // Re-upload the brick so the GPU index of its slot is rewritten.
        self.dirty.mark_brick(slot);
        Ok(())
    }

    /// Layer `layer`'s value at global level 0 voxel `v`, if its brick has
    /// a page.
    pub fn attribute(&self, layer: AttrLayerId, v: IVec3) -> Option<u32> {
        let l = self.attributes.layer(layer)?;
        l.get(v >> 3i32, brick_index_v((v & 7).as_uvec3())).copied()
    }

    /// The GPU page of pool brick `slot`, or [`ATTR_NONE`]: the page bound
    /// to the slot, if its level 0 brick still lives in that slot. What
    /// the GPU mirror writes into `attr_index`.
    pub fn attr_page_of_slot(&self, slot: u32) -> u32 {
        let a = &self.attributes;
        let Some(&page) = a.slot_page.get(slot as usize) else {
            return ATTR_NONE;
        };
        let Some(Some(k)) = a.page_keys.get(page as usize) else {
            return ATTR_NONE;
        };
        let key = brick_key(k);
        let r = self.brick_ref(0, key >> 3, brick_index_v((key & 7).as_uvec3()));
        let live = self.levels[0].contains(key >> 3i32) && r == BrickRef::pool(slot);
        if live { page } else { ATTR_NONE }
    }

    /// Give brick `brick` of level 0 chunk `coord` a pool slot (a uniform
    /// brick, or one in a uniform chunk, is stored as a pool brick of the
    /// same voxels; nothing visible changes and the chunk is not marked
    /// edited). Returns the slot.
    pub(crate) fn materialise_brick(
        &mut self,
        coord: IVec3,
        brick: usize,
    ) -> Result<u32, WorldError> {
        let slot = self.levels[0].slot_of(coord);
        let cref = self.levels[0].table[slot];
        let (ci, chunk_is_new) = match cref.kind() {
            ChunkRefKind::Pool(ci) => (ci, false),
            ChunkRefKind::Uniform(m) => {
                let ci = self
                    .chunks
                    .alloc_with(ChunkData::uniform_of(m))
                    .map_err(WorldError::ChunkPoolFull)?;
                (ci, true)
            }
            ChunkRefKind::Empty | ChunkRefKind::Unloaded => {
                unreachable!("materialise invariant: the brick is not empty and loaded")
            }
        };
        let old = self.chunks.get(ci).bricks[brick];
        let m = match old.kind() {
            BrickRefKind::Pool(i) => return Ok(i),
            BrickRefKind::Uniform(m) => m,
            BrickRefKind::Empty => unreachable!("materialise invariant: the brick is not empty"),
        };
        let j = match self.bricks.alloc_with(Brick::filled(m)) {
            Ok(j) => j,
            Err(e) => {
                if chunk_is_new {
                    self.chunks.free(ci);
                }
                return Err(WorldError::BrickPoolFull(e));
            }
        };
        self.chunks.get_mut(ci).set_brick(brick, BrickRef::pool(j));
        self.dirty.mark_brick(j);
        self.dirty.mark_chunk(ci);
        if chunk_is_new {
            self.levels[0].table[slot] = ChunkRef::pool(ci);
            self.dirty.mark_slot(0, slot);
        }
        Ok(j)
    }
}

#[cfg(test)]
mod tests {
    use glam::UVec3;

    use super::*;
    use crate::PackedChunk;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::testutil::mat::{DIRT, STONE};

    fn world(pages: u32) -> World {
        let mut cfg = WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]);
        cfg.attribute_page_capacity = pages;
        let mut w = crate::testutil::world(cfg);
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
        w
    }

    fn slot_of(w: &World, v: IVec3) -> Option<u32> {
        let (c, b, _) = split_voxel(v);
        match w.brick_ref(0, c, brick_index_v(b)).kind() {
            BrickRefKind::Pool(i) => Some(i),
            _ => None,
        }
    }

    #[test]
    fn pages_follow_coordinates_through_reallocation() {
        let mut w = world(64);
        let heat = w.register_attribute_layer("heat").unwrap();
        let wet = w.register_attribute_layer("wet").unwrap();
        assert_eq!(w.register_attribute_layer("heat"), Ok(heat));
        let v = IVec3::new(3, -5, 2);
        let hash = w.state_hash();
        // A uniform brick in a uniform chunk is materialised: same voxels,
        // not edited, now a pool brick the GPU can index.
        assert_eq!(slot_of(&w, v), None);
        w.set_attribute(heat, v, 700).unwrap();
        w.set_attribute(wet, v + IVec3::X, 3).unwrap();
        let s0 = slot_of(&w, v).expect("materialised");
        assert_eq!(w.get_voxel(0, v), STONE);
        assert_eq!(w.state_hash(), hash);
        assert_eq!(w.edited.live_count(), 0);
        let page = w.attributes.page_of(v >> 3i32).unwrap();
        assert_eq!(w.attr_page_of_slot(s0), page);
        assert_eq!(w.attribute(heat, v), Some(700));
        assert_eq!(w.attribute(wet, v + IVec3::X), Some(3));
        assert_eq!(w.attribute(wet, v), Some(0));
        let mut words = [0u32; ATTR_PAGE_WORDS];
        w.attributes.page_words(page, &mut words);
        let vi = brick_index_v((v & 7).as_uvec3());
        assert_eq!((words[vi], words[BRICK_VOXELS + vi + 1]), (700, 3));

        // An edit that collapses the brick to uniform frees the slot: the
        // CPU keeps the data, the GPU sees no page there.
        w.set_voxel(0, v, DIRT).unwrap();
        assert_eq!(w.attr_page_of_slot(s0), page);
        w.set_voxel(0, v, STONE).unwrap();
        assert_eq!(slot_of(&w, v), None);
        assert_eq!(w.attr_page_of_slot(s0), ATTR_NONE);
        assert_eq!(w.attribute(heat, v), Some(700));
        // Recycle the old slot for another brick: still no page there.
        w.set_voxel(0, IVec3::new(20, -3, 20), DIRT).unwrap();
        assert_eq!(slot_of(&w, IVec3::new(20, -3, 20)), Some(s0));
        assert_eq!(w.attr_page_of_slot(s0), ATTR_NONE);
        // A mixed edit gives the brick a new slot; the page follows it.
        w.set_voxel(0, v + IVec3::Y, DIRT).unwrap();
        let s1 = slot_of(&w, v).unwrap();
        assert_ne!(s1, s0);
        assert_eq!(w.attr_page_of_slot(s1), page);
        assert_eq!(
            w.attributes.page_of(v >> 3i32),
            Some(page),
            "stable page index"
        );
    }

    #[test]
    fn pages_drop_when_bricks_empty_or_chunks_leave() {
        let mut w = world(4);
        let l = w.register_attribute_layer("a").unwrap();
        // Empty bricks take no data.
        assert_eq!(
            w.set_attribute(l, IVec3::new(0, 9, 0), 1),
            Err(AttrError::EmptyBrick)
        );
        let v = IVec3::new(1, -1, 1);
        w.set_attribute(l, v, 5).unwrap();
        // Carving the brick empty drops the page.
        for i in 0..512 {
            let c = crate::consts::brick_coord(i).as_ivec3();
            w.set_voxel(0, (v & !7) + c, 0).unwrap();
        }
        assert_eq!(w.attributes.page_count(), 0);
        assert_eq!(w.attribute(l, v), None);
        // Eviction drops the chunk's pages.
        let u = IVec3::new(-30, -2, 5);
        w.set_attribute(l, u, 9).unwrap();
        w.evict_chunk(0, u >> 6i32);
        assert_eq!(w.attribute(l, u), None);
        assert_eq!(w.set_attribute(l, u, 9), Err(AttrError::Unloaded));
        // Capacity: four pages, freed pages are reused lowest first.
        for i in 0..4 {
            w.set_attribute(l, IVec3::new(i * 8, -16, 0), 1).unwrap();
        }
        assert_eq!(
            w.set_attribute(l, IVec3::new(40, -16, 0), 1),
            Err(AttrError::PagesFull(4))
        );
        w.reset();
        assert_eq!(w.attributes.page_count(), 0);
    }
}
