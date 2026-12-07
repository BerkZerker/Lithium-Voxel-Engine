//! [`FluidParams`] by name: the play-test lever of `lithium --water-set
//! fluid.NAME=VALUE` and the scene harness's `SCENE_FLUID`, so a setting is
//! tuned without a rebuild.

use serde::{Deserialize, Serialize};

use super::FluidParams;

/// Why [`FluidParams::set`] refused a setting.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FluidSetError {
    /// No setting has that name.
    #[error("no fluid setting {0:?} (the settings: {names})", names = FluidParams::NAMES.join(", "))]
    Unknown(String),
    /// The value does not parse as the setting's type or is out of range.
    #[error("fluid setting {name}: {value:?} is not {expected}")]
    Value {
        /// The setting.
        name: String,
        /// The value given.
        value: String,
        /// What the setting takes.
        expected: &'static str,
    },
}

/// A clock-step-aligned water step rate: the water core starts a water step
/// on whole clock steps, so the rate divides the clock's.
fn steps_rate(s: u32) -> bool {
    let clock = lithium_core::clock::STEPS_PER_SECOND;
    s > 0 && s <= clock && clock.is_multiple_of(s)
}

impl FluidParams {
    /// The names [`FluidParams::set`] takes (the fields, but
    /// `cell_voxels`, which the tiles' layout fixes).
    pub const NAMES: [&'static str; 28] = [
        "steps_per_second",
        "cfl_per_mille",
        "theta_per_mille",
        "manning_e4",
        "depth_floor_voxels",
        "critical_cap",
        "advect_speed_mm_s",
        "advect_conservative",
        "dead_band",
        "equalise_per_mille",
        "reversal_per_mille_s",
        "film",
        "snap_quiet_ms",
        "snap_min_spans",
        "wake_head",
        "wake_drop",
        "wake_tiles",
        "seam_per_mille",
        "wave_cap_per_mille",
        "fall_min_drop",
        "settle_depth",
        "rest_reach",
        "bake_ms",
        "rest_freeze_ms",
        "dry_ms",
        "dry_budget",
        "stray_voxels",
        "stray_depth",
    ];

    /// Set the field `name` to `value`: an integer, or for a switch
    /// `true`, `false`, `1` or `0`. `steps_per_second` must divide the
    /// clock's 120 steps a second.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), FluidSetError> {
        let v = value.trim();
        let bad = |expected| FluidSetError::Value {
            name: name.to_owned(),
            value: value.to_owned(),
            expected,
        };
        let uint = || v.parse::<u32>().map_err(|_| bad("a whole number"));
        let int = || v.parse::<i32>().map_err(|_| bad("an integer"));
        let switch = || match v {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            _ => Err(bad("true or false")),
        };
        match name {
            "steps_per_second" => {
                let s = uint()?;
                if !steps_rate(s) {
                    return Err(bad("a rate dividing 120 steps a second"));
                }
                self.steps_per_second = s;
            }
            "cfl_per_mille" => self.cfl_per_mille = uint()?,
            "theta_per_mille" => self.theta_per_mille = uint()?,
            "manning_e4" => self.manning_e4 = uint()?,
            "depth_floor_voxels" => self.depth_floor_voxels = uint()?,
            "critical_cap" => self.critical_cap = switch()?,
            "advect_speed_mm_s" => self.advect_speed_mm_s = uint()?,
            "advect_conservative" => self.advect_conservative = switch()?,
            "dead_band" => self.dead_band = int()?,
            "equalise_per_mille" => self.equalise_per_mille = uint()?,
            "reversal_per_mille_s" => self.reversal_per_mille_s = uint()?,
            "film" => self.film = int()?,
            "snap_quiet_ms" => self.snap_quiet_ms = uint()?,
            "snap_min_spans" => self.snap_min_spans = uint()?,
            "wake_head" => self.wake_head = int()?,
            "wake_drop" => self.wake_drop = int()?,
            "wake_tiles" => self.wake_tiles = uint()?,
            "seam_per_mille" => self.seam_per_mille = uint()?,
            "wave_cap_per_mille" => self.wave_cap_per_mille = uint()?,
            "fall_min_drop" => self.fall_min_drop = int()?,
            "settle_depth" => {
                let d = int()?;
                if d <= 0 {
                    return Err(bad("a depth of at least one fill unit"));
                }
                self.settle_depth = d;
            }
            "rest_reach" => self.rest_reach = uint()?,
            "bake_ms" => self.bake_ms = uint()?,
            "rest_freeze_ms" => self.rest_freeze_ms = uint()?,
            "dry_ms" => self.dry_ms = uint()?,
            "dry_budget" => self.dry_budget = uint()?,
            "stray_voxels" => self.stray_voxels = uint()?,
            "stray_depth" => self.stray_depth = uint()?,
            _ => return Err(FluidSetError::Unknown(name.to_owned())),
        }
        Ok(())
    }

    /// The value of the setting `name` ([`FluidParams::NAMES`]; `None`
    /// for any other name): what a pack's `[water.fluid]` table writes.
    pub fn get(&self, name: &str) -> Option<FluidValue> {
        use FluidValue::{Number as N, Switch as S};
        Some(match name {
            "steps_per_second" => N(self.steps_per_second.into()),
            "cfl_per_mille" => N(self.cfl_per_mille.into()),
            "theta_per_mille" => N(self.theta_per_mille.into()),
            "manning_e4" => N(self.manning_e4.into()),
            "depth_floor_voxels" => N(self.depth_floor_voxels.into()),
            "critical_cap" => S(self.critical_cap),
            "advect_speed_mm_s" => N(self.advect_speed_mm_s.into()),
            "advect_conservative" => S(self.advect_conservative),
            "dead_band" => N(self.dead_band.into()),
            "equalise_per_mille" => N(self.equalise_per_mille.into()),
            "reversal_per_mille_s" => N(self.reversal_per_mille_s.into()),
            "film" => N(self.film.into()),
            "snap_quiet_ms" => N(self.snap_quiet_ms.into()),
            "snap_min_spans" => N(self.snap_min_spans.into()),
            "wake_head" => N(self.wake_head.into()),
            "wake_drop" => N(self.wake_drop.into()),
            "wake_tiles" => N(self.wake_tiles.into()),
            "seam_per_mille" => N(self.seam_per_mille.into()),
            "wave_cap_per_mille" => N(self.wave_cap_per_mille.into()),
            "fall_min_drop" => N(self.fall_min_drop.into()),
            "settle_depth" => N(self.settle_depth.into()),
            "rest_reach" => N(self.rest_reach.into()),
            "bake_ms" => N(self.bake_ms.into()),
            "rest_freeze_ms" => N(self.rest_freeze_ms.into()),
            "dry_ms" => N(self.dry_ms.into()),
            "dry_budget" => N(self.dry_budget.into()),
            "stray_voxels" => N(self.stray_voxels.into()),
            "stray_depth" => N(self.stray_depth.into()),
            _ => return None,
        })
    }

    /// [`FluidParams::set`] from a typed value (a pack's table).
    pub fn set_value(&mut self, name: &str, value: FluidValue) -> Result<(), FluidSetError> {
        self.set(name, &value.to_string())
    }
}

/// One value of a fluid setting as a pack writes it: a switch or a whole
/// number ([`FluidParams::set`] checks its range).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FluidValue {
    /// `true` or `false`.
    Switch(bool),
    /// An integer.
    Number(i64),
}

impl std::fmt::Display for FluidValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Switch(b) => write!(f, "{b}"),
            Self::Number(n) => write!(f, "{n}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_setting_takes_a_value() {
        for name in FluidParams::NAMES {
            let mut p = FluidParams::default();
            let v = match name {
                "critical_cap" | "advect_conservative" => "false",
                "steps_per_second" => "60",
                _ => "7",
            };
            p.set(name, v).unwrap_or_else(|e| panic!("{e}"));
            assert_ne!(p, FluidParams::default(), "{name} changed nothing");
        }
    }

    /// Every name [`FluidParams::set`] takes reads back through
    /// [`FluidParams::get`] (a pack table round-trips), and no other.
    #[test]
    fn every_named_setting_reads_back() {
        for name in FluidParams::NAMES {
            let mut p = FluidParams::default();
            let v = match name {
                "critical_cap" | "advect_conservative" => FluidValue::Switch(false),
                "steps_per_second" => FluidValue::Number(60),
                _ => FluidValue::Number(7),
            };
            p.set_value(name, v).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(p.get(name), Some(v), "{name}");
        }
        assert_eq!(FluidParams::default().get("cell_voxels"), None);
    }

    #[test]
    fn bad_settings_are_refused() {
        let mut p = FluidParams::default();
        assert!(matches!(
            p.set("cell_voxels", "8"),
            Err(FluidSetError::Unknown(_))
        ));
        assert!(p.set("settle_depth", "0").is_err());
        assert!(p.set("critical_cap", "yes").is_err());
        assert!(p.set("steps_per_second", "240").is_err());
        assert!(p.set("steps_per_second", "7").is_err());
        assert_eq!(p, FluidParams::default());
        p.set("critical_cap", "0").expect("a switch takes 0");
        assert!(!p.critical_cap);
        p.set("dead_band", "-3").expect("a signed setting");
        assert_eq!(p.dead_band, -3);
    }
}
