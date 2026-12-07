//! `tools.toml` of a content pack: the force tool presets (`[[tool]]`, a
//! [`ToolRegistry`]), the gusts (`[[gust]]`, a [`GustRegistry`]), the
//! torch (`[torch]`, a [`crate::torch::TorchSettings`]) and the objects
//! item's carrying (`[carry]`, a [`CarrySettings`]) a player can use.
//! Tools are client-side data: what reaches the world is the integer
//! command a preset builds, so a replay needs no tool file.
//!
//! ```toml
//! [[tool]]
//! name = "shovel"
//! force = 1.2
//! bias = 1.0
//! strength = { wood = 0.25, stone = 0.25, soil = 1.0, foliage = 0.25, crystal = 0.25, liquid = 0.25 }  # per tool class, 1 where absent
//! broken = "particles"  # what broken voxels become: "particles" (removed, chips and dust) or "chunks" (rigid rubble)
//! power = 12            # a hits tool: wear points per hit at full strength (absent: a force tool)
//! swing_s = 0.6         # held: a hit every swing_s seconds, below [wear] heal_s (absent: one hit a press)
//!
//! [wear]
//! heal_s = 2.0          # seconds without a hit before a worn voxel fades one wear stage
//!
//! [[gust]]
//! name = "blast"
//! kind = "blast"        # blast, vortex, updraft or directional (with direction = [x, y, z])
//! radius_m = 6.0
//! speed = 12.0          # m/s at the centre
//! attack = 30           # clock steps (120 per second)
//! hold = 60
//! release = 120
//!
//! [carry]
//! max_mass_kg = 6000.0  # heavier objects are refused
//! max_size_m = 3.0      # so are longer ones
//! gap_m = 1.0           # eye to the held object's near side
//! throw_energy_j = 6000.0
//! min_throw_m_s = 3.0
//! max_throw_m_s = 20.0
//! ```
//!
//! Missing fields default as [`ToolPreset::new`] and [`GustPreset::blast`]
//! do; unknown fields are errors.

use std::collections::BTreeMap;

use glam::IVec3;
use serde::Deserialize;
use thiserror::Error;

use super::material::ToolClass;
use super::tool::{BrokenAs, DEFAULT_HEAL_S, ToolPreset, ToolRegistry};
use crate::command::{GustKind, GustPreset, GustRegistry};
use crate::object::carry::CarrySettings;
use crate::torch::TorchSettings;

/// Shortest `swing_s` (a held tool hits at most 20 times a second).
pub const MIN_SWING_S: f32 = 0.05;

/// Why a tools file was refused.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ToolFileError {
    /// Not valid TOML or the wrong shape.
    #[error("tools.toml: {0}")]
    Parse(String),
    /// An entry is inconsistent.
    #[error("tools.toml: {name:?}: {reason}")]
    Invalid {
        /// The tool or gust.
        name: String,
        /// Why.
        reason: String,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    tool: Vec<ToolEntry>,
    #[serde(default)]
    gust: Vec<GustEntry>,
    #[serde(default)]
    torch: TorchSettings,
    #[serde(default)]
    carry: CarrySettings,
    #[serde(default)]
    wear: WearEntry,
}

/// `[wear]`: how every tool's wear fades.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WearEntry {
    #[serde(default = "default_heal_s")]
    heal_s: f32,
}

impl Default for WearEntry {
    fn default() -> Self {
        Self {
            heal_s: DEFAULT_HEAL_S,
        }
    }
}

fn default_heal_s() -> f32 {
    DEFAULT_HEAL_S
}

/// The `[carry]` table of `tools.toml` text (the objects item's carry
/// limits and throw; the defaults when absent).
pub fn carry_from_toml(text: &str) -> Result<CarrySettings, ToolFileError> {
    let file: File = toml::from_str(text).map_err(|e| ToolFileError::Parse(e.to_string()))?;
    file.carry
        .check()
        .map_err(|reason| ToolFileError::Invalid {
            name: "carry".into(),
            reason,
        })?;
    Ok(file.carry)
}

/// The `[torch]` table of `tools.toml` text (the defaults when absent).
pub fn torch_from_toml(text: &str) -> Result<TorchSettings, ToolFileError> {
    let file: File = toml::from_str(text).map_err(|e| ToolFileError::Parse(e.to_string()))?;
    file.torch
        .check()
        .map_err(|reason| ToolFileError::Invalid {
            name: "torch".into(),
            reason,
        })?;
    Ok(file.torch)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolEntry {
    name: String,
    force: f32,
    bias: f32,
    throw: Option<f32>,
    strength: Option<BTreeMap<String, f32>>,
    broken: Option<String>,
    power: Option<u8>,
    swing_s: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GustEntry {
    name: String,
    kind: String,
    direction: Option<[i32; 3]>,
    radius_m: Option<f32>,
    speed: Option<f32>,
    attack: Option<u32>,
    hold: Option<u32>,
    release: Option<u32>,
}

/// The tools and gusts of `tools.toml` text.
pub fn tools_from_toml(text: &str) -> Result<(ToolRegistry, GustRegistry), ToolFileError> {
    let file: File = toml::from_str(text).map_err(|e| ToolFileError::Parse(e.to_string()))?;
    let invalid = |name: &str, reason: String| ToolFileError::Invalid {
        name: name.to_owned(),
        reason,
    };
    let heal_s = file.wear.heal_s;
    if !(heal_s.is_finite() && (0.05..=600.0).contains(&heal_s)) {
        return Err(invalid("wear", "heal_s must be 0.05 to 600 seconds".into()));
    }
    let mut tools = ToolRegistry::empty();
    for t in file.tool {
        let mut p = ToolPreset::new(&t.name, t.force, t.bias);
        if !(t.force.is_finite() && t.force >= 0.0 && t.bias.is_finite() && t.bias >= 0.0) {
            return Err(invalid(
                &t.name,
                "force and bias must be finite and not negative".into(),
            ));
        }
        p.throw = t.throw.unwrap_or(p.throw);
        if t.power == Some(0) {
            return Err(invalid(&t.name, "power must be at least 1".into()));
        }
        p.power = t.power.unwrap_or(0);
        p.heal_s = heal_s;
        if let Some(s) = t.swing_s {
            if !(s.is_finite() && s >= MIN_SWING_S && s < heal_s) {
                return Err(invalid(
                    &t.name,
                    format!(
                        "swing_s must be {MIN_SWING_S} s or more and below [wear] heal_s ({heal_s} s), or a held chain's wear fades between hits"
                    ),
                ));
            }
            p.swing_s = s;
        }
        if let Some(b) = &t.broken {
            p.broken = BrokenAs::from_name(b).ok_or_else(|| {
                invalid(
                    &t.name,
                    format!("broken {b:?} (\"particles\" or \"chunks\")"),
                )
            })?;
        }
        for (class, v) in t.strength.unwrap_or_default() {
            let d = ToolClass::from_name(&class)
                .ok_or_else(|| invalid(&t.name, format!("unknown tool class {class:?}")))?;
            if !(v.is_finite() && v > 0.0) {
                return Err(invalid(
                    &t.name,
                    format!("strength of {class} must be above 0"),
                ));
            }
            p.strength[d.index()] = v;
        }
        if tools.get(&p.name).is_some() {
            return Err(invalid(&t.name, "listed twice".into()));
        }
        tools.register(p);
    }
    let mut gusts = GustRegistry::empty();
    for g in file.gust {
        let d = GustPreset::blast();
        let kind = match (g.kind.as_str(), g.direction) {
            ("blast", None) => GustKind::Blast,
            ("vortex", None) => GustKind::Vortex,
            ("updraft", None) => GustKind::Updraft,
            ("directional", Some(v)) if v != [0; 3] => GustKind::Directional(IVec3::from_array(v)),
            (k, _) => {
                return Err(invalid(
                    &g.name,
                    format!("kind {k:?} (a direction goes with \"directional\" only)"),
                ));
            }
        };
        let p = GustPreset {
            name: g.name.clone(),
            kind,
            radius_m: g.radius_m.unwrap_or(d.radius_m),
            speed: g.speed.unwrap_or(d.speed),
            attack: g.attack.unwrap_or(d.attack),
            hold: g.hold.unwrap_or(d.hold),
            release: g.release.unwrap_or(d.release),
        };
        if !(p.radius_m.is_finite() && p.radius_m > 0.0 && p.speed.is_finite()) {
            return Err(invalid(
                &g.name,
                "radius_m must be above 0 and speed finite".into(),
            ));
        }
        if gusts.get(&p.name).is_some() {
            return Err(invalid(&g.name, "listed twice".into()));
        }
        gusts.register(p);
    }
    Ok((tools, gusts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_torch_table_parses_with_defaults() {
        let t = torch_from_toml("[torch]\nflame_size = 4\n").unwrap();
        assert_eq!(t.flame_size, 4);
        assert_eq!(t.stick, "torch_wood");
        assert_eq!(torch_from_toml("").unwrap(), TorchSettings::default());
        assert!(torch_from_toml("[torch]\nflicker = 2.0\n").is_err());
        assert!(torch_from_toml("[torch]\nbogus = 1\n").is_err());
        // The tool and gust reader accepts the table.
        assert!(tools_from_toml("[torch]\nwall_lean = 2\n").is_ok());
    }

    #[test]
    fn bad_entries_are_refused() {
        assert!(
            tools_from_toml("[[tool]]\nname = \"x\"\nforce = 1.0\nbias = 0.0\nbogus = 1\n")
                .is_err()
        );
        assert!(
            tools_from_toml(
                "[[tool]]\nname = \"x\"\nforce = 1.0\nbias = 0.0\nstrength = { rigid = 1.0 }\n"
            )
            .is_err()
        );
        assert!(tools_from_toml("[[gust]]\nname = \"g\"\nkind = \"directional\"\n").is_err());
        let (t, g) = tools_from_toml(
            "[[tool]]\nname = \"trowel\"\nforce = 0.3\nbias = 3.0\nstrength = { soil = 1.0, stone = 0.1 }\n\
             [[gust]]\nname = \"fan\"\nkind = \"directional\"\ndirection = [0, 0, -4096]\nspeed = 5.0\n",
        )
        .unwrap();
        let trowel = t.get("trowel").unwrap();
        assert_eq!(trowel.strength[ToolClass::Stone.index()], 0.1);
        assert_eq!(trowel.strength[ToolClass::Crystal.index()], 1.0);
        let fan = g.get("fan").unwrap();
        assert_eq!(fan.kind, GustKind::Directional(IVec3::new(0, 0, -4096)));
        assert_eq!((fan.radius_m, fan.speed), (6.0, 5.0));
    }

    #[test]
    fn a_swing_time_repeats_hits_and_stays_below_the_fade() {
        let entry = |swing: &str| {
            tools_from_toml(&format!(
                "[[tool]]\nname = \"t\"\nforce = 1.0\nbias = 1.0\npower = 12\n{swing}\n[wear]\nheal_s = 2.0\n"
            ))
        };
        let swing = |s: &str| entry(s).unwrap().0.get("t").unwrap().swing_s;
        assert_eq!(swing(""), 0.0, "one hit a press");
        assert_eq!(swing("swing_s = 0.6"), 0.6);
        assert!(
            entry("swing_s = 2.0").is_err(),
            "the wear would fade between hits"
        );
        assert!(entry("swing_s = 0.01").is_err());
        assert!(entry("swing_s = -1.0").is_err());
    }

    #[test]
    fn broken_names_particles_or_chunks() {
        let entry = |extra: &str| {
            tools_from_toml(&format!(
                "[[tool]]\nname = \"t\"\nforce = 1.0\nbias = 1.0\n{extra}"
            ))
        };
        let get = |extra: &str| entry(extra).unwrap().0.get("t").unwrap().broken;
        // A digging tool by default.
        assert_eq!(get(""), BrokenAs::Particles);
        assert_eq!(get("broken = \"particles\"\n"), BrokenAs::Particles);
        assert_eq!(get("broken = \"chunks\"\n"), BrokenAs::Chunks);
        assert!(entry("broken = \"rubble\"\n").is_err());
        let chunks = entry("broken = \"chunks\"\n").unwrap().0;
        assert_eq!(chunks.get("t").unwrap().params().broken, BrokenAs::Chunks);
    }
}
