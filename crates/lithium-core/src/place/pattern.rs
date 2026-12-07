//! The [`Pattern`] trait and the world's [`PatternRegistry`] (building
//! framework "Placement"): a pattern describes a placement in its own
//! local frame (which piece or joint a local point is in), and core
//! rotates, voxelises, colours and writes it. Modelled on
//! [`crate::structure::StructureRasteriser`]: registered on the world
//! before the first step, ids are registration order, saves and
//! recordings name patterns by name.

use std::sync::Arc;

use glam::IVec3;
use thiserror::Error;

use super::{MAX_PATTERN_MATERIALS, PlaceCommand};

/// What a pattern-local point is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cell {
    /// Nothing: the voxel is not written.
    Empty,
    /// A joint between pieces (mortar, a window's came): written with
    /// the command's material in `slot`, piece colour 0.
    Joint {
        /// Material slot (index into [`PlaceCommand::materials`]).
        slot: u8,
    },
    /// Part of a piece.
    Piece {
        /// The piece's index in the placement (stable for a command, not
        /// necessarily dense).
        piece: u32,
        /// Material slot.
        slot: u8,
        /// Grain in the pattern's frame: 0 none, `1..=13` an axis of the
        /// structure byte's table (`destruct/grain.rs`); core turns it by
        /// the yaw.
        grain: u8,
    },
}

/// A box of pattern-local voxels, `[min, max)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalBox {
    /// Min corner (inclusive).
    pub min: IVec3,
    /// Max corner (exclusive).
    pub max: IVec3,
}

impl LocalBox {
    /// The box `[min, max)`.
    pub const fn new(min: IVec3, max: IVec3) -> Self {
        Self { min, max }
    }

    /// Whether it holds no voxel.
    pub fn is_empty(&self) -> bool {
        self.max.cmple(self.min).any()
    }

    /// The part of it inside `other`.
    pub fn intersect(&self, other: &LocalBox) -> LocalBox {
        LocalBox::new(self.min.max(other.min), self.max.min(other.max))
    }
}

/// Where a snap may put the next placement, relative to a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SlotKind {
    /// Continue along the pattern's length (+x): the next brick or
    /// stretch of the course, the next pane.
    Next,
    /// The other way along (−x).
    Previous,
    /// On top, with the bond's offset for that course (+y).
    Above,
    /// Beside, across the pattern (+z): the next plank of a floor.
    Beside,
}

/// A next slot in the pattern's local frame: the anchor offset (fixed
/// point, 1/256 voxel) of a placement with the same extent and yaw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot {
    /// Which slot.
    pub kind: SlotKind,
    /// Local anchor offset, 1/256 voxel.
    pub offset: IVec3,
}

/// A family of placements (masonry, stone, plank, pane, or a game's own).
/// Every method is a pure function of the command and the pattern's own
/// parameters, in integers, so every machine places the same voxels.
pub trait Pattern: Send + Sync + std::fmt::Debug {
    /// Stable name (saves and recordings store it).
    fn name(&self) -> &str;
    /// Number of material slots the pattern uses (at most
    /// [`MAX_PATTERN_MATERIALS`]).
    fn material_slots(&self) -> usize;
    /// The pack's default material per slot (0 for unused slots).
    fn default_materials(&self) -> [u8; MAX_PATTERN_MATERIALS];
    /// Whether the command's extent is one this pattern can place;
    /// `Err` names what is wrong.
    fn check(&self, place: &PlaceCommand) -> Result<(), &'static str>;
    /// The local box every written voxel lies in (voxels).
    fn bounds(&self, place: &PlaceCommand) -> LocalBox;
    /// What the local point `p` (1/256 voxel, a voxel centre turned into
    /// the pattern frame) is. Called only for points inside
    /// [`Pattern::bounds`].
    fn classify(&self, place: &PlaceCommand, p: IVec3) -> Cell;
    /// A local box holding every voxel of piece `piece` (for removing
    /// one piece; `None` for an index the command has no piece for).
    fn piece_box(&self, place: &PlaceCommand, piece: u32) -> Option<LocalBox>;
    /// The poses a snap offers next to a placement of `place`.
    fn next_slots(&self, place: &PlaceCommand, out: &mut Vec<Slot>);
    /// The extent of the smallest placement whose local bounds cover
    /// `size` voxels (x along, y up, z across, each at least 1), in the
    /// pattern's units: what a building tool's drag lays. The default
    /// takes the size as the extent.
    fn drag_extent(&self, size: IVec3) -> [i32; 3] {
        size.max(IVec3::ONE).to_array()
    }
}

/// The pieces `place` would hold and each one's local box (clipped to the
/// bounds), sorted by piece: every voxel centre of the bounds classified,
/// so call it when the command changes, not per frame (a building
/// tool's preview outlines). At most `max` pieces.
pub fn piece_boxes(
    pattern: &dyn Pattern,
    place: &PlaceCommand,
    max: usize,
    out: &mut Vec<(u32, LocalBox)>,
) {
    out.clear();
    let b = pattern.bounds(place);
    if b.is_empty() || (b.max - b.min).max_element() > super::MAX_PLACE_VOXELS {
        return;
    }
    let mut ids = Vec::new();
    for z in b.min.z..b.max.z {
        for y in b.min.y..b.max.y {
            for x in b.min.x..b.max.x {
                let p = IVec3::new(x, y, z) * 256 + 128;
                if let Cell::Piece { piece, .. } = pattern.classify(place, p) {
                    ids.push(piece);
                }
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    for piece in ids.into_iter().take(max) {
        if let Some(pb) = pattern.piece_box(place, piece) {
            out.push((piece, pb.intersect(&b)));
        }
    }
}

/// A shared pattern, as the registry holds it.
pub type SharedPattern = Arc<dyn Pattern>;

/// Why a pattern could not be registered.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum PatternRegistryError {
    /// The registry closed at the first step.
    #[error("pattern {0:?} registered after the first step")]
    Closed(String),
    /// The name is taken.
    #[error("pattern {0:?} registered twice")]
    Duplicate(String),
    /// More than `u16::MAX` patterns.
    #[error("too many patterns")]
    Full,
    /// Uses more material slots than a command carries.
    #[error("pattern {0:?} uses more than {MAX_PATTERN_MATERIALS} materials")]
    TooManyMaterials(String),
}

/// The world's patterns ([`crate::World::patterns`]), in registration
/// order (the index is the id a [`PlaceCommand`] carries).
#[derive(Clone, Default)]
pub struct PatternRegistry {
    patterns: Vec<SharedPattern>,
    closed: bool,
}

impl std::fmt::Debug for PatternRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PatternRegistry")
            .field("table", &self.table())
            .field("closed", &self.closed)
            .finish()
    }
}

impl PatternRegistry {
    /// Add `pattern`; returns its id.
    pub fn register(
        &mut self,
        pattern: impl Pattern + 'static,
    ) -> Result<u16, PatternRegistryError> {
        self.register_arc(Arc::new(pattern))
    }

    /// Add a shared pattern; returns its id.
    pub fn register_arc(&mut self, pattern: SharedPattern) -> Result<u16, PatternRegistryError> {
        let name = pattern.name().to_owned();
        if self.closed {
            return Err(PatternRegistryError::Closed(name));
        }
        if self.id_of(&name).is_some() {
            return Err(PatternRegistryError::Duplicate(name));
        }
        if pattern.material_slots() > MAX_PATTERN_MATERIALS {
            return Err(PatternRegistryError::TooManyMaterials(name));
        }
        let id = u16::try_from(self.patterns.len()).map_err(|_| PatternRegistryError::Full)?;
        self.patterns.push(pattern);
        Ok(id)
    }

    /// The pattern with id `id`.
    pub fn get(&self, id: u16) -> Option<&SharedPattern> {
        self.patterns.get(id as usize)
    }

    /// The id of the pattern called `name`.
    pub fn id_of(&self, name: &str) -> Option<u16> {
        self.patterns
            .iter()
            .position(|p| p.name() == name)
            .map(|i| i as u16)
    }

    /// `(id, name)` of every pattern (what recordings store).
    pub fn table(&self) -> Vec<(u16, String)> {
        self.patterns
            .iter()
            .enumerate()
            .map(|(i, p)| (i as u16, p.name().to_owned()))
            .collect()
    }

    /// Number of patterns.
    pub fn len(&self) -> usize {
        self.patterns.len()
    }

    /// Whether none is registered.
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Refuse further registration.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Whether [`PatternRegistry::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// A command placing pattern `name` with its default materials (the
    /// authority's builder; record serial from
    /// [`crate::World::allocate_placement_serial`]).
    pub fn command(
        &self,
        name: &str,
        pose: super::PlacePose,
        extent: [i32; 3],
    ) -> Option<PlaceCommand> {
        let id = self.id_of(name)?;
        let p = self.get(id)?;
        Some(PlaceCommand {
            pattern: id,
            anchor: pose.anchor,
            yaw: pose.yaw,
            extent,
            materials: p.default_materials(),
            seed: 0,
            overlap: super::Overlap::Refuse,
            serial: 0,
        })
    }

    /// Map pattern ids in `commands` from a recording's `table` to this
    /// registry's, by name (place commands and the records restores
    /// carry). Fails with the first name this registry lacks.
    pub fn map_recorded(
        &self,
        table: &[(u16, String)],
        commands: &mut [(u64, crate::command::Command)],
    ) -> Result<(), String> {
        use crate::command::CommandKind;
        let mut map = std::collections::BTreeMap::new();
        for (id, name) in table {
            let cur = self.id_of(name).ok_or_else(|| name.clone())?;
            map.insert(*id, cur);
        }
        let get = |id: u16| {
            map.get(&id)
                .copied()
                .ok_or_else(|| format!("pattern id {id}"))
        };
        for (_, c) in commands {
            match &mut c.kind {
                CommandKind::Place(p) => p.pattern = get(p.pattern)?,
                CommandKind::Restore(r) => {
                    for patch in &mut r.placements {
                        if let Some(rec) = &mut patch.record {
                            rec.pattern = get(rec.pattern)?;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
