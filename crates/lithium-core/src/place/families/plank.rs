//! Planks: boards side by side with a gap, the grain along their length
//! (the structure byte's grain set to the local x axis, turned by the
//! yaw).
//!
//! Extent: `[length, boards, unused]`, the length in voxels. A floor lays
//! the boards across z (thickness in y); a wall stacks them up y
//! (thickness in z). Gaps are air.

use glam::IVec3;

use super::{FX, ceil_div, floor_div, size_ok};
use crate::place::pattern::{Cell, LocalBox, Pattern, Slot, SlotKind};
use crate::place::{MAX_PATTERN_MATERIALS, PlaceCommand};

/// The structure byte's grain for the local x axis (`AXES[0]` + 1).
const GRAIN_X: u8 = 1;

/// Which way the boards run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlankLayout {
    /// Lying side by side across z: a floor or deck.
    Floor,
    /// Stacked up y: a board wall.
    Wall,
}

/// A plank pattern (material slot 0: plank).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plank {
    /// Pattern name.
    pub name: String,
    /// Board width in voxels.
    pub width: i32,
    /// Board thickness in voxels.
    pub thickness: i32,
    /// Air between boards, voxels.
    pub gap: i32,
    /// Floor or wall.
    pub layout: PlankLayout,
    /// Default materials: plank.
    pub materials: [u8; MAX_PATTERN_MATERIALS],
}

impl Plank {
    fn pitch(&self) -> i32 {
        self.width + self.gap
    }

    /// Extent across the boards, voxels.
    fn across(&self, boards: i32) -> i64 {
        boards as i64 * self.pitch() as i64 - self.gap as i64
    }

    /// The coordinate across the boards of local point or size `v`.
    fn across_of(&self, v: IVec3) -> i32 {
        match self.layout {
            PlankLayout::Floor => v.z,
            PlankLayout::Wall => v.y,
        }
    }

    /// A local vector from (length, across, thickness).
    fn local(&self, along: i32, across: i32, thick: i32) -> IVec3 {
        match self.layout {
            PlankLayout::Floor => IVec3::new(along, thick, across),
            PlankLayout::Wall => IVec3::new(along, across, thick),
        }
    }
}

impl Pattern for Plank {
    fn name(&self) -> &str {
        &self.name
    }

    fn material_slots(&self) -> usize {
        1
    }

    fn default_materials(&self) -> [u8; MAX_PATTERN_MATERIALS] {
        self.materials
    }

    fn check(&self, place: &PlaceCommand) -> Result<(), &'static str> {
        let [len, boards, _] = place.extent;
        if self.width < 1 || self.thickness < 1 || self.gap < 0 {
            return Err("plank: width and thickness at least 1, gap at least 0");
        }
        if !size_ok(len as i64) || boards < 1 || !size_ok(self.across(boards)) {
            return Err("plank: extent out of range");
        }
        Ok(())
    }

    fn bounds(&self, place: &PlaceCommand) -> LocalBox {
        let [len, boards, _] = place.extent;
        LocalBox::new(
            IVec3::ZERO,
            self.local(len, self.across(boards) as i32, self.thickness),
        )
    }

    fn classify(&self, _place: &PlaceCommand, p: IVec3) -> Cell {
        let a = self.across_of(p);
        let k = floor_div(a, self.pitch() * FX);
        if a - k * self.pitch() * FX < self.width * FX {
            Cell::Piece {
                piece: k as u32,
                slot: 0,
                grain: GRAIN_X,
            }
        } else {
            Cell::Empty
        }
    }

    fn piece_box(&self, place: &PlaceCommand, piece: u32) -> Option<LocalBox> {
        let [len, boards, _] = place.extent;
        if piece as i32 >= boards {
            return None;
        }
        let a = piece as i32 * self.pitch();
        Some(LocalBox::new(
            self.local(0, a, 0),
            self.local(len, a + self.width, self.thickness),
        ))
    }

    /// Lengths round up to a quarter metre, at least a metre; boards
    /// cover the size across.
    fn drag_extent(&self, size: IVec3) -> [i32; 3] {
        let len = (ceil_div(size.x, 4) * 4).max(16);
        let boards = ceil_div(self.across_of(size) + self.gap, self.pitch()).max(1);
        [len, boards, 0]
    }

    fn next_slots(&self, place: &PlaceCommand, out: &mut Vec<Slot>) {
        let [len, boards, _] = place.extent;
        out.push(Slot {
            kind: SlotKind::Next,
            offset: IVec3::new(len * FX, 0, 0),
        });
        out.push(Slot {
            kind: SlotKind::Previous,
            offset: IVec3::new(-len * FX, 0, 0),
        });
        let across = boards * self.pitch() * FX;
        out.push(Slot {
            kind: match self.layout {
                PlankLayout::Floor => SlotKind::Beside,
                PlankLayout::Wall => SlotKind::Above,
            },
            offset: self.local(0, across, 0),
        });
    }
}
