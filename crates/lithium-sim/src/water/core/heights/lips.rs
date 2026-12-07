//! The surface draws down to a fall's sheet where it pours over a cell edge
//! (the lip; water-math §29): without it a pool's surface stood level to
//! its brink and ended in a wall over the sheet's top, a step at every
//! waterfall's lip.
//!
//! A sheet (not a vertical stream) whose newest water has fallen less than a
//! voxel from its exit pours now; the corner points of the cell edges its drawn
//! width covers at the exit are capped at the sheet's top there, `sill +
//! thickness` (the sill: the bottom of the drawn sheet, [`sheets::offset`]). A
//! span with a corner on such a point, its floor under the cap, has that corner
//! lowered to the cap, and the corner's slope along the stream steepened by the
//! drop over one cell (the lip cell's patch then runs from its inner corners
//! down to the brink). The cap belongs to the point, so every cell sharing the
//! corner gets the same height and slope and their patches still meet.
//! Presentation only; the caps are a sorted list built once per snapshot from
//! the arcs (key order), looked up by binary search, so the result is the same
//! whatever the groups.

use lithium_core::water::SLOPE_FIX;

use super::surface::Corners;
use super::{F, round_div};
use crate::water::core::column::flow::SpanFlow;
use crate::water::core::column::geom::CELL;
use crate::water::core::column::tile;
use crate::water::core::flow::ArcFlow;
use crate::water::core::sheets;

/// The stream pours toward +x, -x, +z or -z over a point's edge (bits).
const PX: u8 = 1;
const MX: u8 = 2;
const PZ: u8 = 4;
const MZ: u8 = 8;

/// The corner points of the cell edges streams pour over now, with their
/// caps (see the module docs). Scratch kept between builds.
#[derive(Debug, Default)]
pub(super) struct Lips {
    /// Per point `(z, x)` (global voxels, on the cell grid), key order and
    /// each once: the lowest cap of the streams there (fill units) and the
    /// directions they pour in (bits).
    caps: Vec<((i32, i32), i64, u8)>,
}

impl Lips {
    /// The caps of the streams `arcs` (any order).
    pub(super) fn build(&mut self, arcs: &[ArcFlow]) {
        self.caps.clear();
        for a in arcs {
            push_caps(a, &mut self.caps);
        }
        self.caps.sort_unstable();
        // One per point: the lowest cap, every direction.
        let mut n = 0;
        for i in 0..self.caps.len() {
            let (p, cap, dirs) = self.caps[i];
            match n > 0 && self.caps[n - 1].0 == p {
                true => {
                    let last = &mut self.caps[n - 1];
                    last.1 = last.1.min(cap);
                    last.2 |= dirs;
                }
                false => {
                    self.caps[n] = (p, cap, dirs);
                    n += 1;
                }
            }
        }
        self.caps.truncate(n);
    }

    /// Lower span `s`'s corners `c` (heights, slopes) to the caps of the
    /// points they lie on (see the module docs).
    pub(super) fn lower(&self, s: &SpanFlow, c: &mut Corners) {
        if self.caps.is_empty() {
            return;
        }
        let (x, z) = tile::origin(s.tile, s.cell);
        let floor = i64::from(s.floor) * F;
        for k in 0..4 {
            let p = (z + CELL * (k as i32 >> 1), x + CELL * (k as i32 & 1));
            let Ok(i) = self.caps.binary_search_by_key(&p, |e| e.0) else {
                continue;
            };
            let (_, cap, dirs) = self.caps[i];
            let drop = c.0[k] - cap;
            if drop <= 0 || floor > cap {
                continue;
            }
            c.0[k] = cap;
            // The drop over one cell, as a slope (down along the stream).
            let run = i64::from(CELL) * F;
            let steepen = |slope: i32, plus: bool, minus: bool| {
                let d = round_div(drop * i64::from(SLOPE_FIX), run);
                let s = i64::from(slope) - d * i64::from(plus) + d * i64::from(minus);
                s.clamp(i64::from(i8::MIN), i64::from(i8::MAX)) as i32
            };
            let (sx, sz) = c.1[k];
            c.1[k] = (
                steepen(sx, dirs & PX != 0, dirs & MX != 0),
                steepen(sz, dirs & PZ != 0, dirs & MZ != 0),
            );
        }
    }
}

/// Push the caps of arc `a`'s lip, if it is a sheet pouring over a cell
/// edge now (see the module docs).
fn push_caps(a: &ArcFlow, out: &mut Vec<((i32, i32), i64, u8)>) {
    if a.vertical || !a.pouring() {
        return;
    }
    let along_x = a.vel.x != 0.0;
    let (along, across, dirs) = match along_x {
        true => (a.from.x, a.from.z, if a.vel.x > 0.0 { PX } else { MX }),
        false => (a.from.z, a.from.x, if a.vel.z > 0.0 { PZ } else { MZ }),
    };
    // The exit lies on a voxel face (its far one, a Q16 step in, when it
    // pours toward -x or -z): on a cell edge or not a lip of the surface.
    let edge = along.round();
    if (along - edge).abs() > 0.01 || (edge as i32).rem_euclid(CELL) != 0 {
        return;
    }
    let shift = sheets::offset(a);
    let sill = a.from.y + shift.y;
    let cap = ((sill + f64::from(a.thickness(0.0))) * F as f64).round() as i64;
    // The cells the drawn width covers across the stream.
    let mid = across + if along_x { shift.z } else { shift.x };
    let half = f64::from(a.width) / 2.0;
    let cell = |v: f64| (v.floor() as i32).div_euclid(CELL);
    let (lo, hi) = (cell(mid - half + 0.01), cell(mid + half - 0.01));
    let edge = edge as i32;
    for c in lo..=hi + 1 {
        let p = match along_x {
            true => (c * CELL, edge),
            false => (edge, c * CELL),
        };
        out.push((p, cap, dirs));
    }
}
