//! The content pack's wind (`wind.toml`): the speeds, sizes and the
//! slow cycle a new world's [`WindSettings`] start from. The direction
//! and the noise seed are the world's (the generator's,
//! `GeneratorPipeline::default_wind`) unless the pack names a direction.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{WindCycle, WindSettings};

/// `wind.toml`: what a pack sets of a new world's wind. Defaults: the
/// engine's ([`WindSettings::default`], the cycle off).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindPack {
    /// Where the wind blows to, degrees from +x towards +z; absent: along
    /// the generated grass comb at the origin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction_deg: Option<f32>,
    /// Base speed, m/s.
    pub speed: f32,
    /// Gust amplitude, m/s (at most `speed`: no backflow).
    pub gust: f32,
    /// Gust size, metres.
    pub gust_scale_m: f32,
    /// How fast the gusts travel downwind, m/s.
    pub gust_speed: f32,
    /// Turbulence amplitude, m/s.
    pub turbulence: f32,
    /// Turbulence size, metres.
    pub turbulence_scale_m: f32,
    /// The slow wander of strength and direction.
    pub cycle: WindCycle,
    /// The sea the wind raises (`[sea]`): a new world's
    /// [`crate::World::sea`].
    pub sea: crate::sea::SeaSettings,
}

impl Default for WindPack {
    fn default() -> Self {
        let s = WindSettings::default();
        Self {
            direction_deg: None,
            speed: s.speed,
            gust: s.gust,
            gust_scale_m: s.gust_scale_m,
            gust_speed: s.gust_speed,
            turbulence: s.turbulence,
            turbulence_scale_m: s.turbulence_scale_m,
            cycle: s.cycle,
            sea: crate::sea::SeaSettings::default(),
        }
    }
}

/// `wind.toml` was refused.
#[derive(Debug, Error)]
pub enum WindFileError {
    /// Not valid TOML for [`WindPack`].
    #[error("wind.toml: {0}")]
    Parse(#[from] toml::de::Error),
    /// A value out of range.
    #[error("wind.toml: {0}")]
    Invalid(String),
}

impl WindPack {
    /// Parse and check `wind.toml`: the ranges [`WindSettings::set`]
    /// accepts, a cycle period of 1 s to an hour, a strength of 0 to 1
    /// and a veer of 0 to 90 degrees; the sea's own ranges
    /// ([`crate::sea::SeaSettings::check`]).
    pub fn from_toml(text: &str) -> Result<Self, WindFileError> {
        let p: Self = toml::from_str(text)?;
        let mut s = WindSettings::default();
        for (name, value) in p.apply(WindSettings::default()).to_pairs() {
            s.set(name, value)
                .map_err(|e| WindFileError::Invalid(e.to_string()))?;
        }
        p.sea.check().map_err(WindFileError::Invalid)?;
        Ok(p)
    }

    /// `base` (the world's seed and the generator's direction) with the
    /// pack's values.
    pub fn apply(&self, base: WindSettings) -> WindSettings {
        WindSettings {
            seed: base.seed,
            direction_deg: self.direction_deg.unwrap_or(base.direction_deg),
            speed: self.speed,
            gust: self.gust,
            gust_scale_m: self.gust_scale_m,
            gust_speed: self.gust_speed,
            turbulence: self.turbulence,
            turbulence_scale_m: self.turbulence_scale_m,
            cycle: self.cycle,
        }
    }

    /// The settings as `wind.toml` text.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// The example pack's `wind.toml`: the defaults with a header.
    pub fn default_toml() -> String {
        format!(
            "# The world's wind (docs/systems/wind.md): a new world starts from\n\
             # these, blowing along the generated grass comb unless\n\
             # `direction_deg` names a direction (degrees from +x towards +z).\n\
             # Speeds in m/s, sizes in metres. [cycle] makes the strength and\n\
             # direction wander slowly (strength 0 and veer_deg 0: off).\n\
             # [sea] is the sea the wind raises on still water\n\
             # (docs/systems/water.md \"Waves\"): a significant height of\n\
             # height_per_ms * wind^height_power metres up to height_max_m,\n\
             # the shape of its wind sea and swell, how crests lean\n\
             # (choppiness) and meet the bed (shoal_*), and how hard the\n\
             # waves push what floats and swims (push).\n\n{}",
            Self::default().to_toml()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_file_round_trips_and_ranges_are_checked() {
        let p = WindPack::from_toml(&WindPack::default_toml()).expect("default parses");
        assert_eq!(p, WindPack::default());
        let base = WindSettings {
            seed: 9,
            direction_deg: 33.0,
            ..WindSettings::default()
        };
        assert_eq!(p.apply(base), base, "the defaults keep the world's wind");
        let turned = WindPack::from_toml("direction_deg = 90.0\n").expect("parses");
        assert_eq!(turned.apply(base).direction_deg, 90.0);
        let rough = WindPack::from_toml("[sea]\nheight_max_m = 3.75\n").expect("parses");
        assert_eq!(rough.sea.height_max_m, 3.75);
        assert_eq!(
            rough.sea.steepness, p.sea.steepness,
            "the rest are the defaults"
        );
        for bad in [
            "speed = -1.0\n",
            "gust_scale_m = 0.0\n",
            "[cycle]\nperiod_s = 0.5\nstrength = 0.5\n",
            "[cycle]\nstrength = 2.0\n",
            "[cycle]\nveer_deg = 120.0\n",
            "storm = 1.0\n",
            "[sea]\nheight_max_m = 9.0\n",
            "[sea]\nheight = 1.0\n",
        ] {
            assert!(WindPack::from_toml(bad).is_err(), "{bad:?}");
        }
    }
}
