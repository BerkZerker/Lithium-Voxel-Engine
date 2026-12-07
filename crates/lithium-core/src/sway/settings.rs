//! The sway's content settings (`sway.toml`): per class gains, bend
//! height and curve, largest displacement; the trees' swing and the
//! leaves' flutter.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::MAX_DISPLACEMENT;

/// How a class's bend grows with the height above the ground, up to
/// [`SwayClassSettings::height_m`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SwayCurve {
    /// In proportion to the height: the whole stem leans (short grass
    /// moves visibly; the foot stays because the first voxel's share is
    /// small).
    Linear,
    /// With the square of the height: a stem that bends towards its top
    /// (trunks).
    Quadratic,
}

/// How one class moves (content data: `sway.toml`, [`SwaySettings`]).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwayClassSettings {
    /// Displacement at the top of the profile per m/s of the wind's gust
    /// amplitude (`WindSettings::gust`), level 0 voxels, along the wind.
    pub gust_voxels_per_ms: f32,
    /// Displacement per m/s of the wind's turbulence amplitude, level 0
    /// voxels, in any direction (the small, fast flutter).
    pub turbulence_voxels_per_ms: f32,
    /// The swing (the steady back-and-forth every voxel of the class has
    /// while the wind blows) per m/s of the prevailing speed, level 0
    /// voxels along the wind at the top of the profile.
    pub swing_voxels_per_ms: f32,
    /// Period of the swing, seconds.
    pub swing_period_s: f32,
    /// Feature size of the swing's phase noise, metres: places closer
    /// than this swing nearly in step (a tree's canopy, a patch of
    /// meadow).
    pub swing_cell_m: f32,
    /// A random phase per brick column on top of the noise, in turns
    /// (0 to 1): neighbouring patches of 0.5 m swing out of step.
    pub phase_jitter: f32,
    /// Height above the ground at which the bend profile reaches 1,
    /// metres.
    pub height_m: f32,
    /// How the bend grows up to `height_m`.
    pub curve: SwayCurve,
    /// Largest displacement per axis, level 0 voxels (1 to 7).
    pub max_voxels: u8,
    /// The class's amplitude at level 1 (12.5 cm voxels, about 60 to 120
    /// m away) as a multiple of level 0's (0 to 4; 1 moves the same
    /// distance in metres, which at level 1 mostly rounds to no voxel):
    /// values above 1 keep distant grass stepping visibly across whole
    /// coarse voxels.
    pub level1_gain: f32,
    /// [`SwayClassSettings::phase_jitter`] for level 1's brick columns
    /// (1 m), in turns (0 to 1): far patches swing out of step.
    pub level1_phase_jitter: f32,
    /// [`SwayClassSettings::height_m`] at level 1, metres: a level 1 blade
    /// is one to three coarse voxels, and a profile that reaches 1 at its
    /// first voxel moves it as one piece, so each brick changes a few
    /// times per swing instead of once per row (the rewrite's cost).
    pub level1_height_m: f32,
}

/// Foliage motion of a content pack (`sway.toml`; the pack's look, the
/// same for every machine; `--sway off` is the machine's switch).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwaySettings {
    /// Grass blades, flowers and saplings.
    pub blade: SwayClassSettings,
    /// Trees: trunks, branches and leaves.
    pub tree: SwayClassSettings,
    /// Leaf flutter (materials flagged `flutter`) per m/s of the wind's
    /// turbulence plus a quarter of its speed, level 0 voxels (the
    /// flutter is at most one voxel; 0 turns it off).
    pub flutter_voxels_per_ms: f32,
    /// Period of a leaf's flutter, seconds.
    pub flutter_period_s: f32,
    /// Grass shimmer: where blades shrink below a few pixels (their swing
    /// of a voxel or two no longer reads; level 1 rounds it away and
    /// levels 2 and up carry no blades) the albedo of blades and of
    /// ground flagged `shimmer` (meadow turf) swings by this fraction with
    /// the blades' swing period, a phase per 0.5 m patch (0 off; shading
    /// only), so far grass keeps moving.
    pub shimmer: f32,
    /// Distance from the camera at which the shimmer starts, metres.
    pub shimmer_from_m: f32,
    /// Distance from which the shimmer is full, metres (it ramps in
    /// linearly from `shimmer_from_m`).
    pub shimmer_full_m: f32,
    /// Period of the shimmer, seconds.
    pub shimmer_period_s: f32,
    /// Edge of a shimmer patch, metres: each patch takes its own phase
    /// (one per voxel column would average away inside a far pixel).
    pub shimmer_cell_m: f32,
}

impl Default for SwaySettings {
    fn default() -> Self {
        Self {
            blade: SwayClassSettings {
                gust_voxels_per_ms: 0.8,
                turbulence_voxels_per_ms: 1.0,
                swing_voxels_per_ms: 0.15,
                swing_period_s: 1.4,
                swing_cell_m: 3.0,
                phase_jitter: 0.3,
                height_m: 0.5,
                curve: SwayCurve::Linear,
                max_voxels: 3,
                level1_gain: 1.5,
                level1_phase_jitter: 0.6,
                level1_height_m: 0.0625,
            },
            tree: SwayClassSettings {
                gust_voxels_per_ms: 0.5,
                turbulence_voxels_per_ms: 0.6,
                swing_voxels_per_ms: 0.4,
                swing_period_s: 4.0,
                swing_cell_m: 6.0,
                phase_jitter: 0.0,
                height_m: 8.0,
                curve: SwayCurve::Quadratic,
                max_voxels: 4,
                level1_gain: 1.0,
                level1_phase_jitter: 0.0,
                level1_height_m: 8.0,
            },
            flutter_voxels_per_ms: 0.5,
            flutter_period_s: 1.5,
            shimmer: 0.15,
            shimmer_from_m: 10.0,
            shimmer_full_m: 25.0,
            shimmer_period_s: 1.4,
            shimmer_cell_m: 1.0,
        }
    }
}

/// A `sway.toml` the loader refused.
#[derive(Debug, Error)]
pub enum SwayFileError {
    /// Not valid TOML for [`SwaySettings`].
    #[error("sway.toml: {0}")]
    Parse(#[from] toml::de::Error),
    /// A value out of range.
    #[error("sway.toml: {0}")]
    Invalid(String),
}

impl SwaySettings {
    /// Parse and check `sway.toml`.
    pub fn from_toml(text: &str) -> Result<Self, SwayFileError> {
        let s: Self = toml::from_str(text)?;
        for (name, c) in [("blade", &s.blade), ("tree", &s.tree)] {
            let finite = [
                c.gust_voxels_per_ms,
                c.turbulence_voxels_per_ms,
                c.swing_voxels_per_ms,
            ]
            .iter()
            .all(|v| v.is_finite() && (0.0..=8.0).contains(v));
            if !finite {
                return Err(SwayFileError::Invalid(format!(
                    "{name}: gains must be in 0..=8 voxels per m/s"
                )));
            }
            if ![c.height_m, c.level1_height_m]
                .iter()
                .all(|v| v.is_finite() && (0.0625..=32.0).contains(v))
            {
                return Err(SwayFileError::Invalid(format!(
                    "{name}: height_m and level1_height_m must be in 0.0625..=32"
                )));
            }
            if !(c.swing_period_s.is_finite() && c.swing_period_s >= 0.1) {
                return Err(SwayFileError::Invalid(format!(
                    "{name}: swing_period_s must be at least 0.1"
                )));
            }
            if !(c.swing_cell_m.is_finite() && (0.5..=256.0).contains(&c.swing_cell_m)) {
                return Err(SwayFileError::Invalid(format!(
                    "{name}: swing_cell_m must be in 0.5..=256"
                )));
            }
            if ![c.phase_jitter, c.level1_phase_jitter]
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            {
                return Err(SwayFileError::Invalid(format!(
                    "{name}: phase_jitter and level1_phase_jitter must be in 0..=1"
                )));
            }
            if !(c.level1_gain.is_finite() && (0.0..=4.0).contains(&c.level1_gain)) {
                return Err(SwayFileError::Invalid(format!(
                    "{name}: level1_gain must be in 0..=4"
                )));
            }
            if !(1..=MAX_DISPLACEMENT as u8).contains(&c.max_voxels) {
                return Err(SwayFileError::Invalid(format!(
                    "{name}: max_voxels must be in 1..={MAX_DISPLACEMENT}"
                )));
            }
        }
        if !(s.flutter_voxels_per_ms.is_finite() && (0.0..=8.0).contains(&s.flutter_voxels_per_ms))
        {
            return Err(SwayFileError::Invalid(
                "flutter_voxels_per_ms must be in 0..=8".into(),
            ));
        }
        if !(s.shimmer.is_finite() && (0.0..=1.0).contains(&s.shimmer)) {
            return Err(SwayFileError::Invalid("shimmer must be in 0..=1".into()));
        }
        let dist = |v: f32| v.is_finite() && (0.0..=10_000.0).contains(&v);
        if !(dist(s.shimmer_from_m)
            && dist(s.shimmer_full_m)
            && s.shimmer_full_m >= s.shimmer_from_m)
        {
            return Err(SwayFileError::Invalid(
                "shimmer_from_m and shimmer_full_m must be in 0..=10000, full not before from"
                    .into(),
            ));
        }
        if !(s.shimmer_period_s.is_finite() && s.shimmer_period_s >= 0.1) {
            return Err(SwayFileError::Invalid(
                "shimmer_period_s must be at least 0.1".into(),
            ));
        }
        let cell = |v: f32| v.is_finite() && (0.0625..=64.0).contains(&v);
        if !cell(s.shimmer_cell_m) {
            return Err(SwayFileError::Invalid(
                "shimmer_cell_m must be in 0.0625..=64".into(),
            ));
        }
        if !(s.flutter_period_s.is_finite() && s.flutter_period_s >= 0.1) {
            return Err(SwayFileError::Invalid(
                "flutter_period_s must be at least 0.1".into(),
            ));
        }
        Ok(s)
    }

    /// The settings as `sway.toml` text.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// The example pack's `sway.toml`: the defaults with a header.
    pub fn default_toml() -> String {
        format!(
            "# How foliage moves in the wind (docs/systems/wind.md §6,\n\
             # wind-math.md §8-§10). Displacements are level 0 voxels (1/16 m),\n\
             # whole voxels on screen; the wind's own settings (speed, gusts,\n\
             # turbulence) are the world's. `blade`: materials flagged \"blade\";\n\
             # `tree`: materials flagged \"tree\" (materials.toml).\n\
             # In the far field, the `level1_*` keys move level 1 (60-120 m) and\n\
             # the `shimmer*` keys modulate distant grass albedo.\n\n{}",
            Self::default().to_toml()
        )
    }
}
