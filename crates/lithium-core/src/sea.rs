//! The sea's waves as a function the simulation can call (water.md
//! "Waves", water-math "The sea").
//!
//! Open water's wind waves are a sum of plane waves (Tessendorf 2001):
//! [`SEA_CASCADES`] tiles of Fourier modes, each tile carrying its own
//! band of wavelengths, with amplitudes from a JONSWAP spectrum spread
//! around the wind (a wind sea and a swell, `spectrum.rs`) and phases
//! from a hash of the modes' integer indices (`modes.rs`). The renderer
//! transforms every cascade on the GPU each frame. This module
//! evaluates the same sea on the CPU for the two cascades whose waves
//! move things (2 m and longer): once for every [`SEA_HOLD_STEPS`]
//! clock steps it transforms them into height and velocity fields
//! ([`Sea::prepare`], `field.rs`), which [`Sea::sample`] then reads at
//! any point. How high the wind and its storms raise the sea is the
//! pack's [`SeaSettings`] (`settings.rs`).
//!
//! Everything here is a pure function of the settings, the wind and the
//! integer clock step, in scalar `f32` with `libm` and a fixed order of
//! operations, so every machine computes the same bits: a wave may push a
//! body in the simulation. The fields are derived data: never saved,
//! never hashed.

mod fft;
mod field;
mod modes;
mod place;
mod settings;
mod spectrum;

pub use field::{SEA_HOLD_STEPS, Sea, SeaSample};
pub use place::{SeaPlace, SeaSurface, in_liquid, waves_over};
pub use settings::{MAX_SEA_HEIGHT_M, SeaSettings};
pub use spectrum::{SeaParams, SeaPart};

/// Cascades of the sea. The first (0.25 to 2 m waves) is drawn only.
pub const SEA_CASCADES: usize = 3;
/// Each cascade's tile side, level 0 columns (16 a metre: 10 m, 67.3 m,
/// 420.8 m; no simple ratios, so their sum does not repeat).
pub const SEA_TILE_COLUMNS: [i32; SEA_CASCADES] = [160, 1077, 6733];
/// Each cascade's band of wavelengths, metres: from the first up to the
/// second (the last cascade carries everything its tile holds).
pub const SEA_BANDS_M: [(f32, f32); SEA_CASCADES] = [(0.25, 2.0), (2.0, 16.0), (16.0, 1.0e9)];
/// The modes' seed.
pub const SEA_SEED: u32 = 0x5EA5_EED1;
/// The wave clock's period, seconds: every mode's frequency is a whole
/// number of cycles in it, so the sea repeats exactly when it wraps.
pub const SEA_PERIOD_S: u32 = 3600;
/// Gravity, metres per second squared.
pub const SEA_GRAVITY: f32 = 9.81;

/// A cascade's tile side, metres.
pub fn tile_m(cascade: usize) -> f32 {
    SEA_TILE_COLUMNS[cascade] as f32 / crate::consts::VOXELS_PER_METER as f32
}

#[cfg(test)]
mod tests;
