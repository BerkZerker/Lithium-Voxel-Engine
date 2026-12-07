//! The heat field's settings: the `[heat]` table of a pack's
//! `reactions.toml` (`docs/systems/heat.md` §9, heat-math §7) and its
//! `[[heat.source]]` rows, resolved against the material table.

use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use crate::rule::RuleError;

/// One `[[heat.source]]` row: a material that heats its brick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeatSourceConfig {
    /// The material (by name).
    pub material: String,
    /// The temperature it drives its brick towards, °C.
    pub temperature_c: f32,
    /// Voxels of it at which a brick's drive is full.
    pub full_voxels: u16,
    /// How far its heat reaches, voxels (1 to [`MAX_REACH`]): the radius
    /// of the sphere around its brick's source voxels inside which the
    /// rules feel it (heat-math §4).
    #[serde(default = "default_reach")]
    pub reach_voxels: u8,
}

/// The farthest a source's heat reaches, voxels (three bricks: the
/// bricks a sphere can touch stay a bounded 7 x 7 x 7 block).
pub const MAX_REACH: u8 = 24;

/// A source row's reach without `reach_voxels`: one brick, half a metre.
pub const DEFAULT_REACH: u8 = 8;

fn default_reach() -> u8 {
    DEFAULT_REACH
}

/// The `[heat]` table (heat-math §7 has the default pack's values).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeatSettings {
    /// Ticks between two steps of a hot brick.
    pub every_ticks: u16,
    /// Conduction per face per step, per mille (`k_d`).
    pub conduct_per_mille: u16,
    /// Loss towards ambient per step, per mille (`k_a`).
    pub loss_per_mille: u16,
    /// Drive towards the source temperature at full weight, per mille
    /// (`k_s`).
    pub drive_per_mille: u16,
    /// A neighbour enters the field when a step would warm it by this
    /// much, °C.
    pub spawn_c: f32,
    /// A brick with no source this close to ambient leaves the field, °C.
    pub sleep_c: f32,
    /// The ambient temperature: every brick not in the field, °C.
    pub ambient_c: f32,
    /// Most hot bricks stepped a tick (the rest first next tick).
    pub bricks_per_tick: u32,
    /// Most hot bricks at once.
    pub max_bricks: u32,
    /// Materials that heat their brick.
    #[serde(default)]
    pub source: Vec<HeatSourceConfig>,
}

impl Default for HeatSettings {
    fn default() -> Self {
        Self {
            every_ticks: 5,
            conduct_per_mille: 100,
            loss_per_mille: 60,
            drive_per_mille: 200,
            spawn_c: 1.0,
            sleep_c: 0.5,
            ambient_c: 15.0,
            bricks_per_tick: 2048,
            max_bricks: 65536,
            source: Vec::new(),
        }
    }
}

/// Milli-degrees of `c` °C (the only float conversion; at load).
pub(crate) fn mc(c: f32) -> i32 {
    (c as f64 * 1000.0).round() as i32
}

impl HeatSettings {
    /// What is wrong with these settings, if anything (the stability
    /// bound `6 k_d + k_a + k_s <= 1000`, heat-math §2).
    pub fn problem(&self) -> Option<String> {
        let sum = 6 * self.conduct_per_mille as u32
            + self.loss_per_mille as u32
            + self.drive_per_mille as u32;
        if sum > 1000 {
            return Some(format!(
                "[heat]: 6 * conduct_per_mille + loss_per_mille + drive_per_mille is {sum}, above 1000 (the step would overshoot)"
            ));
        }
        if self.every_ticks == 0 {
            return Some("[heat]: every_ticks must be at least 1".into());
        }
        if self.loss_per_mille == 0 {
            return Some("[heat]: loss_per_mille must be at least 1 (bricks must cool)".into());
        }
        if !(self.spawn_c > 0.0 && self.sleep_c > 0.0) {
            return Some("[heat]: spawn_c and sleep_c must be above 0".into());
        }
        if self.max_bricks == 0 || self.bricks_per_tick == 0 {
            return Some("[heat]: max_bricks and bricks_per_tick must be at least 1".into());
        }
        for s in &self.source {
            if s.full_voxels == 0 {
                return Some(format!(
                    "[[heat.source]] {:?}: full_voxels must be at least 1",
                    s.material
                ));
            }
            if !(1..=MAX_REACH).contains(&s.reach_voxels) {
                return Some(format!(
                    "[[heat.source]] {:?}: reach_voxels must be 1 to {MAX_REACH}",
                    s.material
                ));
            }
            if !(-273.0..=10_000.0).contains(&s.temperature_c) {
                return Some(format!(
                    "[[heat.source]] {:?}: temperature_c {} is out of range",
                    s.material, s.temperature_c
                ));
            }
        }
        None
    }
}

/// The source rows resolved to material ids: per material, its drive
/// (m°C), full count (0: not a source) and reach.
#[derive(Debug, Clone)]
pub(crate) struct SourceTable {
    /// Per material: drive temperature, m°C.
    pub(crate) drive: [i32; 256],
    /// Per material: voxels at full weight (0: not a source).
    pub(crate) full: [u16; 256],
    /// Per material: its reach squared, in sixteenths of a voxel squared
    /// (`(16 R)^2`, heat-math §4).
    pub(crate) reach2: [i64; 256],
    /// The longest reach of any source, voxels (0: no source).
    pub(crate) max_reach: u8,
}

impl SourceTable {
    /// The table of `s`'s rows in `materials`.
    pub(crate) fn new(s: &HeatSettings, materials: &MaterialRegistry) -> Result<Self, RuleError> {
        let mut t = Self {
            drive: [0; 256],
            full: [0; 256],
            reach2: [0; 256],
            max_reach: 0,
        };
        for row in &s.source {
            let m = materials
                .id_of(&row.material)
                .ok_or_else(|| RuleError::MissingMaterial {
                    rule: "[[heat.source]]".into(),
                    material: row.material.clone(),
                })?;
            if m == 0 {
                return Err(RuleError::File(
                    "[[heat.source]]: air cannot be a heat source".into(),
                ));
            }
            t.drive[m as usize] = mc(row.temperature_c);
            t.full[m as usize] = row.full_voxels;
            let r = row.reach_voxels.clamp(1, MAX_REACH);
            t.reach2[m as usize] = (16 * r as i64).pow(2);
            t.max_reach = t.max_reach.max(r);
        }
        Ok(t)
    }

    /// Whether any material is a source.
    pub(crate) fn is_empty(&self) -> bool {
        self.full.iter().all(|&f| f == 0)
    }
}
