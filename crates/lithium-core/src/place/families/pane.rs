//! Panes: a rectangle of tiles (glass), one piece per tile, optionally
//! with joints between them (a window's lead came).
//!
//! Extent: `[width, height, unused]` in voxels. Tiles of `tile` voxels
//! repeat from the corner after a leading joint; tiles cut by the edge
//! are partial pieces. Without joints the tiles touch and take
//! alternating piece colours.

use glam::{IVec2, IVec3};

use super::{FX, ceil_div, floor_div, size_ok};
use crate::place::pattern::{Cell, LocalBox, Pattern, Slot, SlotKind};
use crate::place::{MAX_PATTERN_MATERIALS, PlaceCommand};

/// A pane pattern (material slots: 0 tile, 1 joint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    /// Pattern name.
    pub name: String,
    /// Tile width and height in voxels.
    pub tile: IVec2,
    /// Thickness in voxels.
    pub thickness: i32,
    /// Joint width in voxels (0: tiles touch).
    pub joint: i32,
    /// Default materials: tile, joint.
    pub materials: [u8; MAX_PATTERN_MATERIALS],
}

impl Pane {
    fn pitch(&self) -> IVec2 {
        self.tile + self.joint
    }

    /// Tiles per row in the piece index.
    fn columns(&self, place: &PlaceCommand) -> i32 {
        ceil_div(place.extent[0], self.pitch().x) + 1
    }

    /// The tile of a local coordinate along one axis, or `None` in a
    /// joint.
    fn tile_of(&self, v: i32, tile: i32, pitch: i32) -> Option<i32> {
        let t = v - self.joint * FX;
        if t < 0 {
            return None;
        }
        let k = floor_div(t, pitch * FX);
        (t - k * pitch * FX < tile * FX).then_some(k)
    }
}

impl Pattern for Pane {
    fn name(&self) -> &str {
        &self.name
    }

    fn material_slots(&self) -> usize {
        if self.joint > 0 { 2 } else { 1 }
    }

    fn default_materials(&self) -> [u8; MAX_PATTERN_MATERIALS] {
        self.materials
    }

    fn check(&self, place: &PlaceCommand) -> Result<(), &'static str> {
        let [w, h, _] = place.extent;
        if self.tile.min_element() < 1 || self.thickness < 1 || self.joint < 0 {
            return Err("pane: tile and thickness at least 1, joint at least 0");
        }
        if !size_ok(w as i64) || !size_ok(h as i64) {
            return Err("pane: extent out of range");
        }
        Ok(())
    }

    fn bounds(&self, place: &PlaceCommand) -> LocalBox {
        let [w, h, _] = place.extent;
        LocalBox::new(IVec3::ZERO, IVec3::new(w, h, self.thickness))
    }

    fn classify(&self, place: &PlaceCommand, p: IVec3) -> Cell {
        let pitch = self.pitch();
        match (
            self.tile_of(p.x, self.tile.x, pitch.x),
            self.tile_of(p.y, self.tile.y, pitch.y),
        ) {
            (Some(tx), Some(ty)) => Cell::Piece {
                piece: (tx + ty * self.columns(place)) as u32,
                slot: 0,
                grain: 0,
            },
            _ => Cell::Joint { slot: 1 },
        }
    }

    fn piece_box(&self, place: &PlaceCommand, piece: u32) -> Option<LocalBox> {
        let cols = self.columns(place);
        let (tx, ty) = (piece as i32 % cols, piece as i32 / cols);
        let lo = IVec2::splat(self.joint) + IVec2::new(tx, ty) * self.pitch();
        let hi = lo + self.tile;
        let b =
            LocalBox::new(lo.extend(0), hi.extend(self.thickness)).intersect(&self.bounds(place));
        (!b.is_empty()).then_some(b)
    }

    fn drag_extent(&self, size: IVec3) -> [i32; 3] {
        let p = self.pitch();
        let k = |s: i32, pitch: i32| ceil_div(s - self.joint, pitch).max(1) * pitch + self.joint;
        [k(size.x, p.x), k(size.y, p.y), 0]
    }

    fn next_slots(&self, place: &PlaceCommand, out: &mut Vec<Slot>) {
        let [w, h, _] = place.extent;
        out.push(Slot {
            kind: SlotKind::Next,
            offset: IVec3::new(w * FX, 0, 0),
        });
        out.push(Slot {
            kind: SlotKind::Previous,
            offset: IVec3::new(-w * FX, 0, 0),
        });
        out.push(Slot {
            kind: SlotKind::Above,
            offset: IVec3::new(0, h * FX, 0),
        });
    }
}
