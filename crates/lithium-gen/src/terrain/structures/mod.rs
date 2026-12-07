//! Structures (generation.md §16, generation-math §13): ruins placed on
//! jittered grids, built by layout programs from analytic primitives,
//! fitted to the ground and weathered by the decay pipeline. Everything
//! is a pure function of the seed, the stage's parameters and the
//! position: a structure is built once per placement cell and cached
//! ([`place::StructureCache`]), never stored per chunk, and every level
//! of detail rasterises the same primitives at its own voxel centres.
//!
//! - [`StructuresConfig`]: the `structures` stage's `[[stage.set]]`
//!   tables (placement, site limits, age, palette, layout parameters).
//! - [`layout::StructureLayout`]: the program a set names; the built-in
//!   ones are in `layouts/`, a game registers more
//!   ([`crate::GeneratorRegistry::register_layout`]) or writes one as
//!   data (`layout = "jigsaw"`).
//! - [`decay`]: age, skyline, fracture, erosion, material ageing, rubble
//!   and overgrowth.

pub mod decay;
pub mod jigsaw;
pub mod layout;
pub mod layouts;
pub mod place;
pub mod raster;
pub mod shape;
pub mod site;
pub mod sockets;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;

use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use crate::registry::GenError;
use decay::DecayField;
use jigsaw::JigsawConfig;
use layout::{Adapt, StructureLayout};
use site::SiteLimits;

/// The layouts a `structures` stage may name, by name.
pub type Layouts = BTreeMap<String, Arc<dyn StructureLayout>>;

/// Placement salt of the structures (each set adds its own `salt`).
pub(crate) const STRUCTURE_SALT: u32 = 0x5C7A_17E3;
/// Generator feature number of the structures' noises.
pub(crate) const FEATURE: u32 = 144;
/// Most sets a stage lists.
pub const MAX_SETS: usize = 32;
/// Most palette roles a set names.
pub const MAX_ROLES: usize = 32;

/// The size class of a set: what the plan's budgets and the locator
/// group by (small up to 15 m, medium 15-60 m, large 60-250 m,
/// underground).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeClass {
    /// Up to 15 m.
    #[default]
    Small,
    /// 15-60 m.
    Medium,
    /// 60-250 m.
    Large,
    /// Below the ground.
    Underground,
}

/// A set's override of its layout's terrain adaptation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptConfig {
    /// What the layout asks per footprint.
    #[default]
    Layout,
    /// Leave the ground alone.
    None,
    /// Level the ground to the floor and blend it back.
    Foundation,
    /// Cut higher ground down to the floor.
    Cut,
    /// Raise lower ground to the floor.
    Bury,
}

/// A set must keep this far from another set's structures.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExcludeConfig {
    /// The other set (listed earlier: the earlier set wins).
    pub set: String,
    /// Least distance between the two starts, metres.
    pub within_m: u32,
}

/// One placement set (`[[stage.set]]`): where a layout's structures
/// stand and how they weather. Lengths in centimetres or metres, shares
/// in per mille, so the config hashes exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SetConfig {
    /// The set's name (the locator, exclusions and errors name it).
    pub name: String,
    /// The layout program (built in, registered, or `jigsaw`).
    pub layout: String,
    /// Placement salt: sets with different salts do not align.
    pub salt: u32,
    /// Grid cell: at most one structure per square this wide, metres.
    pub spacing_m: u32,
    /// Least distance between two starts of the set, metres (the start
    /// is jittered over `spacing - separation` of its cell).
    pub separation_m: u32,
    /// Chance a cell holds a start, per mille (before the site tests).
    pub chance_permille: u32,
    /// Size class.
    pub size: SizeClass,
    /// Farthest any part reaches from the start, metres (larger
    /// structures are refused).
    pub max_extent_m: u32,
    /// The biomes it stands in (empty: any).
    pub biomes: Vec<String>,
    /// Sets it keeps away from.
    pub exclude: Vec<ExcludeConfig>,
    /// Highest minus lowest ground under a footprint, centimetres.
    pub max_relief_cm: u32,
    /// No water this far around a footprint, metres.
    pub water_clear_m: u32,
    /// Band around a footprint where the ground blends back, centimetres.
    pub fade_cm: u32,
    /// Lowest ground over the sea a footprint stands on, centimetres.
    pub ground_min_cm: u32,
    /// The terrain adaptation (default: the layout's).
    pub adapt: AdaptConfig,
    /// Age range, per mille (0: new, 1000: barely a trace).
    pub age_permille: [u32; 2],
    /// Moss on wall tops at full age, per mille of the top.
    pub moss_permille: u32,
    /// Vine strands at full age, per mille of a face.
    pub vine_permille: u32,
    /// Loot table name (read by the loot hook; no engine stage generates loot).
    pub loot: String,
    /// Material chains per role, new to ruined
    /// (`wall = ["brick", "stone_cracked"]`).
    pub palette: BTreeMap<String, Vec<String>>,
    /// The layout's own numbers (`length_min_cm = 3000`, ...).
    pub params: BTreeMap<String, i32>,
    /// A data layout's pieces and pools (`layout = "jigsaw"`).
    pub jigsaw: JigsawConfig,
}

impl Default for SetConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            layout: String::new(),
            salt: 0,
            spacing_m: 400,
            separation_m: 120,
            chance_permille: 500,
            size: SizeClass::Small,
            max_extent_m: 16,
            biomes: Vec::new(),
            exclude: Vec::new(),
            max_relief_cm: 250,
            water_clear_m: 6,
            fade_cm: 400,
            ground_min_cm: 150,
            adapt: AdaptConfig::Layout,
            age_permille: [400, 900],
            moss_permille: 550,
            vine_permille: 120,
            loot: String::new(),
            palette: BTreeMap::new(),
            params: BTreeMap::new(),
            jigsaw: JigsawConfig::default(),
        }
    }
}

/// Parameters of the `structures` stage.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StructuresConfig {
    /// No structure reaches within this distance of the origin, metres.
    pub spawn_clear_m: u32,
    /// The decay field's intensity everywhere, per mille (a factor on
    /// every set's age).
    pub decay_permille: u32,
    /// How much more a Scar crater's centre ages a ruin, per mille of its
    /// age (1000: twice), falling to none at the crater's reach.
    pub scar_decay_permille: u32,
    /// The placement sets, in priority order (an earlier set wins an
    /// overlap).
    #[serde(rename = "set")]
    pub sets: Vec<SetConfig>,
}

impl Default for StructuresConfig {
    fn default() -> Self {
        Self {
            spawn_clear_m: 120,
            decay_permille: 1000,
            scar_decay_permille: 1000,
            sets: Vec::new(),
        }
    }
}

/// One set resolved against the layouts and materials.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedSet {
    pub(crate) name: String,
    pub(crate) layout: Arc<dyn StructureLayout>,
    pub(crate) salt: u32,
    pub(crate) spacing: f32,
    pub(crate) separation: f32,
    pub(crate) chance: f32,
    pub(crate) size: SizeClass,
    pub(crate) extent: f32,
    pub(crate) biomes: Vec<String>,
    /// `(earlier set, least start distance)`.
    pub(crate) exclude: Vec<(usize, f32)>,
    pub(crate) limits: SiteLimits,
    pub(crate) adapt: Option<Adapt>,
    pub(crate) age: (f32, f32),
    pub(crate) moss: f32,
    pub(crate) vines: f32,
    pub(crate) loot: String,
    /// Role names, then each role's material chain.
    pub(crate) roles: Vec<String>,
    pub(crate) chains: Vec<Vec<u8>>,
    pub(crate) params: BTreeMap<String, i32>,
}

impl ResolvedSet {
    /// Farthest anything of the set reaches from a start (its parts,
    /// rubble, the fade of its footprints), metres.
    pub(crate) fn reach(&self) -> f32 {
        self.extent + self.limits.fade + 4.0
    }

    /// The chain of role `name`, if the palette has it.
    pub(crate) fn role_index(&self, name: &str) -> Option<usize> {
        self.roles.iter().position(|r| r == name)
    }
}

/// The `structures` stage's parameters resolved against the layouts and
/// the materials.
#[derive(Debug, Clone)]
pub struct StructureSet {
    pub(crate) sets: Vec<ResolvedSet>,
    pub(crate) spawn_clear: f32,
    pub(crate) field: DecayField,
}

/// The layouts the engine builds in.
pub fn builtin_layouts() -> Layouts {
    layouts::builtin()
}

impl StructureSet {
    /// `config` resolved with `layouts` (plus the data `jigsaw` layout)
    /// and `materials`: every set's layout must exist and its palette must
    /// name the layout's roles in materials the pack has.
    pub fn new(
        config: &StructuresConfig,
        layouts: &Layouts,
        materials: &MaterialRegistry,
    ) -> Result<Self, GenError> {
        let invalid = |reason: String| GenError::Invalid {
            stage: "structures".into(),
            reason,
        };
        if config.sets.len() > MAX_SETS {
            return Err(invalid(format!("at most {MAX_SETS} sets")));
        }
        let mut sets: Vec<ResolvedSet> = Vec::new();
        for s in &config.sets {
            let layout: Arc<dyn StructureLayout> = if s.layout == "jigsaw" {
                Arc::new(
                    jigsaw::Jigsaw::new(&s.jigsaw)
                        .map_err(|e| invalid(format!("set {:?}: {e}", s.name)))?,
                )
            } else {
                layouts.get(&s.layout).cloned().ok_or_else(|| {
                    invalid(format!(
                        "set {:?} names layout {:?}, which is not built in or registered",
                        s.name, s.layout
                    ))
                })?
            };
            if s.spacing_m < 16 || s.separation_m >= s.spacing_m {
                return Err(invalid(format!(
                    "set {:?}: spacing_m at least 16 and more than separation_m",
                    s.name
                )));
            }
            if sets.iter().any(|o| o.name == s.name) {
                return Err(invalid(format!("set {:?} appears twice", s.name)));
            }
            for r in layout.roles() {
                if !s.palette.contains_key(r) {
                    return Err(invalid(format!(
                        "set {:?}: the palette names no role {r:?} (layout {:?} writes it)",
                        s.name, s.layout
                    )));
                }
            }
            if s.palette.len() > MAX_ROLES {
                return Err(invalid(format!(
                    "set {:?}: at most {MAX_ROLES} roles",
                    s.name
                )));
            }
            let mut roles = Vec::new();
            let mut chains = Vec::new();
            for (role, chain) in &s.palette {
                if chain.is_empty() {
                    return Err(invalid(format!(
                        "set {:?}: role {role:?} lists no material",
                        s.name
                    )));
                }
                let ids = chain
                    .iter()
                    .map(|m| crate::registry::resolve_material(materials, "structures", m))
                    .collect::<Result<Vec<u8>, _>>()?;
                roles.push(role.clone());
                chains.push(ids);
            }
            let mut exclude = Vec::new();
            for e in &s.exclude {
                let j = sets.iter().position(|o| o.name == e.set).ok_or_else(|| {
                    invalid(format!(
                        "set {:?} excludes {:?}, which is not listed before it",
                        s.name, e.set
                    ))
                })?;
                exclude.push((j, e.within_m as f32));
            }
            let pm = |v: u32| v.min(1000) as f32 / 1000.0;
            sets.push(ResolvedSet {
                name: s.name.clone(),
                layout,
                salt: s.salt,
                spacing: s.spacing_m as f32,
                separation: s.separation_m as f32,
                chance: pm(s.chance_permille),
                size: s.size,
                extent: s.max_extent_m.max(1) as f32,
                biomes: s.biomes.clone(),
                exclude,
                limits: SiteLimits {
                    max_relief: s.max_relief_cm as f32 / 100.0,
                    water_clear: s.water_clear_m as f32,
                    fade: s.fade_cm as f32 / 100.0,
                    min_above_sea: s.ground_min_cm as f32 / 100.0,
                },
                adapt: match s.adapt {
                    AdaptConfig::Layout => None,
                    AdaptConfig::None => Some(Adapt::None),
                    AdaptConfig::Foundation => Some(Adapt::Foundation),
                    AdaptConfig::Cut => Some(Adapt::Cut),
                    AdaptConfig::Bury => Some(Adapt::Bury),
                },
                age: (pm(s.age_permille[0]), pm(s.age_permille[1])),
                moss: pm(s.moss_permille),
                vines: pm(s.vine_permille),
                loot: s.loot.clone(),
                roles,
                chains,
                params: s.params.clone(),
            });
        }
        Ok(Self {
            sets,
            spawn_clear: config.spawn_clear_m as f32,
            field: DecayField {
                base: config.decay_permille as f32 / 1000.0,
                scar: config.scar_decay_permille as f32 / 1000.0,
            },
        })
    }

    /// Every material a set's palette names.
    pub fn material_ids(&self) -> Vec<u8> {
        let mut v: Vec<u8> = self
            .sets
            .iter()
            .flat_map(|s| s.chains.iter().flatten().copied())
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The sets' names, in order.
    pub fn set_names(&self) -> Vec<&str> {
        self.sets.iter().map(|s| s.name.as_str()).collect()
    }

    /// The decay field (the Scar's craters feed it).
    pub fn decay_field(&self) -> DecayField {
        self.field
    }

    /// Farthest any set's structure reaches from its start, metres.
    pub fn reach(&self) -> f32 {
        self.sets.iter().map(|s| s.reach()).fold(0.0, f32::max)
    }
}
