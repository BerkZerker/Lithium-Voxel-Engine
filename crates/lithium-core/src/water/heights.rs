//! A brick's surface of moving water as the renderer draws it (water.md
//! "Drawing columns and streams"; presentation only).
//!
//! The simulation keeps one level per 0.25 m cell. The drawn surface is a
//! height at every cell corner, bilinear between them, so a brick (two
//! cells a side) holds 3 x 3 corners. Each corner carries the height at
//! the last snapshot and at the one before (the renderer blends them, so
//! the surface moves every frame and not once a tick), the surface's
//! slope there (the normal is smooth across cells) and its foam (white
//! water fades across cells).
//!
//! WGSL twin: `water_moving.wgsl`.

/// Words of one [`HeightPage`].
pub const HEIGHT_PAGE_WORDS: usize = 19;
/// Steps of a voxel in a page's heights (from its brick's lowest layer).
pub const HEIGHT_FIX: i32 = 32;
/// Steps of 1 in a page's slopes (rise over run).
pub const SLOPE_FIX: i32 = 32;
/// Corners a side of a page.
pub const HEIGHT_CORNERS: usize = 3;
/// A page's foam at its whitest.
pub const HEIGHT_FOAM_MAX: u8 = 63;

/// One brick's surface of moving water:
///
/// - words 0-8, corner `cx + 3 cz` (at voxel `4 cx`, `4 cz` of the brick):
///   its height now (bits 0-15) and a tick before (16-31), `i16` steps of
///   1 / [`HEIGHT_FIX`] voxel from the brick's lowest layer;
/// - words 9-13, 16 bits a corner in the same order: the slope there
///   along x (low byte) and z, `i8` steps of 1 / [`SLOPE_FIX`];
/// - word 14, a byte per cell `qx + 2 qz`: the lowest layer its water
///   reaches, `i8` voxels from the brick's lowest (clamped: far under the
///   brick is far enough);
/// - word 15: bits 0-3 the cells the page holds a surface for, then 6
///   bits of foam per corner for corners 5 to 8;
/// - word 16: index + 1 of the brick's next page (another surface in the
///   same brick: water over and under a ledge), 0 without;
/// - word 17: index + 1 of the brick's first [`super::FallPage`] (its
///   falling water), 0 without;
/// - word 18: 6 bits of foam per corner for corners 0 to 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeightPage(pub [u32; HEIGHT_PAGE_WORDS]);

impl Default for HeightPage {
    fn default() -> Self {
        Self([0; HEIGHT_PAGE_WORDS])
    }
}

impl HeightPage {
    /// Corner `k`'s height now and a tick before ([`HEIGHT_FIX`] steps
    /// from the brick's lowest layer).
    pub fn corner(&self, k: usize) -> (i32, i32) {
        let w = self.0[k];
        (
            i32::from(w as u16 as i16),
            i32::from((w >> 16) as u16 as i16),
        )
    }

    /// Set corner `k`'s heights (clamped to what a page holds: 1024
    /// voxels either way).
    pub fn set_corner(&mut self, k: usize, now: i32, before: i32) {
        let fit = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 as u16;
        self.0[k] = u32::from(fit(now)) | u32::from(fit(before)) << 16;
    }

    /// Corner `k`'s slope along x and z ([`SLOPE_FIX`] steps).
    pub fn slope(&self, k: usize) -> (i32, i32) {
        let s = self.0[9 + k / 2] >> (16 * (k % 2));
        (i32::from(s as u8 as i8), i32::from((s >> 8) as u8 as i8))
    }

    /// Set corner `k`'s slope (clamped: under 4 either way).
    pub fn set_slope(&mut self, k: usize, x: i32, z: i32) {
        let fit = |v: i32| v.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8 as u8;
        let s = u32::from(fit(x)) | u32::from(fit(z)) << 8;
        let (w, shift) = (9 + k / 2, 16 * (k % 2));
        self.0[w] = (self.0[w] & !(0xFFFF << shift)) | s << shift;
    }

    /// Cell `q`'s lowest layer (voxels from the brick's lowest), when
    /// the page holds a surface for it.
    pub fn cell(&self, q: usize) -> Option<i32> {
        ((self.0[15] >> q) & 1 == 1).then(|| i32::from((self.0[14] >> (8 * q)) as u8 as i8))
    }

    /// Give cell `q` a surface over water down to layer `floor`.
    pub fn set_cell(&mut self, q: usize, floor: i32) {
        let f = floor.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8 as u8;
        self.0[14] = (self.0[14] & !(0xFF << (8 * q))) | u32::from(f) << (8 * q);
        self.0[15] |= 1 << q;
    }

    /// The word and shift of corner `k`'s foam.
    fn foam_at(k: usize) -> (usize, usize) {
        match k {
            0..5 => (18, 6 * k),
            _ => (15, 4 + 6 * (k - 5)),
        }
    }

    /// Corner `k`'s foam (to [`HEIGHT_FOAM_MAX`]).
    pub fn foam(&self, k: usize) -> u8 {
        let (w, shift) = Self::foam_at(k);
        ((self.0[w] >> shift) & 0x3F) as u8
    }

    /// Set corner `k`'s foam.
    pub fn set_foam(&mut self, k: usize, foam: u8) {
        let (w, shift) = Self::foam_at(k);
        self.0[w] = (self.0[w] & !(0x3F << shift)) | u32::from(foam.min(HEIGHT_FOAM_MAX)) << shift;
    }

    /// Index + 1 of the brick's next page, 0 without.
    pub fn next(&self) -> u32 {
        self.0[16]
    }

    /// Chain the brick's next page (index + 1).
    pub fn set_next(&mut self, page: u32) {
        self.0[16] = page;
    }

    /// Index + 1 of the brick's first fall page, 0 without.
    pub fn fall(&self) -> u32 {
        self.0[17]
    }

    /// Name the brick's first fall page (index + 1).
    pub fn set_fall(&mut self, page: u32) {
        self.0[17] = page;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_gives_back_what_it_was_given() {
        let mut p = HeightPage::default();
        for k in 0..9 {
            p.set_corner(k, 40 * k as i32 - 150, -7 * k as i32);
            p.set_slope(k, k as i32 - 4, 20 - 9 * k as i32);
            p.set_foam(k, 7 * k as u8);
        }
        p.set_foam(8, 200);
        p.set_cell(1, -3);
        p.set_cell(2, 5);
        p.set_next(7);
        p.set_fall(9);
        for k in 0..9 {
            assert_eq!(p.corner(k), (40 * k as i32 - 150, -7 * k as i32));
            assert_eq!(p.slope(k), (k as i32 - 4, 20 - 9 * k as i32));
        }
        for k in 0..8 {
            assert_eq!(p.foam(k), 7 * k as u8);
        }
        assert_eq!(p.foam(8), HEIGHT_FOAM_MAX);
        assert_eq!(p.cell(0), None);
        assert_eq!(p.cell(1), Some(-3));
        assert_eq!(p.cell(2), Some(5));
        assert_eq!(p.cell(3), None);
        assert_eq!((p.next(), p.fall()), (7, 9));
        // Setting again replaces, and leaves the others.
        p.set_cell(1, 9);
        p.set_slope(3, 1, -1);
        p.set_foam(5, 1);
        assert_eq!(p.cell(1), Some(9));
        assert_eq!(p.cell(2), Some(5));
        assert_eq!((p.foam(4), p.foam(5), p.foam(6)), (28, 1, 42));
        assert_eq!(p.slope(3), (1, -1));
        assert_eq!(p.slope(2), (-2, 2));
    }

    #[test]
    fn what_a_page_cannot_hold_is_clamped() {
        let mut p = HeightPage::default();
        p.set_corner(0, 1 << 20, -(1 << 20));
        p.set_slope(0, 1000, -1000);
        p.set_cell(0, -4000);
        assert_eq!(p.corner(0), (32767, -32768));
        assert_eq!(p.slope(0), (127, -128));
        assert_eq!(p.cell(0), Some(-128));
    }
}
