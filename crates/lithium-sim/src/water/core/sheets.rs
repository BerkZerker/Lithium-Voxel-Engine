//! Falling water for the renderer (the pieces; presentation only): from the
//! flow snapshot's arcs ([`ArcFlow`]), the fall pages
//! ([`lithium_core::water::FallPage`]) of the bricks the water passes.
//!
//! Each arc's stretch is cut in time into pieces short enough to be
//! straight: a piece's chord strays at most [`SAGITTA`] from the
//! parabola (`g h² / 8` over `h` seconds) and is at most [`PIECE`] long.
//! A piece is a slab between the arc's points at its two times, half the
//! stream's width to either side and as thick as its water at each end,
//! from the arc outward (a vertical stream: a round rod of half its
//! square's side). The pieces sit where `stream_falls` stacks the
//! stream's voxels ([`offset`]). A piece goes on the page of every level
//! 0 brick the box of its corners ([`reach`]) reaches into. A stream
//! pouring now ([`ArcFlow::pouring`]) is drawn from its exit on. A
//! stretch shorter than a voxel of travel (a stream's
//! first pour, a block of placed water falling) is drawn a voxel long,
//! back toward the exit.
//!
//! The arcs are cut in groups (in parallel in the tick), and the pieces
//! sorted by brick and then by arc and piece, so the pages are the same
//! whatever the groups.

use glam::{DVec3, IVec3};
use lithium_core::water::{FALL_SEGMENTS, FallPage, FallSegment};
use rayon::prelude::*;

use super::flow::ArcFlow;
use crate::state::{BrickKey, brick_key};

/// Furthest a piece's chord strays from its arc, voxels.
pub(crate) const SAGITTA: f64 = 0.25;
/// Longest piece, voxels.
pub(crate) const PIECE: f64 = 8.0;
/// How far past its corners a piece's box goes, voxels: the page's
/// rounding of its ends and thickness, and the renderer's lap of
/// consecutive pieces.
pub(crate) const MARGIN: f64 = 0.25;
/// Pieces on bricks from which their sort runs on the pool.
const PAR_SORT: usize = 16_384;

/// One piece on one brick: the brick, the piece's order (its arc's index,
/// then its index along the arc) and the piece in the brick's voxels.
type Placed = (BrickKey, u64, FallSegment);

/// Scratch of the falls' pages, kept between ticks.
#[derive(Debug, Default)]
pub(crate) struct Sheets {
    /// The pieces each group of arcs placed.
    groups: Vec<Vec<Placed>>,
    /// Every group's pieces, sorted.
    all: Vec<Placed>,
    /// The pages, brick key order, a brick's in chain order.
    out: Vec<(BrickKey, FallPage)>,
    /// The arcs' gravity, voxels a second squared (0 without arcs).
    gravity: f32,
    /// The most pages one brick has.
    longest: usize,
}

impl Sheets {
    /// The pages in brick key order, a brick's pages consecutive in chain
    /// order (their links, word 20, left 0: the layout fills them).
    pub(crate) fn pages(&self) -> &[(BrickKey, FallPage)] {
        &self.out
    }

    /// The gravity the pages' water flies under, voxels a second squared
    /// (the renderer's, [`lithium_core::water::MovingWater::fall_gravity`]).
    pub(crate) fn gravity(&self) -> f32 {
        self.gravity
    }

    /// The most pages one brick has (the renderer walks a brick's first
    /// `FALL_CHAIN`, `water_falls.wgsl`).
    pub(crate) fn longest(&self) -> usize {
        self.longest
    }

    /// Build the pages of `arcs` (stream key order), every piece with foam
    /// `foam`, cut in up to `groups` runs of arcs (more than one: in
    /// parallel on the current rayon pool).
    pub(crate) fn build(&mut self, arcs: &[ArcFlow], foam: u8, groups: usize) {
        self.gravity = arcs.first().map_or(0.0, |a| a.gravity);
        let g = groups.clamp(1, arcs.len().max(1));
        if self.groups.len() < g {
            self.groups.resize_with(g, Vec::new);
        }
        let group = |(gi, placed): (usize, &mut Vec<Placed>)| {
            placed.clear();
            let (from, to) = (gi * arcs.len() / g, (gi + 1) * arcs.len() / g);
            for (i, a) in arcs.iter().enumerate().take(to).skip(from) {
                place(a, i as u32, foam, placed);
            }
        };
        let groups = &mut self.groups[..g];
        if g > 1 {
            groups.par_iter_mut().enumerate().for_each(group);
        } else {
            groups.iter_mut().enumerate().for_each(group);
        }
        self.all.clear();
        for p in groups.iter() {
            self.all.extend_from_slice(p);
        }
        let key = |p: &Placed| (p.0, p.1);
        if self.all.len() >= PAR_SORT {
            self.all.par_sort_unstable_by_key(key);
        } else {
            self.all.sort_unstable_by_key(key);
        }
        self.out.clear();
        self.longest = 0;
        let mut at = (None, FALL_SEGMENTS);
        let mut chain = 0;
        for &(k, _, seg) in &self.all {
            if at.0 != Some(k) || at.1 == FALL_SEGMENTS {
                chain = if at.0 == Some(k) { chain + 1 } else { 1 };
                self.longest = self.longest.max(chain);
                self.out.push((k, FallPage::default()));
                at = (Some(k), 0);
            }
            let last = self.out.len() - 1;
            self.out[last].1.set_segment(at.1, &seg);
            at.1 += 1;
        }
    }
}

/// Cut `a`'s stretch into pieces (see the module docs): `f` gets each
/// one's times (seconds from the exit) and end points (global voxels), in
/// order along the arc.
pub(crate) fn cut(a: &ArcFlow, mut f: impl FnMut(f64, f64, DVec3, DVec3)) {
    // A stream pouring now is drawn from its exit: its newest water is a
    // water step out, and the gap to the lip would show.
    let start = if a.pouring() { 0.0 } else { f64::from(a.start) };
    let (mut t, mut end) = (start, f64::from(a.end));
    let g = f64::from(a.gravity);
    // About the time to cover a voxel there (from rest: `g h² / 2 = 1`).
    let pace = a.speed(end).max((g / 2.0).sqrt());
    if pace > 0.0 && (end - t) * pace < 1.0 {
        t = (end - 1.0 / pace).max(0.0);
        end = end.max(t + 1.0 / pace);
    }
    let bend = match g > 0.0 {
        true => (8.0 * SAGITTA / g).sqrt(),
        false => f64::INFINITY,
    };
    let mut p = a.at(t);
    while t < end {
        let mut h = bend.min(end - t);
        // The speed is convex in time: its largest on the piece is at an
        // end, and the chord is the piece's time times its middle speed.
        let fast = a.speed(t).max(a.speed(t + h));
        if fast * h > PIECE {
            h = PIECE / fast;
        }
        // No sliver of a piece at the end (a nanosecond: the limits'
        // rounding).
        let t1 = if h >= end - t - 1e-9 { end } else { t + h };
        let q = a.at(t1);
        f(t, t1, p, q);
        (t, p) = (t1, q);
    }
}

/// From arc `a` to the axis its pieces are drawn about, so that they
/// cover the voxels `stream_falls` gives the stream: a sheet's voxels
/// stack outward from the one the arc is in (the axis is that voxel's
/// inner face: half a voxel down at the lip), and across the stream they
/// are centred on a voxel boundary when the width is even, on a voxel's
/// middle when odd; a vertical stream's square likewise both ways.
pub(crate) fn offset(a: &ArcFlow) -> DVec3 {
    let odd = 0.5 * f64::from(a.width as i32 % 2);
    let centre = |c: f64| c.floor() + odd - c;
    match (a.vertical, a.vel.x != 0.0) {
        (true, _) => DVec3::new(centre(a.from.x), 0.0, centre(a.from.z)),
        (false, true) => DVec3::new(0.0, -0.5, centre(a.from.z)),
        (false, false) => DVec3::new(centre(a.from.x), -0.5, 0.0),
    }
}

/// The box of the piece of `a` over `times` between `ends` (its axis,
/// [`offset`] in), `half_width` to either side and `thick` at its ends:
/// its corners', [`MARGIN`] out. An end's corners lie across the stream
/// and out along the sheet's normal there (as the renderer cuts the
/// piece: square to the arc); a round piece's end is a level disc.
pub(crate) fn reach(
    a: &ArcFlow,
    times: [f64; 2],
    ends: [DVec3; 2],
    half_width: f32,
    thick: [f32; 2],
) -> (DVec3, DVec3) {
    let ra = f64::from(half_width);
    let (mut lo, mut hi) = (DVec3::MAX, DVec3::MIN);
    for i in 0..2 {
        let v = a.vel.as_dvec3() - DVec3::Y * (f64::from(a.gravity) * times[i]);
        let level = DVec3::new(-v.z, 0.0, v.x);
        if a.vertical || level.length_squared() < 1e-12 {
            let r = DVec3::new(ra, 0.0, ra);
            (lo, hi) = (lo.min(ends[i] - r), hi.max(ends[i] + r));
            continue;
        }
        let across = level.normalize();
        let out = across.cross(v.normalize()) * f64::from(thick[i]);
        for c in [-ra, ra].map(|s| ends[i] + across * s) {
            (lo, hi) = (lo.min(c).min(c + out), hi.max(c).max(c + out));
        }
    }
    (lo - MARGIN, hi + MARGIN)
}

/// Put arc `a`'s pieces (arc index `arc`, foam `foam`) on the bricks they
/// reach into `out`.
fn place(a: &ArcFlow, arc: u32, foam: u8, out: &mut Vec<Placed>) {
    let half_width = a.width / 2.0;
    let shift = offset(a);
    let mut piece = 0u32;
    cut(a, |t0, t1, p, q| {
        let (p, q) = (p + shift, q + shift);
        let thick = match a.vertical {
            true => [0.0; 2],
            false => [a.thickness(t0), a.thickness(t1)],
        };
        let (lo, hi) = reach(a, [t0, t1], [p, q], half_width, thick);
        // The bricks the box reaches into (overlapping their inside).
        let b0 = (lo / 8.0).floor().as_ivec3();
        let b1 = (hi / 8.0).ceil().as_ivec3() - IVec3::ONE;
        let order = u64::from(arc) << 32 | u64::from(piece);
        piece += 1;
        for z in b0.z..=b1.z {
            for y in b0.y..=b1.y {
                for x in b0.x..=b1.x {
                    let b = IVec3::new(x, y, z);
                    let o = (b * 8).as_dvec3();
                    let seg = FallSegment {
                        p0: (p - o).as_vec3(),
                        p1: (q - o).as_vec3(),
                        half_width,
                        thick,
                        round: a.vertical,
                        foam,
                        stream: a.hash,
                        t0: t0 as f32,
                        t1: t1 as f32,
                    };
                    out.push((brick_key(b), order, seg));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests;
