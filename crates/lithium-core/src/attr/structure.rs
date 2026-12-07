//! The structure layer (world-model.md §11): one CPU-only byte per level 0
//! voxel that says more than its material: its grain, which piece it
//! belongs to, and whether a player placed it.
//!
//! Not to be confused with [`crate::structure`] (the rasterisers that
//! grow trees): this is per-voxel data, an [`AttributeLayer<u8>`] keyed
//! by global level 0 storage-brick coordinate with pages only where a
//! byte is non-zero. Nothing renders it, so it has no GPU page.
//!
//! Rules that keep it consistent with the voxels:
//! - an air voxel has byte 0: a store that turns a voxel to air clears
//!   its byte, and a page whose bytes are all zero is freed;
//! - a storage brick collapsing to a uniform reference keeps its page
//!   (the byte is independent of how the material is stored);
//! - setting a byte marks the voxel's chunk edited, so the layer always
//!   travels with the edited-chunk store: a stashed chunk carries its
//!   pages in [`PackedChunk::structure`], reinserting it brings them
//!   back, and saves write them with the chunk record;
//! - a voxel that becomes another material keeps only its built bit,
//!   whoever writes it (rules such as fire, grass and reactions, the
//!   settle, brushes): colour and grain describe the old material's piece
//!   (decided); a piece voxel becomes *residue* instead (built, colour 0,
//!   grain field [`StructureByte::RESIDUE`]), so the load check can tell
//!   burnt pieces from a brush's solid; granular material a destroy
//!   settles, and what remnants deposit, lands natural;
//! - undo snapshots carry the pages of the storage bricks they snapshot
//!   ([`crate::command::BrickPatch::structure`]) and restore them exactly.

use glam::IVec3;
use thiserror::Error;

use super::{AttributeLayer, BrickKey};
use crate::brick::{Brick, zero_bytes};
use crate::consts::{BRICK_VOXELS, brick_index_v};
use crate::coords::split_voxel;
use crate::world::World;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_rewrite;

/// One voxel's structure byte: grain in bits 0-3, piece colour in bits
/// 4-6, built in bit 7.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StructureByte(pub u8);

impl StructureByte {
    /// Natural voxel: no grain, not a piece, not built.
    pub const NONE: Self = Self(0);
    /// Bits of the grain field: 0 none, `1..=GRAIN_AXES` the axis (the
    /// index in `destruct/grain.rs`'s `AXES` table plus one).
    pub const GRAIN_MASK: u8 = 0x0F;
    /// Number of grain axes.
    pub const GRAIN_AXES: u8 = 13;
    /// Shift of the piece colour field.
    pub const COLOUR_SHIFT: u32 = 4;
    /// Bits of the piece colour field: 0 not a piece (terrain, mortar),
    /// `1..=MAX_COLOUR` a piece. Touching pieces never share a colour.
    pub const COLOUR_MASK: u8 = 0x70;
    /// Highest piece colour.
    pub const MAX_COLOUR: u8 = 7;
    /// The built bit: a player placed this voxel.
    pub const BUILT: u8 = 0x80;
    /// Grain-field value of *residue*: a piece voxel a rule turned into
    /// another material (a burnt plank's embers and charcoal), always
    /// with colour 0 and built. Residue is not an axis, and the piece
    /// load check never counts it as ground.
    pub const RESIDUE: u8 = 0x0F;
    /// The whole byte of a residue voxel.
    pub const RESIDUE_BYTE: Self = Self(Self::BUILT | Self::RESIDUE);

    /// A byte from its fields; `None` if `grain` is above
    /// [`StructureByte::GRAIN_AXES`] or `colour` above
    /// [`StructureByte::MAX_COLOUR`].
    pub const fn new(grain: u8, colour: u8, built: bool) -> Option<Self> {
        if grain > Self::GRAIN_AXES || colour > Self::MAX_COLOUR {
            return None;
        }
        let b = if built { Self::BUILT } else { 0 };
        Some(Self(grain | colour << Self::COLOUR_SHIFT | b))
    }

    /// The grain axis (0 none).
    pub const fn grain(self) -> u8 {
        self.0 & Self::GRAIN_MASK
    }

    /// The grain axis as a direction (unnormalised; `None` without
    /// grain): the structure inspector's readout.
    pub fn grain_axis(self) -> Option<glam::IVec3> {
        let g = self.grain();
        (1..=Self::GRAIN_AXES)
            .contains(&g)
            .then(|| crate::destruct::grain::AXES[g as usize - 1])
    }

    /// The grain field of the axis nearest direction `d` (0 for a zero
    /// vector): what a growing tree writes into its wood. Integer maths,
    /// the lower axis on a tie, so every machine picks the same.
    pub fn grain_of(d: glam::IVec3) -> u8 {
        let d = d.as_i64vec3();
        let mut best = (0i64, 0u8);
        for (i, a) in crate::destruct::grain::AXES.iter().enumerate() {
            let a = a.as_i64vec3();
            let dot = d.dot(a);
            // dot² / |a|², over the common denominator 6.
            let score = dot * dot * (6 / a.length_squared());
            if score > best.0 {
                best = (score, i as u8 + 1);
            }
        }
        best.1
    }

    /// The piece colour (0 not a piece).
    pub const fn colour(self) -> u8 {
        (self.0 & Self::COLOUR_MASK) >> Self::COLOUR_SHIFT
    }

    /// Whether the voxel is residue of a piece
    /// ([`StructureByte::RESIDUE`]).
    pub const fn is_residue(self) -> bool {
        self.0 == Self::RESIDUE_BYTE.0
    }

    /// Whether a player placed the voxel.
    pub const fn is_built(self) -> bool {
        self.0 & Self::BUILT != 0
    }

    /// This byte with the built bit set to `built`.
    pub const fn with_built(self, built: bool) -> Self {
        if built {
            Self(self.0 | Self::BUILT)
        } else {
            Self(self.0 & !Self::BUILT)
        }
    }
}

/// A level 0 storage brick's structure page as a packed chunk carries it
/// (the edited store, saves).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructurePage {
    /// Brick index in the chunk (`x + y*8 + z*64`).
    pub brick: u16,
    /// One structure byte per voxel; not all zero.
    pub bytes: Box<[u8; BRICK_VOXELS]>,
}

/// Why a structure byte could not be set. Nothing changed.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum StructureError {
    /// The voxel's level 0 chunk is outside the window or not loaded.
    #[error("the voxel's level 0 chunk is not loaded")]
    Unloaded,
    /// The voxel is air (air voxels have byte 0).
    #[error("the voxel is air")]
    Air,
}

/// The world's structure layer ([`World::structure_layer`]): level 0
/// only, pages keyed by global storage-brick coordinate, a page only
/// where some byte is non-zero.
#[derive(Debug, Clone)]
pub struct StructureLayer {
    layer: AttributeLayer<u8>,
}

impl Default for StructureLayer {
    fn default() -> Self {
        Self {
            layer: AttributeLayer::new("structure"),
        }
    }
}

impl StructureLayer {
    /// The byte of global level 0 voxel `v` (0 where there is no page).
    pub fn get(&self, v: IVec3) -> StructureByte {
        let i = brick_index_v((v & 7).as_uvec3());
        StructureByte(self.layer.get(v >> 3i32, i).copied().unwrap_or(0))
    }

    /// The page of storage brick `key`, if any byte in it is non-zero.
    pub fn page(&self, key: BrickKey) -> Option<&[u8; BRICK_VOXELS]> {
        self.layer.page(key)
    }

    /// Number of pages.
    pub fn len(&self) -> usize {
        self.layer.len()
    }

    /// True if no voxel has a non-zero byte.
    pub fn is_empty(&self) -> bool {
        self.layer.is_empty()
    }

    /// The pages in key order (chunk z, y, x, then brick index).
    pub fn iter(&self) -> impl Iterator<Item = (BrickKey, &[u8; BRICK_VOXELS])> + '_ {
        self.layer.iter()
    }

    /// The pages of chunk `chunk`'s bricks, in brick index order.
    pub(crate) fn pages_in(
        &self,
        chunk: IVec3,
    ) -> impl Iterator<Item = (BrickKey, &[u8; BRICK_VOXELS])> + '_ {
        self.layer.chunk_pages(chunk)
    }

    /// Set voxel `i` of brick `key`; frees the page if it becomes all
    /// zero. Returns whether the byte changed.
    fn set(&mut self, key: BrickKey, i: usize, byte: u8) -> bool {
        let old = self.layer.get(key, i).copied().unwrap_or(0);
        if old == byte {
            return false;
        }
        self.layer.set(key, i, byte);
        if byte == 0 {
            self.free_if_zero(key);
        }
        true
    }

    fn free_if_zero(&mut self, key: BrickKey) {
        if self
            .layer
            .page(key)
            .is_some_and(|p| p.iter().all(|&b| b == 0))
        {
            self.layer.remove(key);
        }
    }

    /// Set the voxels of brick `key` in `mask` (bit `i` of word `i >> 6`)
    /// to exactly [`StructureByte::BUILT`]: a brush placed them.
    pub(crate) fn place_built(&mut self, key: BrickKey, mask: &[u64; 8]) {
        if *mask == [0; 8] {
            return;
        }
        let page = self.layer.page_mut(key);
        for (i, b) in page.iter_mut().enumerate() {
            if mask[i >> 6] >> (i & 63) & 1 != 0 {
                *b = StructureByte::BUILT;
            }
        }
    }

    /// Set the voxels of brick `key` where `mask` is true to `bytes`
    /// (the stamp of an object; the caller writes only solid voxels).
    /// Frees the page if it becomes all zero. Returns whether a byte
    /// changed.
    pub(crate) fn write_masked(
        &mut self,
        key: BrickKey,
        mask: &[bool; BRICK_VOXELS],
        bytes: &[u8; BRICK_VOXELS],
    ) -> bool {
        let any = mask.iter().zip(bytes).any(|(&m, &b)| m && b != 0);
        if !any && !self.layer.contains(key) {
            return false;
        }
        let page = self.layer.page_mut(key);
        let mut changed = false;
        for ((p, &m), &b) in page.iter_mut().zip(mask).zip(bytes) {
            if m && *p != b {
                *p = b;
                changed = true;
            }
        }
        self.free_if_zero(key);
        changed
    }

    /// Clear the bytes of brick `key` in `mask` (bit `i` of word
    /// `i >> 6`); frees the page if nothing is left.
    pub(crate) fn clear_masked(&mut self, key: BrickKey, mask: &[u64; 8]) {
        if *mask == [0; 8] || !self.layer.contains(key) {
            return;
        }
        let page = self.layer.page_mut(key);
        for (i, b) in page.iter_mut().enumerate() {
            if mask[i >> 6] >> (i & 63) & 1 != 0 {
                *b = 0;
            }
        }
        self.free_if_zero(key);
    }

    /// Follow a rewrite of brick `key` from `old` to `new`: a voxel that
    /// became air loses its byte (rule 1); one that became another
    /// material keeps only its built bit (a burnt plank is no longer a
    /// piece and has no grain, but a player still put it there), and a
    /// piece voxel or residue becomes residue
    /// ([`StructureByte::RESIDUE_BYTE`]: the load check must not stand a
    /// structure on it). Frees the page if nothing is left.
    pub(crate) fn follow_rewrite(&mut self, key: BrickKey, old: &Brick, new: &Brick) {
        if new.is_empty() {
            self.layer.remove(key);
            return;
        }
        // One lookup of the page (a burning bed rewrites 3,600 a tick).
        let Some(page) = self.layer.existing_page_mut(key) else {
            return;
        };
        let rows = page
            .as_chunks_mut::<8>()
            .0
            .iter_mut()
            .zip(new.voxels.as_chunks::<8>().0)
            .zip(old.voxels.as_chunks::<8>().0);
        for ((bytes, new_row), old_row) in rows {
            // A row of 8 voxels at a time (a burning bed rewrites a few
            // voxels of most rows): air clears its bytes, and only the
            // voxels whose material changed are looked at one by one.
            let (n, o) = (u64::from_le_bytes(*new_row), u64::from_le_bytes(*old_row));
            let b = u64::from_le_bytes(*bytes);
            let air = zero_bytes(n);
            if n == o && air & !zero_bytes(b) == 0 {
                continue;
            }
            let mut out = b & !((air >> 7) * 0xFF);
            let mut rewritten = !zero_bytes(n ^ o) & !air & 0x8080_8080_8080_8080;
            while rewritten != 0 {
                let k = rewritten.trailing_zeros() as usize / 8;
                rewritten &= rewritten - 1;
                let byte = StructureByte(bytes[k]);
                let kept = if byte.colour() != 0 || byte.is_residue() {
                    StructureByte::RESIDUE_BYTE.0
                } else {
                    byte.0 & StructureByte::BUILT
                };
                out = (out & !(0xFF << (8 * k))) | (kept as u64) << (8 * k);
            }
            *bytes = out.to_le_bytes();
        }
        if page
            .as_chunks::<8>()
            .0
            .iter()
            .all(|r| u64::from_ne_bytes(*r) == 0)
        {
            self.layer.remove(key);
        }
    }

    /// Clear the bytes of brick `key` where `brick` is air (rule 1);
    /// frees the page if nothing is left.
    pub(crate) fn clear_air(&mut self, key: BrickKey, brick: &Brick) {
        if !self.layer.contains(key) {
            return;
        }
        if brick.is_empty() {
            self.layer.remove(key);
            return;
        }
        let page = self.layer.page_mut(key);
        for (b, &m) in page.iter_mut().zip(&brick.voxels) {
            if m == 0 {
                *b = 0;
            }
        }
        self.free_if_zero(key);
    }

    /// Make brick `key`'s page exactly `page` (`None` or all zero: no
    /// page). Returns whether anything changed.
    pub(crate) fn put_page(&mut self, key: BrickKey, page: Option<&[u8; BRICK_VOXELS]>) -> bool {
        let page = page.filter(|p| p.iter().any(|&b| b != 0));
        if self.layer.page(key) == page {
            return false;
        }
        match page {
            Some(p) => *self.layer.page_mut(key) = *p,
            None => {
                self.layer.remove(key);
            }
        }
        true
    }

    /// The pages of level 0 chunk `chunk`, in brick index order.
    pub fn chunk_pages(&self, chunk: IVec3) -> Vec<StructurePage> {
        self.layer
            .chunk_pages(chunk)
            .map(|(k, p)| StructurePage {
                brick: brick_index_v((k & 7).as_uvec3()) as u16,
                bytes: Box::new(*p),
            })
            .collect()
    }

    /// Install a packed chunk's pages for level 0 chunk `chunk` (its
    /// previous pages must have been dropped).
    pub(crate) fn install_chunk(&mut self, chunk: IVec3, pages: &[StructurePage]) {
        for p in pages {
            let key = World::brick_key(chunk, p.brick as usize);
            self.put_page(key, Some(&p.bytes));
        }
    }

    /// Drop the pages of level 0 chunk `chunk` (evicted, left the window
    /// or replaced whole; a stashed chunk took them along first).
    pub(crate) fn drop_chunk(&mut self, chunk: IVec3) {
        if !self.layer.is_empty() {
            self.layer.remove_chunk(chunk);
        }
    }

    /// Drop every page (the world was reset).
    pub(crate) fn clear(&mut self) {
        self.layer.clear();
    }
}

impl World {
    /// The structure byte of global level 0 voxel `v` (0 for air, natural
    /// voxels and unloaded chunks).
    pub fn structure(&self, v: IVec3) -> StructureByte {
        self.structure_layer.get(v)
    }

    /// Set the structure byte of global level 0 voxel `v`. The voxel's
    /// chunk must be loaded and the voxel solid (a non-zero byte on air
    /// is refused; setting 0 on air is a no-op). Marks the chunk edited
    /// when the byte changes, so it is stashed, restored and saved with
    /// its pages. A direct write like [`World::set_voxel`]: no undo, and
    /// on the command path only inside a command handler.
    pub fn set_structure(&mut self, v: IVec3, byte: StructureByte) -> Result<(), StructureError> {
        let (c, _, _) = split_voxel(v);
        if !self.level0_resident(c) {
            return Err(StructureError::Unloaded);
        }
        if self.get_voxel(0, v) == 0 {
            return if byte.0 == 0 {
                Ok(())
            } else {
                Err(StructureError::Air)
            };
        }
        let i = brick_index_v((v & 7).as_uvec3());
        if self.structure_layer.set(v >> 3i32, i, byte.0) {
            self.edited.mark(0, c);
        }
        Ok(())
    }

    /// Make storage brick `key`'s page `page` exactly, then clear any
    /// byte on an air voxel (a restore never breaks rule 1, even from a
    /// corrupt recording). Marks the chunk edited if anything changed.
    pub(crate) fn restore_structure_page(
        &mut self,
        key: BrickKey,
        page: Option<&[u8; BRICK_VOXELS]>,
    ) {
        if !self.structure_layer.put_page(key, page) {
            return;
        }
        let (c, b, _) = split_voxel(key * 8);
        let brick = self.expand_brick(self.brick_ref(0, c, brick_index_v(b)));
        self.structure_layer.clear_air(key, &brick);
        self.edited.mark(0, c);
    }
}
