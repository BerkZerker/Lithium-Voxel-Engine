//! How still water's wind waves look (`look.toml` `[water.waves]`;
//! water.md "Waves", water-math §14): their white water, surf, spray and
//! the shade of their troughs. Presentation only. The waves themselves,
//! their height, shape and how they meet the bed, are the world's sea
//! ([`crate::sea::SeaSettings`], `wind.toml` `[sea]`): they push what
//! floats and swims, so they are no look.

/// The reach of the primary ray's wave walk above and below the rest
/// surface, level 0 voxels: [`crate::sea::MAX_SEA_HEIGHT_M`] in voxels
/// (a sea of 4 m, whose biggest swells stand 6 m crest to trough; the
/// G-buffer holds a trough that deep, `common.wgsl` `trough_steps`).
pub const MAX_WAVE_HEIGHT: f32 =
    crate::sea::MAX_SEA_HEIGHT_M * crate::consts::VOXELS_PER_METER as f32;

/// The look of still water's wind waves (`[water.waves]`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WaterWavesLook {
    /// How white steep and breaking crests are (0 never).
    pub whitecaps: f32,
    /// How much light a wave's white water gives back over a lit face's
    /// (a froth scatters light many times over; 1 a plain face).
    pub foam_light: f32,
    /// How much surf the sea throws onto beaches and rocks: white water
    /// where it runs into shallows or against land
    /// within a metre, more in a higher sea and as a crest comes in (0
    /// none).
    pub surf: f32,
    /// How much spray a storm blows off the white crests (the particle
    /// system's water drops, from a near gale's 8 m/s; 0 none).
    pub spray: f32,
    /// How much darker a trough is per metre it lies under the surface
    /// (its light falls as `e^(-trough_shade d)`; 0 none): the swells
    /// around hide the low sky it would mirror and shade its water.
    pub trough_shade: f32,
}

impl Default for WaterWavesLook {
    /// The engine's waves: white crests, no surf, spray or trough shade.
    fn default() -> Self {
        Self {
            whitecaps: 1.0,
            foam_light: 1.0,
            surf: 0.0,
            spray: 0.0,
            trough_shade: 0.0,
        }
    }
}

impl WaterWavesLook {
    /// Every value in range (the message names the first that is not).
    pub fn check(&self) -> Result<(), String> {
        let range = |name: &str, v: f32, lo: f32, hi: f32| {
            if v.is_finite() && (lo..=hi).contains(&v) {
                Ok(())
            } else {
                Err(format!(
                    "water.waves.{name} must be in {lo}..={hi}, not {v}"
                ))
            }
        };
        range("whitecaps", self.whitecaps, 0.0, 1.0)?;
        range("foam_light", self.foam_light, 0.0, 8.0)?;
        range("surf", self.surf, 0.0, 4.0)?;
        range("spray", self.spray, 0.0, 4.0)?;
        range("trough_shade", self.trough_shade, 0.0, 8.0)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_waves_round_trip_and_reject_unknown_fields() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct T {
            waves: WaterWavesLook,
        }
        let d = WaterWavesLook::default();
        let text = toml::to_string(&T { waves: d }).expect("serialise");
        let back: T = toml::from_str(&text).expect("parse");
        assert_eq!(back.waves, d);
        assert!(toml::from_str::<T>("[waves]\nmodel = \"sea\"\n").is_err());
        // The sea's own settings are no look (`wind.toml` `[sea]`).
        assert!(toml::from_str::<T>("[waves]\nchoppiness = 0.5\n").is_err());
        let surf: T = toml::from_str("[waves]\nsurf = 0.5\n").expect("parse");
        assert_eq!(surf.waves.surf, 0.5);
        assert!(d.check().is_ok());
        assert!(
            WaterWavesLook {
                foam_light: 9.0,
                ..d
            }
            .check()
            .is_err()
        );
    }

    #[test]
    fn the_wave_walk_reaches_the_highest_sea() {
        assert_eq!(MAX_WAVE_HEIGHT, 64.0);
    }
}
