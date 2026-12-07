//! How high the wind raises the sea (water-math "The sea").

use super::spectrum::SeaParams;
use crate::wind::WindField;

/// Largest significant height a pack may ask for, metres: the reach of
/// the renderer's wave walk above and below the rest surface
/// (`look::MAX_WAVE_HEIGHT` voxels; such a sea's biggest swells stand
/// 6 m crest to trough).
pub const MAX_SEA_HEIGHT_M: f32 = 4.0;

/// A pack's sea (`wind.toml` `[sea]`): the significant height the wind
/// raises, the shape of its waves, how they meet the bed and how hard
/// they push. A world setting, equal for every participant: the waves
/// are drawn from it and push what floats and swims.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SeaSettings {
    /// The significant height per metre per second of wind, metres,
    /// raised to `height_power`.
    pub height_per_ms: f32,
    /// How the height grows with the wind: `height_per_ms *
    /// wind^height_power` (2: as a real sea's, whose height goes with
    /// the wind's square).
    pub height_power: f32,
    /// The largest significant height, metres (at most
    /// [`MAX_SEA_HEIGHT_M`]).
    pub height_max_m: f32,
    /// The wind sea's significant height over its peak wavelength (a
    /// real one 0.02 to 0.05; higher is steeper).
    pub steepness: f32,
    /// How narrowly the wind sea follows the wind (the `s` of its
    /// `cos^2s` spread; 2 a confused sea, 16 long crests).
    pub spread: f32,
    /// The swell's share of the sea's variance, 0 to 1: long, regular
    /// trains under the wind sea's shorter, confused waves.
    pub swell: f32,
    /// The swell's steepness.
    pub swell_steepness: f32,
    /// The swell's spread.
    pub swell_spread: f32,
    /// How far crests lean in over the troughs (the horizontal
    /// displacement's scale: 0 round swells, 1 sharp crests and broad
    /// troughs, past about 1.5 crests fold).
    pub choppiness: f32,
    /// The highest a crest stands per metre of water under it (real
    /// waves break near 0.78).
    pub shoal_ratio: f32,
    /// The depth from which the waves have their full height, metres:
    /// shallower water shrinks them in proportion.
    pub shoal_depth_m: f32,
    /// How hard the waves carry what floats and swims: the share of
    /// their to-and-fro (the orbital velocity along the surface) the
    /// water's drag works against (0: bodies ride the surface up and
    /// down and are not carried; 1: the real thing).
    pub push: f32,
}

impl Default for SeaSettings {
    /// The engine's sea: a light chop, an eighth of a metre at most.
    fn default() -> Self {
        Self {
            height_per_ms: 0.025,
            height_power: 1.0,
            height_max_m: 0.125,
            steepness: 0.04,
            spread: 6.0,
            swell: 0.0,
            swell_steepness: 0.05,
            swell_spread: 32.0,
            choppiness: 1.0,
            shoal_ratio: 0.45,
            shoal_depth_m: 3.0,
            push: 1.0,
        }
    }
}

impl SeaSettings {
    /// The sea's significant height under a wind of `wind` m/s, metres,
    /// in whole centimetres: a rising storm changes the sea (and has its
    /// modes computed again) a few times a second, not every step.
    pub fn height_m(&self, wind: f32) -> f32 {
        let h = (libm::powf(wind.max(0.0), self.height_power) * self.height_per_ms)
            .clamp(0.0, self.height_max_m);
        (h * 100.0).round() / 100.0
    }

    /// The sea at clock step `step`: its height from the wind's speed
    /// under the storms, without the slow cycle's lulls and gusts (a sea
    /// takes hours to build and fall, so a storm's sea holds through its
    /// lulls); its waves travel the way the settings' wind blows, not
    /// the cycle's veer (the sea would turn under the swimmer if they
    /// did).
    pub fn params(&self, wind: &WindField, step: u64) -> SeaParams {
        let dir = wind.settings.direction();
        SeaParams {
            height_m: self.height_m(wind.settings.speed * wind.storm(step)),
            steepness: self.steepness,
            spread: self.spread,
            swell: self.swell,
            swell_steepness: self.swell_steepness,
            swell_spread: self.swell_spread,
            choppiness: self.choppiness,
            shoal_ratio: self.shoal_ratio,
            shoal_depth_m: self.shoal_depth_m,
            push: self.push,
            wind: [dir.x, dir.y],
        }
    }

    /// Every value in range (the message names the first that is not).
    pub fn check(&self) -> Result<(), String> {
        let range = |name: &str, v: f32, lo: f32, hi: f32| {
            if v.is_finite() && (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(format!("sea.{name} must be in {lo}..={hi}, not {v}"))
            }
        };
        range("height_per_ms", self.height_per_ms, 0.0, 1.0)?;
        range("height_power", self.height_power, 0.5, 3.0)?;
        range("height_max_m", self.height_max_m, 0.0, MAX_SEA_HEIGHT_M)?;
        range("steepness", self.steepness, 0.005, 0.15)?;
        range("spread", self.spread, 1.0, 128.0)?;
        range("swell", self.swell, 0.0, 1.0)?;
        range("swell_steepness", self.swell_steepness, 0.005, 0.15)?;
        range("swell_spread", self.swell_spread, 1.0, 128.0)?;
        range("choppiness", self.choppiness, 0.0, 2.0)?;
        range("shoal_ratio", self.shoal_ratio, 0.05, 1.0)?;
        range("shoal_depth_m", self.shoal_depth_m, 0.0625, 32.0)?;
        range("push", self.push, 0.0, 2.0)
    }
}
