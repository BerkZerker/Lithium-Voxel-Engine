//! The engine's pattern families: [`Masonry`] bricks in a bond, [`Stone`] Voronoi cells,
//! [`Plank`]s and [`Pane`] tiles. Each is configured from the content
//! pack's `patterns.toml` ([`super::file`]); a game adds its own by
//! implementing [`super::Pattern`].
//!
//! Every family works in local voxels (x along the pattern, y up, z
//! across) and fixed point (1/256 voxel) for the points it classifies.
//! Joints lead: a mortared wall starts with a head joint at x = 0 and a
//! bed joint at y = 0, so a placement at a next slot meets the previous
//! one through mortar.

mod masonry;
mod pane;
mod plank;
mod stone;

pub use masonry::{Bond, Masonry};
pub use pane::Pane;
pub use plank::{Plank, PlankLayout};
pub use stone::Stone;

/// Fixed-point units per voxel.
const FX: i32 = 256;

/// `a / b` rounded down (`b > 0`).
#[inline]
fn floor_div(a: i32, b: i32) -> i32 {
    a.div_euclid(b)
}

/// `a / b` rounded up (`b > 0`).
#[inline]
fn ceil_div(a: i32, b: i32) -> i32 {
    -(-a).div_euclid(b)
}

/// Whether `v` is a usable size: positive and at most
/// [`super::MAX_PLACE_VOXELS`].
#[inline]
fn size_ok(v: i64) -> bool {
    v > 0 && v <= super::MAX_PLACE_VOXELS as i64
}
