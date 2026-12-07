//! The sound table: `sounds.toml`, a content pack's sound data keyed by
//! names (`docs/systems/extending.md` "Sound").
//!
//! ```toml
//! [defaults]                       # fallbacks for every material
//! footstep = { procedural = "step", hardness = 0.5 }
//!
//! [material.stone]
//! absorption   = [0.02, 0.03, 0.05]    # low, mid, high band
//! transmission = [0.02, 0.005, 0.001]  # amplitude through 1 m
//! footstep = { procedural = "step", hardness = 0.9 }
//! break    = { procedural = "crumble", grain_ms = 20 }
//!
//! [category.leaves]
//! materials = ["leaves", "dark_leaves"]
//! driver = "wind_rustle"
//! voice = { procedural = "rustle" }
//!
//! [rule.fire_ignite]               # these materials appeared
//! appears = ["ember"]
//! event = { procedural = "ignite" }
//!
//! [tool.shovel]                    # a break tool's own sound
//! event = { procedural = "knock", hardness = 0.3 }
//!
//! [event.splash]                   # engine and game events by name
//! sound = { procedural = "splash" }
//!
//! [sample_set.step_stone]          # files, picks and variation (A2)
//! files = ["sounds/step/stone_1.ogg", "sounds/step/stone_2.ogg"]
//! pitch_jitter = 0.05
//!
//! [material.stone.footstep]        # samples first, procedural fallback
//! procedural = "step"
//! hardness = 0.9
//! samples = "step_stone"
//! ```
//!
//! Every pack ships the file: the engine keeps no built-in table.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::category::{AmbienceRegistry, CategoryDef, CategoryError};
use crate::sample_set::SampleSet;
use crate::sound_ref::SoundRef;

/// Absorption of a material with no entry (low, mid, high).
pub const DEFAULT_ABSORPTION: [f32; 3] = [0.1, 0.1, 0.1];
/// Transmission per metre of a material with no entry.
pub const DEFAULT_TRANSMISSION: [f32; 3] = [0.05, 0.02, 0.01];

/// One material's sound (`[material.NAME]`, `[defaults]`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialSound {
    /// Energy absorbed per reflection, low, mid and high band (0..1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absorption: Option<[f32; 3]>,
    /// Amplitude passing through one metre, low, mid and high band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transmission: Option<[f32; 3]>,
    /// Walking on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footstep: Option<SoundRef>,
    /// Something hitting it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<SoundRef>,
    /// It breaking (the break tool).
    #[serde(default, rename = "break", skip_serializing_if = "Option::is_none")]
    pub breaking: Option<SoundRef>,
    /// Digging it away with a brush.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dig: Option<SoundRef>,
    /// Placing it with a brush.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<SoundRef>,
}

/// A rule's sound (`[rule.NAME]`): played where the simulation makes
/// the listed materials appear (or disappear).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSound {
    /// Materials whose appearance through the simulation plays it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub appears: Vec<String>,
    /// Materials whose disappearance through the simulation plays it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disappears: Vec<String>,
    /// The sound.
    pub event: SoundRef,
}

/// A tool's sound (`[tool.NAME]`, the names of `tools.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSound {
    /// The sound of the tool's event (besides the materials breaking).
    pub event: SoundRef,
}

/// A named event's sound (`[event.NAME]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventSound {
    /// The sound.
    pub sound: SoundRef,
}

/// Why `sounds.toml` was refused.
#[derive(Debug, Error)]
pub enum SoundFileError {
    /// Not valid TOML for this schema.
    #[error("sounds.toml: {0}")]
    Parse(String),
    /// A category could not be registered.
    #[error("sounds.toml: {0}")]
    Category(#[from] CategoryError),
    /// A sound or a sample set is malformed.
    #[error("sounds.toml: {0}")]
    Invalid(String),
}

/// The whole table (see the module docs).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoundTable {
    /// Fallbacks for every material.
    #[serde(default)]
    pub defaults: MaterialSound,
    /// Per material name.
    #[serde(default)]
    pub material: BTreeMap<String, MaterialSound>,
    /// Ambience categories by name.
    #[serde(default)]
    pub category: BTreeMap<String, CategoryDef>,
    /// Rule sounds by name.
    #[serde(default)]
    pub rule: BTreeMap<String, RuleSound>,
    /// Tool sounds by tool name.
    #[serde(default)]
    pub tool: BTreeMap<String, ToolSound>,
    /// Named events (engine events and a game's custom ones).
    #[serde(default)]
    pub event: BTreeMap<String, EventSound>,
    /// The walker's steps: cadence, level and softening.
    #[serde(default)]
    pub footsteps: crate::footsteps::FootstepConfig,
    /// Sample sets by name (`samples = "NAME"` in any sound).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sample_set: BTreeMap<String, SampleSet>,
}

impl SoundTable {
    /// Parse `sounds.toml` text.
    pub fn from_toml(text: &str) -> Result<Self, SoundFileError> {
        let t: Self = toml::from_str(text).map_err(|e| SoundFileError::Parse(e.to_string()))?;
        t.registry()?;
        t.check()?;
        Ok(t)
    }

    /// Refuse sounds with neither a procedural voice nor samples, sample
    /// references to sets that do not exist, and malformed sets.
    pub fn check(&self) -> Result<(), SoundFileError> {
        for (name, set) in &self.sample_set {
            set.check()
                .map_err(|e| SoundFileError::Invalid(format!("[sample_set.{name}]: {e}")))?;
        }
        let mut err = None;
        self.for_each_ref(|key, r| {
            if err.is_some() {
                return;
            }
            if r.procedural.is_none() && r.samples.is_none() {
                err = Some(format!("{key}: neither procedural nor samples"));
            } else if let Some(s) = &r.samples
                && !self.sample_set.contains_key(s)
            {
                err = Some(format!("{key}: no [sample_set.{s}]"));
            }
        });
        err.map_or(Ok(()), |e| Err(SoundFileError::Invalid(e)))
    }

    /// Call `f` with every sound reference and its key
    /// (`material.stone.footstep`, `category.leaves.voice`,
    /// `rule.fire_ignite.event`, `tool.shovel.event`,
    /// `event.splash.sound`), in key order.
    pub fn for_each_ref(&self, mut f: impl FnMut(&str, &SoundRef)) {
        let mut mat = |prefix: &str, m: &MaterialSound| {
            for (k, r) in [
                ("footstep", &m.footstep),
                ("impact", &m.impact),
                ("break", &m.breaking),
                ("dig", &m.dig),
                ("place", &m.place),
            ] {
                if let Some(r) = r {
                    f(&format!("{prefix}.{k}"), r);
                }
            }
        };
        mat("defaults", &self.defaults);
        for (n, m) in &self.material {
            mat(&format!("material.{n}"), m);
        }
        for (n, c) in &self.category {
            f(&format!("category.{n}.voice"), &c.voice);
        }
        for (n, r) in &self.rule {
            f(&format!("rule.{n}.event"), &r.event);
        }
        for (n, r) in &self.tool {
            f(&format!("tool.{n}.event"), &r.event);
        }
        for (n, r) in &self.event {
            f(&format!("event.{n}.sound"), &r.sound);
        }
    }

    /// [`SoundTable::for_each_ref`], mutable.
    pub fn for_each_ref_mut(&mut self, mut f: impl FnMut(&str, &mut SoundRef)) {
        let mut mat = |prefix: &str, m: &mut MaterialSound| {
            for (k, r) in [
                ("footstep", &mut m.footstep),
                ("impact", &mut m.impact),
                ("break", &mut m.breaking),
                ("dig", &mut m.dig),
                ("place", &mut m.place),
            ] {
                if let Some(r) = r {
                    f(&format!("{prefix}.{k}"), r);
                }
            }
        };
        mat("defaults", &mut self.defaults);
        for (n, m) in &mut self.material {
            mat(&format!("material.{n}"), m);
        }
        for (n, c) in &mut self.category {
            f(&format!("category.{n}.voice"), &mut c.voice);
        }
        for (n, r) in &mut self.rule {
            f(&format!("rule.{n}.event"), &mut r.event);
        }
        for (n, r) in &mut self.tool {
            f(&format!("tool.{n}.event"), &mut r.event);
        }
        for (n, r) in &mut self.event {
            f(&format!("event.{n}.sound"), &mut r.sound);
        }
    }

    /// This table without sample sets or sample references: what plays
    /// with `--audio-samples off`.
    pub fn without_samples(&self) -> Self {
        let mut t = self.clone();
        t.sample_set.clear();
        t.for_each_ref_mut(|_, r| r.samples = None);
        t
    }

    /// The sample sets the table's sounds name (sorted, without repeats).
    pub fn referenced_sets(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.for_each_ref(|_, r| out.extend(r.samples.iter().cloned()));
        out.sort();
        out.dedup();
        out
    }

    /// Write the table as `sounds.toml` text.
    pub fn to_toml(&self) -> String {
        toml::to_string(self).unwrap_or_default()
    }

    /// This table as a pack's `sounds.toml`, with the pack header (the
    /// example pack's file is the built-in table with its crystal laid
    /// over it; a golden test keeps it so).
    pub fn to_pack_toml(&self) -> String {
        format!(
            "# Lithium sounds (docs/systems/audio.md, extending.md \"Sound\"): the\n\
             # footsteps' cadence and softening, per material absorption,\n\
             # transmission and event sounds, ambience categories, rule, tool and\n\
             # named event sounds, and sample sets. Each sound names its procedural\n\
             # voice and, where the pack ships files, a sample set (samples =\n\
             # \"NAME\") that plays instead; the procedural voice is the fallback.\n\
             # This file is the engine's built-in table written out (a golden test\n\
             # keeps them equal): LITHIUM_WRITE_EXAMPLE_PACK=1 cargo test -p\n\
             # lithium-content the_example_pack rewrites it.\n\n{}",
            self.to_toml()
        )
    }

    /// The categories registered in dependency order (a category reading
    /// another comes after it; otherwise by name), with the built-in
    /// layers.
    pub fn registry(&self) -> Result<AmbienceRegistry, CategoryError> {
        let mut r = AmbienceRegistry::with_builtin_layers();
        self.register_into(&mut r)?;
        Ok(r)
    }

    /// Register this table's categories into `r` (after any already
    /// there).
    pub fn register_into(&self, r: &mut AmbienceRegistry) -> Result<(), CategoryError> {
        let mut left: Vec<(&String, &CategoryDef)> = self.category.iter().collect();
        while !left.is_empty() {
            let before = left.len();
            let mut i = 0;
            while i < left.len() {
                let (name, def) = left[i];
                if def.from.iter().all(|f| r.get(f).is_some()) {
                    r.add_builtin(name, def.clone())?;
                    left.remove(i);
                } else {
                    i += 1;
                }
            }
            if left.len() == before {
                // A missing or circular `from`: report the first.
                let (name, def) = left[0];
                r.add_builtin(name, def.clone())?;
            }
        }
        Ok(())
    }

    /// Every sample file of every set (sorted, without repeats): each
    /// needs a licence entry, referenced or not.
    pub fn sample_files(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .sample_set
            .values()
            .flat_map(|s| s.files.iter().cloned())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Material `name`'s entry merged over the defaults.
    pub fn material_sound(&self, name: &str) -> MaterialSound {
        let d = &self.defaults;
        let m = self.material.get(name);
        let pick = |f: fn(&MaterialSound) -> &Option<SoundRef>| {
            m.and_then(|m| f(m).clone()).or_else(|| f(d).clone())
        };
        MaterialSound {
            absorption: m
                .and_then(|m| m.absorption)
                .or(d.absorption)
                .or(Some(DEFAULT_ABSORPTION)),
            transmission: m
                .and_then(|m| m.transmission)
                .or(d.transmission)
                .or(Some(DEFAULT_TRANSMISSION)),
            footstep: pick(|m| &m.footstep),
            impact: pick(|m| &m.impact),
            breaking: pick(|m| &m.breaking),
            dig: pick(|m| &m.dig),
            place: pick(|m| &m.place),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example pack's table (`content/example/sounds.toml`).
    fn example() -> SoundTable {
        SoundTable::from_toml(include_str!("../../../content/example/sounds.toml"))
            .expect("the example pack's sounds.toml parses")
    }

    #[test]
    fn the_example_table_round_trips_through_toml() {
        let t = example();
        let text = t.to_toml();
        let back = SoundTable::from_toml(&text).expect("parses");
        assert_eq!(back, t);
    }

    #[test]
    fn categories_register_in_dependency_order() {
        let r = example().registry().expect("registry");
        let pos = |n: &str| r.categories().iter().position(|c| c.name == n).expect(n);
        assert!(pos("leaves") < pos("birds"));
        assert!(pos("grass") < pos("insects"));
        // The engine's eleven plus the example pack's crystals.
        assert_eq!(r.categories().len(), 12);
        // Ids are dense from 0 in that order.
        for (i, c) in r.categories().iter().enumerate() {
            assert_eq!(c.id as usize, i);
        }
    }

    #[test]
    fn materials_fall_back_to_the_defaults() {
        let t = example();
        let unknown = t.material_sound("no_such_material");
        assert_eq!(unknown.absorption, Some(DEFAULT_ABSORPTION));
        assert!(unknown.footstep.is_some());
        let stone = t.material_sound("stone");
        assert_eq!(stone.absorption, Some([0.02, 0.03, 0.05]));
    }

    #[test]
    fn sample_references_round_trip_and_are_checked() {
        let text = r#"
[sample_set.step_stone]
files = ["sounds/a.ogg", "sounds/b.ogg"]
pitch_jitter = 0.05
pick = "round_robin"

[material.stone.footstep]
procedural = "step"
hardness = 0.9
samples = "step_stone"

[event.bell.sound]
samples = "step_stone"
"#;
        let t = SoundTable::from_toml(text).expect("parses");
        let r = t.material["stone"].footstep.as_ref().expect("footstep");
        assert_eq!(r.samples.as_deref(), Some("step_stone"));
        assert_eq!(r.param("hardness", 0.0), 0.9);
        assert_eq!(SoundTable::from_toml(&t.to_toml()).expect("again"), t);
        assert_eq!(t.referenced_sets(), ["step_stone"]);
        assert_eq!(t.sample_files(), ["sounds/a.ogg", "sounds/b.ogg"]);
        let stripped = t.without_samples();
        assert!(stripped.sample_set.is_empty());
        assert_eq!(
            stripped.material["stone"]
                .footstep
                .as_ref()
                .unwrap()
                .samples,
            None
        );
        // A missing set, an empty sound and a malformed set are refused.
        assert!(SoundTable::from_toml("[event.x.sound]\nsamples = \"nope\"\n").is_err());
        assert!(SoundTable::from_toml("[event.x.sound]\n").is_err());
        assert!(SoundTable::from_toml("[sample_set.e]\nfiles = []\n").is_err());
    }

    #[test]
    fn unknown_drivers_and_fields_are_refused() {
        let bad = r#"
[category.hum]
driver = "no_such_layer"
voice = { procedural = "rustle" }
"#;
        assert!(SoundTable::from_toml(bad).is_err());
        assert!(SoundTable::from_toml("[material.stone]\nloudness = 3").is_err());
    }
}
