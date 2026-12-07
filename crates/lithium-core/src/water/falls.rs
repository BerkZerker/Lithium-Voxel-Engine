//! A brick's falling water as the renderer draws it (water.md "Drawing
//! columns and streams"; presentation only).
//!
//! A fall stream's water flies a parabola. The drawing cuts the part of
//! the arc that carries water into pieces short enough to be straight,
//! and draws each as a slab: as wide as the stream across its direction,
//! as thick as its water at each end (the thickness measured from the
//! arc toward the sheet's outer face), its ends cut square to the arc so
//! consecutive pieces join. A stream that falls straight down is a round
//! rod instead. A brick holds the pieces that reach into it,
//! [`FALL_SEGMENTS`] a page, further ones on a chained page.
//!
//! WGSL twin: `water_falls.wgsl`.

use glam::Vec3;

/// Segments of one [`FallPage`].
pub const FALL_SEGMENTS: usize = 4;
/// Words of one segment.
pub const FALL_SEGMENT_WORDS: usize = 5;
/// Words of one [`FallPage`].
pub const FALL_PAGE_WORDS: usize = FALL_SEGMENTS * FALL_SEGMENT_WORDS + 1;
/// Steps of a voxel in a segment's end points (from the brick's low
/// corner).
pub const FALL_FIX: f32 = 16.0;
/// Steps of a voxel in a segment's half width.
pub const FALL_RADIUS_FIX: f32 = 8.0;
/// Steps of a voxel in a segment's thickness.
pub const FALL_THICK_FIX: f32 = 4.0;
/// Steps of a second in a segment's times along its arc.
pub const FALL_TIME_FIX: f32 = 512.0;

/// One straight piece of a fall stream's water, in voxels from its
/// brick's low corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FallSegment {
    /// Its axis: where the arc enters the piece and where it leaves.
    pub p0: Vec3,
    /// See [`FallSegment::p0`].
    pub p1: Vec3,
    /// Half its width, across the axis and level (a round piece: its
    /// radius).
    pub half_width: f32,
    /// Its thickness at `p0` and at `p1`, from the axis toward the
    /// sheet's outer face (the side the arc bends away from). A round
    /// piece has none.
    pub thick: [f32; 2],
    /// A round rod about its axis (a stream falling straight down), not
    /// a slab.
    pub round: bool,
    /// Its foam, 0..=255 (a page holds it in 64 steps).
    pub foam: u8,
    /// A hash of its stream, under 128: neighbouring streams streak
    /// differently.
    pub stream: u8,
    /// Seconds its water has flown at `p0` and at `p1`: the streaks ride
    /// with the water.
    pub t0: f32,
    /// See [`FallSegment::t0`].
    pub t1: f32,
}

/// One brick's falling water:
///
/// - per segment `i`, words `5 i` to `5 i + 4`: its end points as six
///   `i16` in steps of 1 / [`FALL_FIX`] voxel (`p0.x`, `p0.y`; `p0.z`,
///   `p1.x`; `p1.y`, `p1.z`, low half first); then its half width (bits
///   0-5, steps of 1 / [`FALL_RADIUS_FIX`] voxel, at least 1: 0 is no
///   segment), thickness at `p0` (6-11) and at `p1` (12-17, steps of
///   1 / [`FALL_THICK_FIX`] voxel), foam (18-23), stream hash (24-30)
///   and whether it is round (31); then its times at `p0` (bits 0-15)
///   and `p1`, steps of 1 / [`FALL_TIME_FIX`] s;
/// - word 20: index + 1 of the brick's next page, 0 without.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallPage(pub [u32; FALL_PAGE_WORDS]);

impl Default for FallPage {
    fn default() -> Self {
        Self([0; FALL_PAGE_WORDS])
    }
}

impl FallPage {
    /// Segment `i`, when the page holds one there (as the renderer reads
    /// it: rounded to the page's steps).
    pub fn segment(&self, i: usize) -> Option<FallSegment> {
        let w = &self.0[FALL_SEGMENT_WORDS * i..FALL_SEGMENT_WORDS * (i + 1)];
        if w[3] & 0x3F == 0 {
            return None;
        }
        let at = |v: u32| f32::from(v as u16 as i16) / FALL_FIX;
        let time = |v: u32| f32::from(v as u16) / FALL_TIME_FIX;
        Some(FallSegment {
            p0: Vec3::new(at(w[0]), at(w[0] >> 16), at(w[1])),
            p1: Vec3::new(at(w[1] >> 16), at(w[2]), at(w[2] >> 16)),
            half_width: (w[3] & 0x3F) as f32 / FALL_RADIUS_FIX,
            thick: [6, 12].map(|b| ((w[3] >> b) & 0x3F) as f32 / FALL_THICK_FIX),
            round: w[3] >> 31 != 0,
            foam: ((((w[3] >> 18) & 0x3F) * 255 + 31) / 63) as u8,
            stream: ((w[3] >> 24) & 0x7F) as u8,
            t0: time(w[4]),
            t1: time(w[4] >> 16),
        })
    }

    /// Set segment `i` (its values rounded and clamped to what a page
    /// holds; a half width under a step is one step).
    pub fn set_segment(&mut self, i: usize, s: &FallSegment) {
        let at = |v: f32| {
            u32::from(
                (v * FALL_FIX)
                    .round()
                    .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16 as u16,
            )
        };
        let radius = |v: f32| (v * FALL_RADIUS_FIX).round().clamp(1.0, 63.0) as u32;
        let thick = |v: f32| (v * FALL_THICK_FIX).round().clamp(0.0, 63.0) as u32;
        let time = |v: f32| (v * FALL_TIME_FIX).round().clamp(0.0, f32::from(u16::MAX)) as u32;
        let w = &mut self.0[FALL_SEGMENT_WORDS * i..FALL_SEGMENT_WORDS * (i + 1)];
        w[0] = at(s.p0.x) | at(s.p0.y) << 16;
        w[1] = at(s.p0.z) | at(s.p1.x) << 16;
        w[2] = at(s.p1.y) | at(s.p1.z) << 16;
        w[3] = radius(s.half_width)
            | thick(s.thick[0]) << 6
            | thick(s.thick[1]) << 12
            | u32::from(s.foam >> 2) << 18
            | u32::from(s.stream & 0x7F) << 24
            | u32::from(s.round) << 31;
        w[4] = time(s.t0) | time(s.t1) << 16;
    }

    /// Segments the page holds (they fill it from the first).
    pub fn len(&self) -> usize {
        (0..FALL_SEGMENTS)
            .take_while(|&i| self.0[FALL_SEGMENT_WORDS * i + 3] & 0x3F != 0)
            .count()
    }

    /// Whether the page holds no segment.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Index + 1 of the brick's next page, 0 without.
    pub fn next(&self) -> u32 {
        self.0[FALL_PAGE_WORDS - 1]
    }

    /// Chain the brick's next page (index + 1).
    pub fn set_next(&mut self, page: u32) {
        self.0[FALL_PAGE_WORDS - 1] = page;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_gives_back_what_it_was_given() {
        let mut p = FallPage::default();
        assert!(p.is_empty());
        let a = FallSegment {
            p0: Vec3::new(1.5, 9.25, -2.0),
            p1: Vec3::new(2.0, 0.5, -1.75),
            half_width: 2.0,
            thick: [3.25, 0.75],
            round: false,
            foam: 255,
            stream: 77,
            t0: 0.25,
            t1: 0.5,
        };
        let b = FallSegment {
            p0: Vec3::splat(-3.0),
            round: true,
            foam: 0,
            stream: 0,
            ..a
        };
        p.set_segment(0, &a);
        p.set_segment(1, &b);
        p.set_next(9);
        assert_eq!(p.segment(0), Some(a));
        assert_eq!(p.segment(1), Some(b));
        assert_eq!(p.segment(2), None);
        assert_eq!((p.len(), p.next()), (2, 9));
    }

    #[test]
    fn what_a_page_cannot_hold_is_clamped() {
        let mut p = FallPage::default();
        p.set_segment(
            3,
            &FallSegment {
                p0: Vec3::splat(1e6),
                p1: Vec3::splat(-1e6),
                half_width: 0.0,
                thick: [1e3, -1.0],
                round: false,
                foam: 1,
                stream: 130,
                t0: -1.0,
                t1: 1e6,
            },
        );
        let s = p.segment(3).expect("a width under a step is one step");
        assert_eq!(s.p0, Vec3::splat(f32::from(i16::MAX) / FALL_FIX));
        assert_eq!(s.p1, Vec3::splat(f32::from(i16::MIN) / FALL_FIX));
        assert_eq!((s.half_width, s.thick), (0.125, [63.0 / 4.0, 0.0]));
        assert_eq!(
            (s.foam, s.stream),
            (0, 2),
            "foam in 64 steps, the hash under 128"
        );
        assert_eq!((s.t0, s.t1), (0.0, f32::from(u16::MAX) / FALL_TIME_FIX));
        assert_eq!(p.len(), 0, "segments fill a page from the first");
    }
}
