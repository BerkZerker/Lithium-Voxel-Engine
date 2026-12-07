//! Masonry bricks laid in courses with a bond (8×4×4 voxels and a 1-voxel
//! mortar joint by default; both are pattern data).
//!
//! Extent: `[units along, courses, unused]`. A course is the bond's unit
//! sequence (running and stack: one stretcher; Flemish: a header, as
//! long as the brick is deep, then a stretcher) separated by head
//! joints; odd courses shift by half the sequence's pitch (stack: not at
//! all). Units cut by the wall's ends are partial pieces (bats).

use glam::IVec3;

use super::{FX, ceil_div, floor_div, size_ok};
use crate::place::pattern::{Cell, LocalBox, Pattern, Slot, SlotKind};
use crate::place::{MAX_PATTERN_MATERIALS, PlaceCommand};

/// How bricks interlock from course to course.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Bond {
    /// Stretchers, odd courses shifted by half a brick.
    Running,
    /// Stretchers, every joint lined up.
    Stack,
    /// Headers and stretchers alternating, odd courses shifted so each
    /// header sits centred on a stretcher.
    Flemish,
}

/// A masonry pattern (material slots: 0 brick, 1 mortar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Masonry {
    /// Pattern name.
    pub name: String,
    /// Brick length, height and depth in voxels.
    pub brick: IVec3,
    /// Joint thickness in voxels (0: dry, bricks touch).
    pub mortar: i32,
    /// The bond.
    pub bond: Bond,
    /// Default materials: brick, mortar.
    pub materials: [u8; MAX_PATTERN_MATERIALS],
    /// Flemish unit lengths: header (the brick's depth), stretcher.
    flemish_units: [i32; 2],
}

impl Masonry {
    /// Unit lengths of one bond period.
    fn units(&self) -> &[i32] {
        match self.bond {
            Bond::Running | Bond::Stack => std::slice::from_ref(&self.brick.x),
            Bond::Flemish => &self.flemish_units,
        }
    }

    /// Period of the unit sequence, voxels (units plus their joints).
    fn period(&self) -> i32 {
        self.units().iter().map(|u| u + self.mortar).sum()
    }

    /// Course pitch, voxels.
    fn course(&self) -> i32 {
        self.brick.y + self.mortar
    }

    /// Wall length, voxels, for `n` units.
    fn length(&self, n: i32) -> i64 {
        let u = self.units();
        (0..n.max(0) as usize)
            .map(|i| (u[i % u.len()] + self.mortar) as i64)
            .sum()
    }

    /// Shift of course `j`, fixed point.
    fn shift(&self, j: i32) -> i32 {
        match self.bond {
            Bond::Stack => 0,
            Bond::Running | Bond::Flemish => (j & 1) * self.period() * FX / 2,
        }
    }

    /// Pieces per course in the index (a bound on the units a course
    /// holds, plus the cut ones at both ends).
    fn per_course(&self, place: &PlaceCommand) -> i32 {
        self.length(place.extent[0]) as i32 + 2 * self.units().len() as i32 + 2
    }
}

impl Pattern for Masonry {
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
        let [n, c, _] = place.extent;
        if n < 1 || c < 1 {
            return Err("masonry: at least one unit and one course");
        }
        if !size_ok(self.length(n)) || !size_ok(c as i64 * self.course() as i64) {
            return Err("masonry: wall too large");
        }
        Ok(())
    }

    fn bounds(&self, place: &PlaceCommand) -> LocalBox {
        let [n, c, _] = place.extent;
        LocalBox::new(
            IVec3::ZERO,
            IVec3::new(self.length(n) as i32, c * self.course(), self.brick.z),
        )
    }

    fn classify(&self, place: &PlaceCommand, p: IVec3) -> Cell {
        let (m, py) = (self.mortar * FX, self.course() * FX);
        let j = floor_div(p.y, py);
        if p.y - j * py < m {
            return Cell::Joint { slot: 1 };
        }
        let units = self.units();
        let period = self.period() * FX;
        let t = p.x - self.shift(j) - m;
        let q = floor_div(t, period);
        let mut r = t - q * period;
        for (i, &u) in units.iter().enumerate() {
            if r < u * FX {
                let k = q * units.len() as i32 + i as i32 + units.len() as i32;
                let piece = (j * self.per_course(place) + k) as u32;
                return Cell::Piece {
                    piece,
                    slot: 0,
                    grain: 0,
                };
            }
            r -= u * FX;
            if r < m {
                return Cell::Joint { slot: 1 };
            }
            r -= m;
        }
        Cell::Joint { slot: 1 }
    }

    fn piece_box(&self, place: &PlaceCommand, piece: u32) -> Option<LocalBox> {
        let k_per = self.per_course(place);
        let (j, k) = (piece as i32 / k_per, piece as i32 % k_per);
        let units = self.units();
        let len = units.len() as i32;
        let k = k - len;
        let (q, i) = (floor_div(k, len), k.rem_euclid(len) as usize);
        let before: i32 = units[..i].iter().map(|u| u + self.mortar).sum();
        let x0 = self.shift(j) + self.mortar * FX + q * self.period() * FX + before * FX;
        let y0 = j * self.course() + self.mortar;
        let b = LocalBox::new(
            IVec3::new(floor_div(x0, FX), y0, 0),
            IVec3::new(
                ceil_div(x0 + units[i] * FX, FX),
                y0 + self.brick.y,
                self.brick.z,
            ),
        )
        .intersect(&self.bounds(place));
        (!b.is_empty()).then_some(b)
    }

    fn drag_extent(&self, size: IVec3) -> [i32; 3] {
        let mut n = 1;
        while self.length(n) < size.x as i64
            && self.length(n) < crate::place::MAX_PLACE_VOXELS as i64
        {
            n += 1;
        }
        [n, ceil_div(size.y, self.course()).max(1), 0]
    }

    fn next_slots(&self, place: &PlaceCommand, out: &mut Vec<Slot>) {
        let [n, c, _] = place.extent;
        let len = self.length(n) as i32 * FX;
        out.push(Slot {
            kind: SlotKind::Next,
            offset: IVec3::new(len, 0, 0),
        });
        out.push(Slot {
            kind: SlotKind::Previous,
            offset: IVec3::new(-len, 0, 0),
        });
        out.push(Slot {
            kind: SlotKind::Above,
            offset: IVec3::new(self.shift(c), c * self.course() * FX, 0),
        });
    }
}

impl Masonry {
    /// A masonry pattern (`brick` length, height, depth in voxels).
    pub fn new(
        name: impl Into<String>,
        brick: IVec3,
        mortar: i32,
        bond: Bond,
        materials: [u8; MAX_PATTERN_MATERIALS],
    ) -> Self {
        Self {
            name: name.into(),
            brick,
            mortar,
            bond,
            materials,
            flemish_units: [brick.z, brick.x],
        }
    }
}
