//! Stones: Voronoi cells clipped to the placement's box, mortared or dry.
//! The cells are the integer fracture field
//! ([`crate::destruct::fracture::cell_at`]) in the pattern's local
//! voxels, seeded by the command, so the same seed lays the same stones.
//!
//! Extent: `[length, height, depth]` in voxels. With mortar, a voxel
//! whose second-nearest cell point is almost as near as its nearest
//! (`F2² − F1² <= mortar · cell`) is joint: walls about `mortar` voxels
//! thick. Dry stones touch, and a thick dry volume can run out of piece
//! colours (the placement is then refused).

use glam::IVec3;

use super::{FX, ceil_div, floor_div, size_ok};
use crate::destruct::fracture::cell_at;
use crate::place::pattern::{Cell, LocalBox, Pattern, Slot, SlotKind};
use crate::place::{MAX_PATTERN_MATERIALS, PlaceCommand};

/// Salt between the command's seed and the cell field.
const SALT: u32 = 0x5701_7E5D;
/// Smallest and largest cell edge, voxels (the fracture field's range).
const MIN_CELL: i32 = 2;
const MAX_CELL: i32 = 64;

/// A stone pattern (material slots: 0 stone, 1 mortar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stone {
    /// Pattern name.
    pub name: String,
    /// Cell edge in voxels (about the stones' size).
    pub cell: i32,
    /// Joint thickness in voxels (0: dry).
    pub mortar: i32,
    /// Default materials: stone, mortar.
    pub materials: [u8; MAX_PATTERN_MATERIALS],
}

impl Stone {
    /// Grid cells per axis in the piece index.
    fn grid(&self, place: &PlaceCommand) -> IVec3 {
        let e = IVec3::from_array(place.extent);
        IVec3::new(
            ceil_div(e.x, self.cell),
            ceil_div(e.y, self.cell),
            ceil_div(e.z, self.cell),
        ) + 2
    }

    fn seed(place: &PlaceCommand) -> u32 {
        place.seed ^ SALT
    }
}

impl Pattern for Stone {
    fn name(&self) -> &str {
        &self.name
    }

    fn material_slots(&self) -> usize {
        2
    }

    fn default_materials(&self) -> [u8; MAX_PATTERN_MATERIALS] {
        self.materials
    }

    fn check(&self, place: &PlaceCommand) -> Result<(), &'static str> {
        if !(MIN_CELL..=MAX_CELL).contains(&self.cell) {
            return Err("stone: cell edge out of range");
        }
        if !place.extent.iter().all(|&e| size_ok(e as i64)) {
            return Err("stone: extent out of range");
        }
        Ok(())
    }

    fn bounds(&self, place: &PlaceCommand) -> LocalBox {
        LocalBox::new(IVec3::ZERO, IVec3::from_array(place.extent))
    }

    fn classify(&self, place: &PlaceCommand, p: IVec3) -> Cell {
        let q = IVec3::new(floor_div(p.x, FX), floor_div(p.y, FX), floor_div(p.z, FX));
        let hit = cell_at(Self::seed(place), self.cell as u16, q);
        if self.mortar > 0 && hit.gap <= (self.mortar * self.cell) as i64 {
            return Cell::Joint { slot: 1 };
        }
        let g = self.grid(place);
        let c = hit.cell + 1;
        Cell::Piece {
            piece: (c.x + g.x * (c.y + g.y * c.z)) as u32,
            slot: 0,
            grain: 0,
        }
    }

    fn piece_box(&self, place: &PlaceCommand, piece: u32) -> Option<LocalBox> {
        let g = self.grid(place);
        let i = piece as i32;
        if i >= g.x * g.y * g.z {
            return None;
        }
        let cell = IVec3::new(i % g.x, i / g.x % g.y, i / (g.x * g.y)) - 1;
        // A voxel's cell point is among its grid cell's 27 neighbours.
        let b = LocalBox::new((cell - 1) * self.cell, (cell + 2) * self.cell)
            .intersect(&self.bounds(place));
        (!b.is_empty()).then_some(b)
    }

    /// At least one cell on every axis, so a wall dragged in a plane
    /// gets a cell's depth.
    fn drag_extent(&self, size: IVec3) -> [i32; 3] {
        size.max(IVec3::splat(self.cell)).to_array()
    }

    fn next_slots(&self, place: &PlaceCommand, out: &mut Vec<Slot>) {
        let [x, y, _] = place.extent;
        out.push(Slot {
            kind: SlotKind::Next,
            offset: IVec3::new(x * FX, 0, 0),
        });
        out.push(Slot {
            kind: SlotKind::Previous,
            offset: IVec3::new(-x * FX, 0, 0),
        });
        out.push(Slot {
            kind: SlotKind::Above,
            offset: IVec3::new(0, y * FX, 0),
        });
    }
}
