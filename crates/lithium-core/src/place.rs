//! Placing pieces:
//! [`crate::CommandKind::Place`] lays a registered [`Pattern`] (masonry
//! bricks, stones, planks, panes, or a game's own) at a fixed-point
//! anchor, turned about the vertical axis by an integer yaw.
//!
//! Applying one: the pattern says, in its own frame, which piece or joint
//! each point is in; core turns every candidate voxel centre into that
//! frame with integer maths ([`rotate`]), so every machine writes the
//! same voxels. Pieces get the lowest piece colour 1-7 no touching piece
//! (old or new) uses, joints colour 0, every written voxel the built bit.
//! The overlap mode decides what happens to solid voxels in the way. The
//! command is refused whole, never half applied: an unloaded chunk, a
//! solid voxel under `Refuse`, a piece no colour is left for, a full
//! pool. One [`PlacementRecord`] (P10) remembers the pose for snapping;
//! it is undone, redone and saved with the voxels and deleted when none
//! of its piece voxels remain.
//!
//! Applying reports the materials written and replaced ([`MaterialUse`],
//! the hook a survival mode reads); [`crate::World::place_preview`] gives
//! the same counts without writing, and refuses a placement that would
//! overlap an object or a caller's moving box (the player, a mob). That
//! check reads physics state, which is the authority's, so it runs where
//! the authority accepts a placement, not in
//! [`crate::World::apply_command`]: every peer applies what the authority
//! accepted.
//!
//! [`crate::CommandKind::RemovePiece`] takes one piece out again (its
//! colour region within its record's piece box), leaving the joints.

use glam::{I64Vec3, IVec3};

mod apply;
pub mod families;
pub mod file;
pub mod pattern;
mod raster;
pub mod records;
mod remove;
pub mod rotate;
mod undo;

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod tests_big;
#[cfg(test)]
mod tests_records;

pub use apply::PlacePreview;
pub use pattern::{
    Cell, LocalBox, Pattern, PatternRegistry, PatternRegistryError, SharedPattern, Slot, SlotKind,
    piece_boxes,
};
pub use records::{PlacementPatch, PlacementRecord, Placements};

/// Material slots a [`PlaceCommand`] carries.
pub const MAX_PATTERN_MATERIALS: usize = 4;
/// Integer extent parameters a [`PlaceCommand`] carries.
pub const MAX_EXTENT: usize = 3;
/// Largest local bounds of one placement on any axis, voxels (keeps the
/// fixed-point products far inside `i64`; 128 m).
pub const MAX_PLACE_VOXELS: i32 = 2048;

/// What a placement does to solid voxels in its way (a player setting,
/// part of the command because it changes the result). Ground cover
/// ([`crate::materials::MaterialRegistry::replaceable`]) and flowing
/// liquids count as air in every mode: foliage is written over, water is
/// displaced (the water simulation books it from the journal).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Overlap {
    /// Any solid voxel under the placement refuses it.
    #[default]
    Refuse,
    /// Only air (and foliage, water) voxels are written; solids stay as
    /// they are.
    FillAir,
    /// Every voxel is written, the old bytes replaced.
    Overwrite,
}

impl Overlap {
    /// The codec's byte.
    pub fn to_u8(self) -> u8 {
        self as u8
    }

    /// From the codec's byte.
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Overlap::Refuse,
            1 => Overlap::FillAir,
            2 => Overlap::Overwrite,
            _ => return None,
        })
    }
}

/// A placement's pose: where the pattern's local origin goes and its yaw.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PlacePose {
    /// Global position of the local origin, 1/256 voxel (as edits).
    pub anchor: I64Vec3,
    /// Turns/65536 about +Y, counter-clockwise seen from above.
    pub yaw: u16,
}

/// [`crate::CommandKind::Place`]: lay a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlaceCommand {
    /// Pattern id in [`crate::World::patterns`] (saved and recorded by
    /// name).
    pub pattern: u16,
    /// Global position of the pattern's local origin, 1/256 voxel.
    pub anchor: I64Vec3,
    /// Turns/65536 about +Y (the vertical axis only).
    pub yaw: u16,
    /// The pattern's integer parameters (a wall's length and courses in
    /// bricks, a pane's size in voxels; see each family).
    pub extent: [i32; MAX_EXTENT],
    /// Material per slot of the pattern (ids; by name in saves through
    /// the material table). Unused slots 0.
    pub materials: [u8; MAX_PATTERN_MATERIALS],
    /// Shape seed for patterns that use one (stone cells).
    pub seed: u32,
    /// What happens to solid voxels in the way.
    pub overlap: Overlap,
    /// The placement record's serial, from
    /// [`crate::World::allocate_placement_serial`].
    pub serial: u64,
}

impl PlaceCommand {
    /// The pose.
    pub fn pose(&self) -> PlacePose {
        PlacePose {
            anchor: self.anchor,
            yaw: self.yaw,
        }
    }
}

/// [`crate::CommandKind::RemovePiece`]: remove the piece holding a voxel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RemovePiece {
    /// A voxel of the piece (global level 0).
    pub voxel: IVec3,
}

/// Why a placement or piece removal was refused (besides an unloaded
/// chunk or a full pool).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum PlaceRefusal {
    /// `Refuse` mode found a solid voxel under the placement.
    #[error("a solid voxel is in the way")]
    Occupied,
    /// A piece touches pieces of all seven colours.
    #[error("no piece colour is free for a piece")]
    NoColour,
    /// The placement would write no piece voxel (everything in its way
    /// under `FillAir`, or no voxel centre inside it).
    #[error("nothing to place")]
    Nothing,
    /// It overlaps a physics object (by serial).
    #[error("object {0} is in the way")]
    Object(u64),
    /// It overlaps the caller's moving box with this index (the player,
    /// a mob).
    #[error("mover {0} is in the way")]
    Mover(u32),
    /// The voxel is not part of a placed piece.
    #[error("not a placed piece")]
    NotAPiece,
    /// A placement record with this serial exists.
    #[error("placement serial {0} is already in use")]
    SerialInUse(u64),
}

/// Materials a command used: the hook a survival mode reads (no
/// inventory logic in the engine). Lists are `(material, voxels)` sorted
/// by material.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct MaterialUse {
    /// Voxels written, by the material written.
    pub written: Vec<(u8, u32)>,
    /// Voxels that held a solid material and no longer do, by the old
    /// material: overwritten by a placement, or recovered by
    /// [`crate::CommandKind::RemovePiece`].
    pub replaced: Vec<(u8, u32)>,
    /// Ground cover a placement wrote over, by the old material (grass
    /// blades, flowers: [`crate::materials::MaterialRegistry::replaceable`]).
    pub foliage: Vec<(u8, u32)>,
    /// Liquid voxels a placement covered, by the liquid: the water
    /// simulation displaces their water from the journal, it is not
    /// destroyed.
    pub displaced: Vec<(u8, u32)>,
}

/// Placements the world keeps marked as not yet seen by a
/// water tick at most (oldest dropped first: only a world without a water
/// simulation ever reaches it). See [`crate::World::mark_placements_taken`].
pub(crate) const MAX_UNTAKEN_PLACEMENTS: usize = 1 << 16;

impl MaterialUse {
    /// Total voxels written.
    pub fn written_total(&self) -> u32 {
        self.written.iter().map(|w| w.1).sum()
    }

    /// Total solid voxels replaced.
    pub fn replaced_total(&self) -> u32 {
        self.replaced.iter().map(|w| w.1).sum()
    }

    /// Lists from per-material counts.
    pub(crate) fn from_counts(
        written: &[u32; 256],
        replaced: &[u32; 256],
        foliage: &[u32; 256],
        displaced: &[u32; 256],
    ) -> Self {
        let list = |c: &[u32; 256]| {
            c.iter()
                .enumerate()
                .filter(|(_, n)| **n > 0)
                .map(|(m, n)| (m as u8, *n))
                .collect()
        };
        Self {
            written: list(written),
            replaced: list(replaced),
            foliage: list(foliage),
            displaced: list(displaced),
        }
    }
}
