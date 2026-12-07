//! What the seam graph reads: the world, or the world with a placement's
//! writes laid over it, so the placement preview can tell whether the
//! would-be structure stands without writing anything.

use std::collections::HashMap;

use glam::IVec3;

use super::Limits;
use super::graph::{
    BUILT_BITS, COLOUR_BITS, brick_materials, holds, supporting_of, without_residue,
};
use crate::command::restore::loaded;
use crate::consts::BRICK_VOXELS;
use crate::destruct::mask::Mask;
use crate::world::World;

/// Level 0 storage bricks as a dry run would leave them: materials and
/// structure page per global brick coordinate (looked up only, never
/// iterated).
pub(crate) type Overlay = HashMap<IVec3, ([u8; BRICK_VOXELS], [u8; BRICK_VOXELS])>;

/// The world, optionally under an [`Overlay`].
#[derive(Clone, Copy)]
pub(crate) struct Source<'a> {
    pub world: &'a World,
    pub over: Option<&'a Overlay>,
}

impl<'a> Source<'a> {
    /// The world as it is.
    pub(crate) fn of(world: &'a World) -> Self {
        Self { world, over: None }
    }

    fn laid(&self, gb: IVec3) -> Option<&'a ([u8; BRICK_VOXELS], [u8; BRICK_VOXELS])> {
        self.over.and_then(|o| o.get(&gb))
    }

    /// Whether no voxel has a structure byte.
    pub(crate) fn is_empty(&self) -> bool {
        self.world.structure_layer.is_empty() && self.over.is_none_or(|o| o.is_empty())
    }

    /// Whether brick `gb`'s chunk is loaded.
    pub(crate) fn loaded(&self, gb: IVec3) -> bool {
        loaded(self.world, 0, gb >> 3)
    }

    /// The materials of brick `gb` (loaded).
    pub(crate) fn materials(&self, gb: IVec3) -> [u8; BRICK_VOXELS] {
        match self.laid(gb) {
            Some((m, _)) => *m,
            None => brick_materials(self.world, gb),
        }
    }

    /// The structure page of brick `gb`, all zero without one.
    pub(crate) fn page(&self, gb: IVec3) -> [u8; BRICK_VOXELS] {
        match self.laid(gb) {
            Some((_, p)) => *p,
            None => self
                .world
                .structure_layer
                .page(gb)
                .copied()
                .unwrap_or([0; BRICK_VOXELS]),
        }
    }

    /// Whether brick `gb` has a structure page.
    pub(crate) fn has_page(&self, gb: IVec3) -> bool {
        match self.laid(gb) {
            Some((_, p)) => p.iter().any(|&b| b != 0),
            None => self.world.structure_layer.page(gb).is_some(),
        }
    }

    /// The supporting voxels of brick `gb` (loaded). Residue of a piece
    /// never supports.
    pub(crate) fn supporting(&self, gb: IVec3, limits: &Limits) -> Mask {
        match self.laid(gb) {
            Some((m, p)) => without_residue(supporting_of(m, limits), p),
            None => {
                let m = super::graph::supporting(self.world, gb, limits);
                match self.world.structure_layer.page(gb) {
                    Some(p) => without_residue(m, p),
                    None => m,
                }
            }
        }
    }

    /// Whether brick `gb` holds a piece or joint voxel (loaded).
    pub(crate) fn holds_structure(&self, gb: IVec3, limits: &Limits) -> bool {
        if self.over.is_some() {
            if !self.has_page(gb) || !self.loaded(gb) {
                return false;
            }
            let page = self.page(gb);
            return any_built(&page) && holds(&page, &self.materials(gb), limits);
        }
        // The page looked up once and read eight bytes at a time: a built
        // byte with a colour is a piece; without one, a joint needs a
        // built byte and a joint material in the brick's palette, so a
        // brushed fire bed (built, no colour, embers) reads no voxels.
        let Some(page) = self.world.structure_layer.page(gb) else {
            return false;
        };
        if !self.loaded(gb) {
            return false;
        }
        let (mut built, mut piece) = (0u64, 0u64);
        for w in page.as_chunks::<8>().0 {
            let w = u64::from_ne_bytes(*w);
            built |= w & BUILT_BITS;
            // Per byte, the colour bits plus 0x70 reach the top bit when
            // not zero (no carry leaves the byte).
            piece |= w & ((w & COLOUR_BITS) + COLOUR_BITS) & BUILT_BITS;
        }
        if piece != 0 {
            return true;
        }
        built != 0
            && super::graph::may_hold_mortar(self.world, gb, limits)
            && holds(page, &self.materials(gb), limits)
    }
}

/// Whether a structure page has a built voxel, eight bytes at a time.
fn any_built(page: &[u8; BRICK_VOXELS]) -> bool {
    page.as_chunks::<8>()
        .0
        .iter()
        .any(|w| u64::from_ne_bytes(*w) & BUILT_BITS != 0)
}
