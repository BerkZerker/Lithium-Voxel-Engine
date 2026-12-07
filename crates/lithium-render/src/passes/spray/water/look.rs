//! The water's GPU spray as a game sees it: its look and what it spawned
//! (`--bench`).

use super::WATER_SPRAY_CAP;

/// The look of the water's GPU spray (densities, size, snapping;
/// `docs/systems/water.md`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterSprayLook {
    /// The GPU spray runs at all.
    pub enabled: bool,
    /// Drops a water second per voxel of a fall's width per water second
    /// of arc with water on it, at full flux.
    pub arc_rate: f32,
    /// A fall's flux per voxel of width that throws the full rate,
    /// voxels of water a water second (less throws the square root's
    /// share).
    pub arc_full_flux: f32,
    /// Drops a water second per voxel of a landing's width, at 10 m/s.
    pub landing_rate: f32,
    /// Drops per voxel of water an impact strikes (at most 2,048).
    pub impact_per_voxel: f32,
    /// Drops a water second off a fast cell, per m/s of its flow.
    pub fast_rate: f32,
    /// Edge of a drop, voxels.
    pub size: f32,
    /// Drops are drawn at the centre of the voxel holding them (whole
    /// voxels), else where they are.
    pub snap: bool,
    /// Drag, per water second.
    pub drag: f32,
    /// A drop that meets a wall turns this share of its horizontal speed
    /// into upward speed (the run-up).
    pub runup: f32,
    /// Drops farther than this from the camera are not drawn, metres.
    pub max_distance_m: f32,
    /// Drops alive at most: the ring's slots, clamped to
    /// [`super::WATER_SPRAY_MIN`]..=[`super::WATER_SPRAY_MAX`]. The step
    /// kernel runs over every slot while drops live, so more slots cost
    /// GPU time; a change makes a new ring (the drops in flight are
    /// lost).
    pub cap: u32,
}

impl Default for WaterSprayLook {
    fn default() -> Self {
        Self {
            enabled: true,
            arc_rate: 120.0,
            arc_full_flux: 4.0,
            landing_rate: 120.0,
            impact_per_voxel: 6.0,
            fast_rate: 3.0,
            size: 1.0,
            snap: true,
            drag: 0.6,
            runup: 0.8,
            max_distance_m: 96.0,
            cap: WATER_SPRAY_CAP,
        }
    }
}

/// What the spray spawned since it was made (`--bench` reports it):
/// whether a fall fills the ring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WaterSprayStats {
    /// Drops spawned.
    pub spawned: u64,
    /// Drops the events asked for that [`super::SPAWN_CAP`] cut.
    pub cut: u64,
    /// Spawns that overwrote a slot whose drop may still have lived (an
    /// upper bound on live drops lost to the ring's size: each drop
    /// counts as alive for its kind's longest life, [`super::LIVES`]).
    pub overwritten: u64,
    /// Most drops that may have lived at once (the same bound).
    pub peak_alive: u32,
}
