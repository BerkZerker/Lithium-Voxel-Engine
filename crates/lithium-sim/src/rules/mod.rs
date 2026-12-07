//! The built-in rules (simulation.md §9; simulation-math §7-§9): fire,
//! grass (the carpet and its blades) and lava (fluids.md). Each knows
//! its materials by **role** ([`RuleRoles`], `rules.toml` `[roles]`),
//! resolved by name in the world's registry (a content pack may name and
//! number them as it likes; a pack without them fails with
//! [`RuleError::MissingMaterial`]), and keeps its numbers in data tables
//! (the fire's `[[fuel]]` rows, [`Flammability`]) so a game retunes them
//! without writing a rule.
//!
//! Ids 0-999 are the engine's and never move (saves map them by name);
//! retired ids (40, `damage_heal`) are never reused;
//! [`builtins`] registers them all, and a game removes the ones it does
//! not want ([`RuleRegistry::remove`]) or adds its own from
//! [`crate::FIRST_GAME_RULE`] up.

use std::sync::Arc;

use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use crate::growth::GrowthSource;
use crate::rule::{MaterialSet, RuleError, RuleId, RuleRegistry};

pub mod data;
pub mod fire;
pub mod grass;
pub mod lava;
pub mod reactions;

pub use data::{DataRule, RulesFile, TransformConfig};
pub use fire::{
    BurnRule, EmberPlaceRule, FireConfig, FireRule, Flammability, Fuel, FuelRow, Ignition,
};
pub use grass::{BladeRegrowRule, BladeSproutRule, GrassDeathRule, GrassSpreadRule, GrowthConfig};
pub use lava::{LavaConfig, LavaCoolRule, LavaFlowRule};
pub use reactions::ReactionsFile;

/// `fire_ignite`: fuel next to embers catches fire.
pub const FIRE_IGNITE: RuleId = RuleId(1);
/// `fire_burn`: an ember dims, then burns out to its product.
pub const FIRE_BURN: RuleId = RuleId(2);
/// `ember_place`: an ember a command placed gets its burn-out.
pub const EMBER_PLACE: RuleId = RuleId(3);
/// `grass_spread`: disturbed, exposed dirt or ash next to grass grows it.
pub const GRASS_SPREAD: RuleId = RuleId(10);
/// `grass_death`: grass under an opaque voxel turns to dirt.
pub const GRASS_DEATH: RuleId = RuleId(11);
/// `blade_sprout`: new grass grows the generator's blade.
pub const BLADE_SPROUT: RuleId = RuleId(12);
/// `blade_regrow`: grass whose blade was cut grows it back.
pub const BLADE_REGROW: RuleId = RuleId(13);
/// `lava_flow`: lava flows slowly downhill and sets fire to fuel.
pub const LAVA_FLOW: RuleId = RuleId(60);
/// `lava_cool`: lava that stood long enough becomes rock.
pub const LAVA_COOL: RuleId = RuleId(61);

/// The built-in rules' `(id, name)` table (what saves name them by),
/// available without building a registry (`--no-sim` loads).
pub const BUILTIN_RULES: &[(u16, &str)] = &[
    (FIRE_IGNITE.0, "fire_ignite"),
    (FIRE_BURN.0, "fire_burn"),
    (EMBER_PLACE.0, "ember_place"),
    (GRASS_SPREAD.0, "grass_spread"),
    (GRASS_DEATH.0, "grass_death"),
    (BLADE_SPROUT.0, "blade_sprout"),
    (BLADE_REGROW.0, "blade_regrow"),
    (LAVA_FLOW.0, "lava_flow"),
    (LAVA_COOL.0, "lava_cool"),
];

/// The name of built-in rule `id`.
pub(crate) fn name_of(id: RuleId) -> &'static str {
    BUILTIN_RULES
        .iter()
        .find(|(i, _)| *i == id.0)
        .map_or("unknown", |(_, n)| n)
}

/// The materials the built-in rules work with, by role: `rules.toml`'s
/// `[roles]` table. The rules know a material only through its role here,
/// so a pack names its own (a world whose fires leave `soot` sets `ash =
/// "soot"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleRoles {
    /// A burning voxel: what fire spreads as and what a placed fire is.
    pub ember: String,
    /// An ember burning out.
    pub ember_dying: String,
    /// What burnt ground cover and an ember on open ground leave; grass
    /// grows back on it.
    pub ash: String,
    /// What burnt wood leaves.
    pub charcoal: String,
    /// Living ground cover: spreads onto disturbed dirt and ash, dies to
    /// dirt under cover, sprouts the generator's blades and grows them
    /// back when cut, burns to ash.
    pub grass: String,
    /// The bare ground grass dies to and spreads onto.
    pub dirt: String,
    /// What flows slowly and sets fire to what it touches.
    #[serde(default = "default_lava")]
    pub lava: String,
    /// What lava cools to.
    #[serde(default = "default_basalt")]
    pub basalt: String,
}

fn default_lava() -> String {
    "lava".into()
}

fn default_basalt() -> String {
    "basalt".into()
}

impl RuleRoles {
    /// The material names role `role` (a [`RuleRoles`] field name) holds.
    fn names(&self, role: &str) -> &[String] {
        match role {
            "ember" => std::slice::from_ref(&self.ember),
            "ember_dying" => std::slice::from_ref(&self.ember_dying),
            "ash" => std::slice::from_ref(&self.ash),
            "charcoal" => std::slice::from_ref(&self.charcoal),
            "grass" => std::slice::from_ref(&self.grass),
            "dirt" => std::slice::from_ref(&self.dirt),
            "lava" => std::slice::from_ref(&self.lava),
            "basalt" => std::slice::from_ref(&self.basalt),
            _ => unreachable!("NEEDS names only RuleRoles fields"),
        }
    }
}

/// Material ids the built-in rules use, resolved from their
/// [`RuleRoles`].
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// [`RuleRoles::ember`].
    pub ember: u8,
    /// [`RuleRoles::ember_dying`].
    pub ember_dying: u8,
    /// [`RuleRoles::ash`].
    pub ash: u8,
    /// [`RuleRoles::charcoal`].
    pub charcoal: u8,
    /// [`RuleRoles::dirt`].
    pub dirt: u8,
    /// [`RuleRoles::grass`].
    pub grass: u8,
    /// [`RuleRoles::lava`].
    pub lava: u8,
    /// [`RuleRoles::basalt`].
    pub basalt: u8,
}

/// The roles each built-in rule needs (a pack without one of their
/// materials cannot run that rule; [`builtins_with`] says which).
const NEEDS: &[(&str, &[&str])] = &[
    (
        "fire_ignite",
        &["ember", "ember_dying", "ash", "charcoal", "grass"],
    ),
    (
        "fire_burn",
        &["ember", "ember_dying", "ash", "charcoal", "grass"],
    ),
    (
        "ember_place",
        &["ember", "ember_dying", "ash", "charcoal", "grass"],
    ),
    ("grass_spread", &["ash", "dirt", "grass"]),
    ("grass_death", &["ash", "dirt", "grass"]),
    ("blade_sprout", &["ash", "dirt", "grass"]),
    ("blade_regrow", &["ash", "dirt", "grass"]),
    ("lava_flow", &["lava"]),
    ("lava_cool", &["lava", "basalt"]),
];

/// Built-in rules left out, not refused, when the pack lacks their
/// materials: a world without lava runs no lava rules.
const OPTIONAL: &[&str] = &["lava_flow", "lava_cool"];

impl Palette {
    /// Resolve every role of `roles` in `materials`; fails on the first
    /// material missing.
    pub fn resolve(roles: &RuleRoles, materials: &MaterialRegistry) -> Result<Self, RuleError> {
        for (rule, _) in NEEDS.iter().filter(|(r, _)| !OPTIONAL.contains(r)) {
            Self::check(roles, materials, rule)?;
        }
        Ok(Self::lenient(roles, materials))
    }

    /// Every role of `roles` in `materials`, 0 (air) where the pack lacks
    /// the material; check a rule's needs with [`Palette::check`] before
    /// using it.
    pub fn lenient(roles: &RuleRoles, materials: &MaterialRegistry) -> Self {
        let id = |name: &str| materials.id_of(name).unwrap_or(0);
        Self {
            ember: id(&roles.ember),
            ember_dying: id(&roles.ember_dying),
            ash: id(&roles.ash),
            charcoal: id(&roles.charcoal),
            dirt: id(&roles.dirt),
            grass: id(&roles.grass),
            lava: id(&roles.lava),
            basalt: id(&roles.basalt),
        }
    }

    /// Whether `materials` has every material built-in rule `rule` needs
    /// in `roles`.
    pub fn check(
        roles: &RuleRoles,
        materials: &MaterialRegistry,
        rule: &str,
    ) -> Result<(), RuleError> {
        let needs = NEEDS
            .iter()
            .find(|(r, _)| *r == rule)
            .ok_or_else(|| RuleError::UnknownBuiltin(rule.to_owned()))?
            .1;
        let missing = needs
            .iter()
            .flat_map(|role| roles.names(role))
            .find(|m| materials.id_of(m).is_none());
        match missing {
            Some(m) => Err(RuleError::MissingMaterial {
                rule: rule.into(),
                material: m.clone(),
            }),
            None => Ok(()),
        }
    }

    /// The burning materials.
    pub fn burning(&self) -> MaterialSet {
        MaterialSet::of(&[self.ember, self.ember_dying])
    }
}

/// The built-in rules called `names` (a content pack's `rules.toml`
/// `builtins` list), each checked against `materials`, with `file`'s
/// roles, fuel table and growth settings (a pack's `rules.toml`; its
/// `builtins` and data rules are not read here, [`RulesFile::build`]
/// does). The registry also holds the
/// fire's [`Ignition`] for whatever else sets fires (a game's).
pub fn builtins_with(
    names: &[&str],
    materials: &MaterialRegistry,
    growth: Arc<dyn GrowthSource>,
    file: &RulesFile,
) -> Result<RuleRegistry, RuleError> {
    let settings = &file.growth;
    if let Some(p) = settings.problem().or_else(|| file.lava.problem()) {
        return Err(RuleError::File(p));
    }
    let pal = Palette::lenient(&file.roles, materials);
    let fuel = Flammability::from_rows(&file.fuel, materials);
    let mut r = RuleRegistry::new();
    r.set_ignition(Arc::new(Ignition {
        ember: pal.ember,
        fuel: fuel.clone(),
    }));
    for &name in names {
        if let Err(e) = Palette::check(&file.roles, materials, name) {
            if OPTIONAL.contains(&name) {
                log::debug!("rules: {name} left out: {e}");
                continue;
            }
            return Err(e);
        }
        match name {
            "fire_ignite" => r.register(FireRule::new(pal, fuel.clone(), file.fire))?,
            "fire_burn" => r.register(BurnRule::new(pal, fuel.clone()))?,
            "ember_place" => r.register(EmberPlaceRule::new(pal))?,
            "grass_spread" => r.register(GrassSpreadRule::new(pal, *settings))?,
            "grass_death" => r.register(GrassDeathRule::new(pal, *settings))?,
            "blade_sprout" => r.register(BladeSproutRule::new(pal, growth.clone()))?,
            "blade_regrow" => r.register(BladeRegrowRule::new(pal, *settings))?,
            "lava_flow" => {
                r.register(LavaFlowRule::new(pal, fuel.clone(), file.lava, materials))?
            }
            "lava_cool" => r.register(LavaCoolRule::new(pal, file.lava))?,
            other => return Err(RuleError::UnknownBuiltin(other.to_owned())),
        }
    }
    Ok(r)
}
