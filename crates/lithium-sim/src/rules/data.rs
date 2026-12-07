//! Rules as data: a content pack's `rules.toml` picks the built-in rules it
//! runs and adds **transform** rules, the common "material A becomes B over
//! time, maybe only next to (or away from) C" without writing Rust:
//!
//! ```toml
//! # Built-in rules, by name (all of them when absent).
//! builtins = ["fire_ignite", "fire_burn", "ember_place"]
//!
//! [[rule]]
//! kind = "transform"
//! name = "moss_spread"     # stable: saves map rules by name
//! id = 1001                # stable, 1000 and up; never reuse one
//! from = "stone"
//! to = "moss"
//! one_in = 64              # each random draw on a `from` voxel passes with 1/64
//! near = "water"           # optional: needs a face neighbour of this
//! away = "lava"            # optional: needs no face neighbour of this
//! disturbed = true         # optional: only voxels a command or rule touched
//! ```
//!
//! A transform rule must leave generated terrain alone: either `disturbed =
//! true`, or `near` names a material the generator never places, or
//! (without `near`) `from` is never generated. The rule declares which in
//! [`Rule::fixed_point`], and the pack author vouches for it.

use glam::IVec3;
use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::{BUILTIN_RULES, FuelRow, RuleRoles, builtins_with};
use crate::growth::GrowthSource;
use crate::rng::{SimRng, threshold};
use crate::rule::{
    Activity, Cause, ChangeSink, FIRST_GAME_RULE, FixedPoint, MaterialSet, Rule, RuleError, RuleId,
    RuleMode, RuleRegistry,
};
use crate::view::SimView;

/// The six face neighbours.
const FACES: [IVec3; 6] = [
    IVec3::X,
    IVec3::NEG_X,
    IVec3::Y,
    IVec3::NEG_Y,
    IVec3::Z,
    IVec3::NEG_Z,
];

/// One `[[rule]]` of `kind = "transform"` (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformConfig {
    /// Rule kind; `"transform"` is the only data kind.
    pub kind: String,
    /// Stable rule name.
    pub name: String,
    /// Stable rule id, at least [`FIRST_GAME_RULE`].
    pub id: u16,
    /// Material the rule runs on.
    pub from: String,
    /// Material it becomes.
    pub to: String,
    /// A random draw on a `from` voxel passes with probability
    /// `1 / one_in`.
    pub one_in: u32,
    /// Needs a face neighbour of this material.
    #[serde(default)]
    pub near: Option<String>,
    /// Needs no face neighbour of this material.
    #[serde(default)]
    pub away: Option<String>,
    /// Only voxels a command or rule touched (generated terrain is then a
    /// fixed point whatever the materials).
    #[serde(default)]
    pub disturbed: bool,
}

/// A transform rule built from a [`TransformConfig`].
#[derive(Debug, Clone)]
pub struct DataRule {
    name: String,
    id: RuleId,
    from: u8,
    to: u8,
    pass: u64,
    near: Option<u8>,
    away: Option<u8>,
    disturbed: bool,
}

impl DataRule {
    /// The rule `c` describes, its materials resolved in `materials`.
    pub fn new(c: &TransformConfig, materials: &MaterialRegistry) -> Result<Self, RuleError> {
        if c.kind != "transform" {
            return Err(RuleError::File(format!(
                "rule {:?}: unknown kind {:?} (\"transform\" is the data rule kind)",
                c.name, c.kind
            )));
        }
        if c.id < FIRST_GAME_RULE {
            return Err(RuleError::File(format!(
                "rule {:?}: ids below {FIRST_GAME_RULE} are the engine's",
                c.name
            )));
        }
        if c.one_in == 0 {
            return Err(RuleError::File(format!(
                "rule {:?}: one_in must be at least 1",
                c.name
            )));
        }
        let id = |m: &str| {
            materials
                .id_of(m)
                .ok_or_else(|| RuleError::MissingMaterial {
                    rule: c.name.clone(),
                    material: m.into(),
                })
        };
        Ok(Self {
            name: c.name.clone(),
            id: RuleId(c.id),
            from: id(&c.from)?,
            to: id(&c.to)?,
            pass: threshold(1, c.one_in as u64),
            near: c.near.as_deref().map(id).transpose()?,
            away: c.away.as_deref().map(id).transpose()?,
            disturbed: c.disturbed,
        })
    }

    /// Whether `v`'s neighbourhood allows the change now.
    fn allowed(&self, view: &SimView, v: IVec3) -> bool {
        let has = |m: u8| FACES.iter().any(|d| view.get(v + *d) == m);
        self.near.is_none_or(has) && !self.away.is_some_and(has)
    }
}

impl Rule for DataRule {
    fn id(&self) -> RuleId {
        self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.from])
    }
    fn mode(&self) -> RuleMode {
        RuleMode::Random {
            threshold: self.pass,
        }
    }
    fn fixed_point(&self) -> FixedPoint {
        if self.disturbed {
            FixedPoint::NeedsDisturbed
        } else {
            FixedPoint::NeedsForeign(MaterialSet::of(&[self.near.unwrap_or(self.from)]))
        }
    }
    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        _cause: Cause,
        _rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        if view.get(v) != self.from || (self.disturbed && !view.disturbed(v)) {
            return Activity::Idle;
        }
        // A candidate whose neighbours forbid the change waits asleep: the
        // write that brings `near` or takes `away` wakes the bricks around
        // it.
        if !self.allowed(view, v) {
            return Activity::Idle;
        }
        out.set(v, self.to);
        Activity::Active
    }
}

/// A content pack's `rules.toml` (see the module docs). `[roles]` and
/// `[[fuel]]` are required: the built-in rules know no material of their
/// own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RulesFile {
    /// Built-in rules to run, by name; every one when absent.
    #[serde(default)]
    pub builtins: Option<Vec<String>>,
    /// Data rules.
    #[serde(default)]
    pub rule: Vec<TransformConfig>,
    /// The water simulation's world settings (the `[water]` table;
    /// `docs/systems/water.md`).
    #[serde(default)]
    pub water: crate::water::WaterConfig,
    /// How fast grass comes back (the `[growth]` table).
    #[serde(default)]
    pub growth: super::GrowthConfig,
    /// The fire's settings (the `[fire]` table: its random-tick budget).
    #[serde(default)]
    pub fire: super::FireConfig,
    /// The lava's settings (the `[lava]` table: flow, rest depth,
    /// cooling, ignition).
    #[serde(default)]
    pub lava: super::LavaConfig,
    /// The built-in rules' materials by role (the `[roles]` table).
    pub roles: RuleRoles,
    /// The fire's fuel table (`[[fuel]]` rows).
    pub fuel: Vec<FuelRow>,
}

impl RulesFile {
    /// Parse `rules.toml` text.
    pub fn from_toml(text: &str) -> Result<Self, RuleError> {
        toml::from_str(text).map_err(|e| RuleError::File(e.to_string()))
    }

    /// Refuse a fuel row that names a material `materials` lacks (a
    /// pack's file; the roles are checked per rule when it is built).
    pub fn check(&self, materials: &MaterialRegistry) -> Result<(), RuleError> {
        match self.fuel.iter().find_map(|r| r.unknown(materials)) {
            Some(m) => Err(RuleError::MissingMaterial {
                rule: "fire_ignite".into(),
                material: m.into(),
            }),
            None => Ok(()),
        }
    }

    /// The registry: the listed built-in rules (all when absent) and the
    /// data rules, every material resolved in `materials`.
    pub fn build(
        &self,
        materials: &MaterialRegistry,
        growth: Arc<dyn GrowthSource>,
    ) -> Result<RuleRegistry, RuleError> {
        let all: Vec<&str> = BUILTIN_RULES.iter().map(|(_, n)| *n).collect();
        let names: Vec<&str> = match &self.builtins {
            Some(list) => list.iter().map(String::as_str).collect(),
            None => all,
        };
        let mut r = builtins_with(&names, materials, growth, self)?;
        for c in &self.rule {
            r.register(DataRule::new(c, materials)?)?;
        }
        Ok(r)
    }
}
