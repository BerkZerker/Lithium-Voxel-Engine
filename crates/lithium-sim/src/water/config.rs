//! The water's world settings (the `[water]` table of a pack's
//! `rules.toml`; `docs/systems/water.md` "Settings"): whether the water
//! runs, how blasts and objects strike it and the frame budget of its
//! tick. The core's own fluid settings are [`super::core::FluidParams`]
//! (`--water-set fluid.NAME=VALUE`). Integers so the settings stay `Eq`.

use serde::{Deserialize, Serialize};

use super::core::FluidParams;

/// Fill of one full voxel (Q10): the ledger, the bodies, the columns and
/// the ground stores count water in these units.
pub const FILL: i32 = 1024;
/// Gravity, m/s^2.
pub const GRAVITY: f32 = 9.81;

/// Settings of the water simulation: a world setting shared by every
/// participant (M1), part of [`crate::SimConfig`]. See the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WaterConfig {
    /// Run the water simulation at all.
    pub enabled: bool,
    /// A force event (`CommandKind::Destroy`) strikes the water this far
    /// from its origin per force unit, cm (a blast of force 4: 4 m):
    /// an impulse's reach.
    pub blast_reach_cm: u32,
    /// ... and throws it at this speed per force unit, cm/s.
    pub blast_speed_cm_s: u32,
    /// An object entering water faster than this strikes it (an
    /// impulse), mm/s.
    pub object_wake_mm_s: u32,
    /// The running liquid's column settings: the `[water.fluid]` table
    /// ([`FluidParams::set`]'s names, every key optional, defaults
    /// [`FluidParams::default`]). `WaterSim::new` gives them to the core;
    /// `--water-set fluid.NAME=VALUE` overrides a key. A table is written
    /// only when a setting differs from its default.
    #[serde(
        serialize_with = "super::core::fluid::pack::serialize",
        deserialize_with = "super::core::fluid::pack::deserialize",
        skip_serializing_if = "super::core::fluid::pack::is_default"
    )]
    pub fluid: FluidParams,
}

impl Default for WaterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            blast_reach_cm: 100,
            blast_speed_cm_s: 250,
            object_wake_mm_s: 500,
            fluid: FluidParams::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `[water.fluid]` table: absent, the core's defaults; set, its
    /// keys over them, written back only where they differ; an unknown key
    /// or a bad value is refused; the settings' equality and hash see it,
    /// as they see the rest of `[water]`.
    #[test]
    fn the_fluid_table_round_trips_into_the_cores_settings() {
        let plain: WaterConfig = toml::from_str("enabled = true\n").unwrap();
        assert_eq!(plain, WaterConfig::default());
        assert_eq!(plain.fluid, FluidParams::default());
        assert!(!toml::to_string(&plain).unwrap().contains("fluid"));

        let text = "blast_reach_cm = 120\n[fluid]\nrest_reach = 64\ncritical_cap = false\nsteps_per_second = 60\n";
        let c: WaterConfig = toml::from_str(text).unwrap();
        let fluid = FluidParams {
            rest_reach: 64,
            critical_cap: false,
            steps_per_second: 60,
            ..FluidParams::default()
        };
        assert_eq!(c.fluid, fluid);
        assert_eq!(c.blast_reach_cm, 120);
        let back = toml::to_string(&c).unwrap();
        assert!(
            back.contains("[fluid]") && back.contains("rest_reach = 64"),
            "{back}"
        );
        assert!(!back.contains("cfl_per_mille"), "{back}");
        assert_eq!(toml::from_str::<WaterConfig>(&back).unwrap(), c);

        for bad in [
            "[fluid]\nno_such_setting = 1\n",
            "[fluid]\ncell_voxels = 8\n",
            "[fluid]\nsteps_per_second = 240\n",
            "[fluid]\ncritical_cap = 3.5\n",
            "[fluid]\nsettle_depth = 0\n",
        ] {
            assert!(toml::from_str::<WaterConfig>(bad).is_err(), "{bad}");
        }

        use std::hash::{BuildHasher, BuildHasherDefault};
        let h = |c: &WaterConfig| {
            BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default().hash_one(c)
        };
        assert_ne!(
            c,
            WaterConfig {
                fluid: FluidParams::default(),
                ..c
            }
        );
        assert_ne!(
            h(&c),
            h(&WaterConfig {
                fluid: FluidParams::default(),
                ..c
            })
        );
    }

    /// A pack's `rules.toml` sets the table as `[water.fluid]`.
    #[test]
    fn a_rules_file_sets_the_fluid_table() {
        let example = include_str!("../../../../content/example/rules.toml");
        let text = format!("{example}\n[water.fluid]\nrest_reach = 128\n");
        let r = crate::rules::RulesFile::from_toml(&text).expect("the rules");
        assert_eq!(r.water.fluid.rest_reach, 128);
        let plain = crate::rules::RulesFile::from_toml(example).expect("the example rules");
        assert_eq!(plain.water.fluid, FluidParams::default());
    }

    #[test]
    fn config_round_trips_through_toml() {
        let c = WaterConfig {
            blast_reach_cm: 150,
            ..Default::default()
        };
        let text = toml::to_string(&c).unwrap();
        assert!(text.contains("blast_reach_cm = 150"), "{text}");
        assert_eq!(toml::from_str::<WaterConfig>(&text).unwrap(), c);
        // Keys of a solver that does not exist are unknown keys.
        assert!(toml::from_str::<WaterConfig>("solver = \"fast\"").is_err());
    }
}
