//! The generator's catalogue: every stage kind a pipeline may
//! name, with its parameters' keys, types, units, defaults and allowed
//! ranges, and the validation that refuses a config breaking them with
//! the stage, the key and the range named.
//!
//! Everything here is derived from the stages' `serde` configs, so a new
//! parameter appears in the catalogue by being added to its config: the
//! default comes from the config's `Default`, the type from its TOML
//! value, the unit from the key's suffix (`_cm`, `_m`, `_permille`,
//! ...). Ranges are a short table of the limits the stages need
//! ([`RANGES`]) plus two rules every config obeys: a two-number range
//! (`height_cm = [750, 1150]`) and a `_min_`/`_max_` pair
//! (`lake_radius_min_cm`, `lake_radius_max_cm`) list the smaller first.
//!
//! A game's own stage kinds appear with the defaults they were registered
//! with ([`crate::GeneratorRegistry::register_with_defaults`]).

use serde::Serialize;

use crate::registry::GenError;
use crate::terrain::StageConfig;

/// What a parameter holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ParamType {
    /// A whole number (every built-in length, share and count).
    Integer,
    /// A real number (a game's stage may use them; built-in stages do
    /// not, so their configs hash exactly).
    Float,
    /// `true` or `false`.
    Boolean,
    /// Text: a material, a species or biome name, a shape kind.
    Text,
    /// A list of values (`bands`, `height_cm = [lo, hi]`).
    List,
    /// A table of named values (`biomes = { meadow = 2 }`).
    Table,
}

/// One parameter of a stage kind.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ParamInfo {
    /// The key: dotted for a sub-table (`rivers.width_head_cm`), `[]`
    /// for each entry of a repeated table (`species[].height_cm`, one
    /// `[[stage.species]]` table each).
    pub key: String,
    /// What it holds.
    #[serde(rename = "type")]
    pub ty: ParamType,
    /// Its value when the key is left out.
    pub default: toml::Value,
    /// Its unit, from the key's suffix (`cm`, `m`, `permille`, `ppm`,
    /// `percent`, `voxels`, `m3`, `l/s`, `per km2`), if it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<&'static str>,
    /// The values it may take, inclusive, if limited.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<(i64, i64)>,
}

/// One stage kind.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StageInfo {
    /// The `kind` a `[[stage]]` table names.
    pub kind: String,
    /// Whether the engine builds it (else a game registered it).
    pub builtin: bool,
    /// What it adds to the world.
    pub summary: String,
    /// Its parameters, sorted by key.
    pub params: Vec<ParamInfo>,
}

/// The built-in kinds, in the default pipeline order, and what each adds.
const BUILTIN: &[(&str, &str)] = &[
    (
        "relief",
        "The ground height: continents, mountains, valleys, plateaus, terraces, crags, canyons, chasms.",
    ),
    (
        "strata",
        "Soil, sand, gravel and rock bands on cliffs; karst limestone in cave regions.",
    ),
    (
        "biomes",
        "The climate's biomes ([[stage.biome]]) and the region landforms (the hills).",
    ),
    (
        "caves",
        "Near-surface tunnels, caverns and entrances; deep cave floors ([[stage.layer]]) and lava.",
    ),
    (
        "ores",
        "Ore veins ([[stage.ore]]) in the lining of cave walls.",
    ),
    (
        "grotto",
        "Dripstone, crystals, glowing mushrooms and moss in the deep caves ([[stage.feature]]).",
    ),
    (
        "collapse",
        "Sinkholes: collapsed caverns with rubble cones, and shafts.",
    ),
    (
        "flora",
        "Grass blades, flowers, clover, pebbles and mushrooms.",
    ),
    ("props", "Boulders, outcrops, moss and fallen logs."),
    (
        "trees",
        "Trees and shrubs of the species table ([[stage.species]]).",
    ),
    (
        "formations",
        "Spires, hoodoos and arches ([[stage.formation]]).",
    ),
    (
        "islands",
        "Floating islands with their own flora and trees.",
    ),
    (
        "water",
        "Seas, lakes with outlets, static rivers ([stage.rivers]).",
    ),
    (
        "scatter",
        "Upright columns of one material, one per grid cell by chance.",
    ),
    (
        "structures",
        "Ruined structures on placement sets ([[stage.set]]): layouts fitted to the ground and weathered.",
    ),
];

/// The limits stages need: `(kind, key, min, max)`, keys as
/// [`ParamInfo::key`].
pub const RANGES: &[(&str, &str, i64, i64)] = &[
    ("relief", "continent_wavelength_m", 100, 100_000),
    ("relief", "warp_wavelength_m", 10, 100_000),
    ("relief", "mountain_region_wavelength_m", 10, 100_000),
    ("relief", "mountain_region_permille", 0, 1000),
    ("relief", "mountain_wavelength_m", 10, 100_000),
    ("relief", "mountain_octaves", 1, 8),
    ("relief", "valley_wavelength_m", 10, 100_000),
    ("relief", "crag_permille", 0, 1000),
    ("relief", "canyon_region_permille", 0, 1000),
    ("relief", "chasm_region_permille", 0, 1000),
    ("relief", "detail.octaves", 1, 10),
    ("relief", "detail.gain_permille", 50, 950),
    ("relief", "detail.steep_gain_permille", 50, 950),
    ("relief", "detail.valley_permille", 0, 1000),
    ("relief", "detail.outcrop_permille", 0, 1000),
    ("relief", "detail.outcrop_flat_permille", 0, 1000),
    ("relief", "fjords.width_permille", 1, 1000),
    ("relief", "fjords.reach_permille", 1, 600),
    ("relief", "fjords.head_cm", 0, 3000),
    ("strata", "karst_region_permille", 0, 1000),
    ("biomes", "blend_permille", 1, 1000),
    ("biomes", "grass_scale_permille", 0, 4000),
    ("biomes", "biome[].roughness_permille", 0, 2000),
    ("biomes", "biome[].lake_ice_cm", 0, 1000),
    ("caves", "max_lod", 0, 7),
    ("caves", "threshold_ppm", 0, 1_000_000),
    ("caves", "region_start_permille", 0, 1000),
    ("caves", "region_full_permille", 0, 1000),
    ("caves", "layer[].region_permille", 0, 1000),
    ("ores", "shell_permille", 0, 1000),
    ("flora", "coarse_hide_permille", 0, 20_000),
    ("flora", "blade_lods", 1, 2),
    ("flora", "coarse_bare_permille", 0, 20_000),
    ("trees", "tree_cell_cm", 300, 1500),
    ("trees", "shrub_cell_cm", 200, 1500),
    ("trees", "stand_cell_cm", 0, 1500),
    ("trees", "coarse_stands_from_lod", 0, 7),
    ("trees", "no_shrubs_from_lod", 0, 7),
    ("trees", "species[].height_cm", 0, 1600),
    ("trees", "species[].crown_radius_cm", 0, 500),
    ("trees", "species[].colour_variation_permille", 0, 1000),
    ("trees", "species[].vines_permille", 0, 1000),
    ("water", "lakes_per_km2", 0, 1000),
    ("water", "lake_cell_m", 16, 4096),
    ("water", "lake_lobe_permille", 0, 400),
    ("water", "outlet_percent", 0, 100),
    ("water", "rivers.rivers_per_km2", 0, 1000),
    ("water", "rivers.width_head_cm", 13, 5000),
    ("water", "rivers.width_mouth_cm", 13, 5000),
    ("water", "rivers.cell_m", 16, 4096),
    ("water", "rivers.step_cm", 100, 5000),
    ("water", "rivers.max_steps", 1, 1024),
    ("water", "rivers.flow_length_m", 1, 100_000),
    ("scatter", "cell_cm", 50, 100_000),
    ("scatter", "chance_permille", 0, 1000),
];

/// The unit a key's suffix names.
fn unit_of(key: &str) -> Option<&'static str> {
    const SUFFIXES: &[(&str, &str)] = &[
        ("_per_km2", "per km2"),
        ("_permille", "permille"),
        ("_percent", "percent"),
        ("_ppm", "ppm"),
        ("_l_s", "l/s"),
        ("_m3", "m3"),
        ("_vox", "voxels"),
        ("_cm", "cm"),
        ("_km2", "per km2"),
        ("_m", "m"),
    ];
    SUFFIXES
        .iter()
        .find(|(s, _)| key.ends_with(s))
        .map(|&(_, u)| u)
}

fn type_of(v: &toml::Value) -> ParamType {
    match v {
        toml::Value::Integer(_) => ParamType::Integer,
        toml::Value::Float(_) => ParamType::Float,
        toml::Value::Boolean(_) => ParamType::Boolean,
        toml::Value::Array(_) => ParamType::List,
        toml::Value::Table(_) => ParamType::Table,
        _ => ParamType::Text,
    }
}

/// The default of one entry of each repeated table of the built-in
/// kinds (their configs' defaults list none).
fn entry_default(kind: &str, key: &str) -> Option<toml::Value> {
    use crate::terrain::{BiomeConfig, config, landforms, structures, trees};
    let v = match (kind, key) {
        ("biomes", "biome") => toml::Value::try_from(BiomeConfig::default()),
        ("biomes", "regions.landform") => {
            toml::Value::try_from(landforms::LandformConfig::default())
        }
        ("caves", "layer") => toml::Value::try_from(config::CaveLayerConfig::default()),
        ("ores", "ore") => toml::Value::try_from(config::OreConfig::default()),
        ("grotto", "feature") => toml::Value::try_from(config::GrottoFeature::default()),
        ("formations", "formation") => toml::Value::try_from(config::FormationConfig::default()),
        ("trees", "species") => toml::Value::try_from(trees::species::SpeciesConfig::default()),
        ("structures", "set") => toml::Value::try_from(structures::SetConfig::default()),
        ("structures", "set[].exclude") => {
            toml::Value::try_from(structures::ExcludeConfig::default())
        }
        ("structures", "set[].jigsaw.pool") => {
            toml::Value::try_from(structures::jigsaw::PoolConfig::default())
        }
        ("structures", "set[].jigsaw.piece") => {
            toml::Value::try_from(structures::jigsaw::PieceConfig::default())
        }
        ("structures", "set[].jigsaw.piece[].socket") => {
            toml::Value::try_from(structures::jigsaw::SocketConfig::default())
        }
        ("structures", "set[].jigsaw.piece[].prim") => {
            toml::Value::try_from(structures::jigsaw::PrimConfig::default())
        }
        _ => return None,
    };
    v.ok()
}

/// The parameters of the table `t` of kind `kind` under `prefix`.
fn walk(kind: &str, prefix: &str, t: &toml::Table, out: &mut Vec<ParamInfo>) {
    for (k, v) in t {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match v {
            toml::Value::Table(sub) if !sub.is_empty() && !is_map(kind, &key) => {
                walk(kind, &key, sub, out)
            }
            toml::Value::Array(a) if a.is_empty() || a[0].is_table() => {
                let entry = a.first().cloned().or_else(|| entry_default(kind, &key));
                if let Some(toml::Value::Table(e)) = entry {
                    walk(kind, &format!("{key}[]"), &e, out);
                    continue;
                }
                out.push(param(kind, key, v.clone()));
            }
            _ => out.push(param(kind, key, v.clone())),
        }
    }
}

/// Tables whose keys are names (a species' biome weights), listed as one
/// parameter.
fn is_map(kind: &str, key: &str) -> bool {
    matches!(
        (kind, key),
        ("trees", "species[].biomes")
            | ("biomes", "biome[].landforms")
            | ("structures", "set[].palette")
            | ("structures", "set[].params")
    )
}

fn param(kind: &str, key: String, default: toml::Value) -> ParamInfo {
    let leaf = key.rsplit('.').next().unwrap_or(&key);
    ParamInfo {
        ty: type_of(&default),
        unit: unit_of(leaf),
        range: RANGES
            .iter()
            .find(|(k, p, _, _)| *k == kind && *p == key)
            .map(|&(_, _, a, b)| (a, b))
            .or_else(|| generic_range(leaf)),
        key,
        default,
    }
}

/// Ranges every config obeys by its keys' names: chances in per mille,
/// percentages.
fn generic_range(leaf: &str) -> Option<(i64, i64)> {
    if leaf.ends_with("chance_permille") {
        Some((0, 1000))
    } else if leaf.ends_with("_percent") {
        Some((0, 100))
    } else {
        None
    }
}

/// The parameters of a stage of kind `kind` whose default `[[stage]]`
/// table (without `kind`) is `defaults`.
pub fn params_of(kind: &str, defaults: &toml::Table) -> Vec<ParamInfo> {
    let mut out = Vec::new();
    walk(kind, "", defaults, &mut out);
    out
}

/// The default `[[stage]]` table (without `kind`) of built-in kind
/// `kind`.
pub fn builtin_defaults(kind: &str) -> Option<toml::Table> {
    let mut t: toml::Table = toml::from_str(&format!("kind = {kind:?}")).ok()?;
    // A table naming only the kind deserialises to the defaults.
    let config: StageConfig = toml::Value::Table(t.clone()).try_into().ok()?;
    t = match toml::Value::try_from(config).ok()? {
        toml::Value::Table(t) => t,
        _ => return None,
    };
    t.remove("kind");
    Some(t)
}

/// Every built-in stage kind, in the default pipeline order.
pub fn builtin_stages() -> Vec<StageInfo> {
    BUILTIN
        .iter()
        .map(|&(kind, summary)| StageInfo {
            kind: kind.into(),
            builtin: true,
            summary: summary.into(),
            params: builtin_defaults(kind)
                .map(|d| params_of(kind, &d))
                .unwrap_or_default(),
        })
        .collect()
}

/// Check the `[[stage]]` table `t` (without `kind`) of a stage of kind
/// `kind` against the ranges ([`RANGES`] and the key-name rules) and the
/// ordering rules (see the module docs): the first broken one.
pub fn validate_table(kind: &str, t: &toml::Table) -> Result<(), GenError> {
    check(kind, "", t)
}

fn invalid(kind: &str, reason: String) -> GenError {
    GenError::Invalid {
        stage: kind.into(),
        reason,
    }
}

fn check(kind: &str, prefix: &str, t: &toml::Table) -> Result<(), GenError> {
    let path = |k: &str| {
        if prefix.is_empty() {
            k.to_owned()
        } else {
            format!("{prefix}.{k}")
        }
    };
    for (k, v) in t {
        let key = path(k);
        match v {
            toml::Value::Integer(n) => {
                let leaf_range = RANGES
                    .iter()
                    .find(|(kk, p, _, _)| *kk == kind && *p == key)
                    .map(|&(_, _, a, b)| (a, b))
                    .or_else(|| generic_range(k));
                if let Some((a, b)) = leaf_range
                    && !(a..=b).contains(n)
                {
                    let unit = unit_of(k).map_or(String::new(), |u| format!(" {u}"));
                    return Err(invalid(
                        kind,
                        format!("{key} = {n} is out of range {a}..={b}{unit}"),
                    ));
                }
                if k.contains("_min")
                    && let Some(toml::Value::Integer(m)) = t.get(&k.replacen("_min", "_max", 1))
                    && n > m
                {
                    return Err(invalid(
                        kind,
                        format!(
                            "{key} = {n} is more than {} = {m}",
                            path(&k.replacen("_min", "_max", 1))
                        ),
                    ));
                }
            }
            toml::Value::Array(a) => {
                if let [toml::Value::Integer(lo), toml::Value::Integer(hi)] = a.as_slice() {
                    // Two ints are a range, except a jigsaw pool's weights.
                    if lo > hi && k != "weights" {
                        return Err(invalid(
                            kind,
                            format!("{key} = [{lo}, {hi}]: the first value is the smaller"),
                        ));
                    }
                    if let Some(&(_, _, a, b)) =
                        RANGES.iter().find(|(kk, p, _, _)| *kk == kind && *p == key)
                        && (*lo < a || *hi > b)
                    {
                        return Err(invalid(
                            kind,
                            format!("{key} = [{lo}, {hi}] is out of range {a}..={b}"),
                        ));
                    }
                }
                for e in a {
                    if let toml::Value::Table(e) = e {
                        check(kind, &format!("{key}[]"), e)?;
                    }
                }
            }
            toml::Value::Table(sub) => check(kind, &key, sub)?,
            _ => {}
        }
    }
    Ok(())
}

impl StageConfig {
    /// Check the parameters against the catalogue's ranges and ordering
    /// rules ([`validate_table`]); [`StageConfig::build`] does.
    pub fn validate(&self) -> Result<(), GenError> {
        let toml::Value::Table(mut t) =
            toml::Value::try_from(self).map_err(|e| GenError::Stage {
                kind: self.name().into(),
                message: e.to_string(),
            })?
        else {
            return Ok(());
        };
        t.remove("kind");
        validate_table(self.name(), &t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_kind_lists_its_parameters_with_defaults() {
        let all = builtin_stages();
        assert_eq!(all.len(), BUILTIN.len());
        for s in &all {
            assert!(StageConfig::is_builtin(&s.kind), "{}", s.kind);
            assert!(!s.params.is_empty(), "{} lists parameters", s.kind);
        }
        let water = all.iter().find(|s| s.kind == "water").expect("water");
        let w = water
            .params
            .iter()
            .find(|p| p.key == "rivers.width_head_cm")
            .expect("a sub-table's key");
        assert_eq!(w.ty, ParamType::Integer);
        assert_eq!(w.unit, Some("cm"));
        assert_eq!(w.range, Some((13, 5000)));
        let trees = all.iter().find(|s| s.kind == "trees").expect("trees");
        let h = trees
            .params
            .iter()
            .find(|p| p.key == "species[].height_cm")
            .expect("a repeated table's key, from its entry default");
        assert_eq!(h.ty, ParamType::List);
        assert!(
            trees.params.iter().any(|p| p.key == "species[].biomes"),
            "name maps are one parameter"
        );
        // Every range the table names is a real key of its kind.
        for &(kind, key, _, _) in RANGES {
            let s = all
                .iter()
                .find(|s| s.kind == kind)
                .expect("a built-in kind");
            assert!(
                s.params.iter().any(|p| p.key == key),
                "{kind}: no parameter {key}"
            );
        }
    }

    #[test]
    fn validation_names_the_stage_the_key_and_the_range() {
        let bad = |text: &str| {
            let t: toml::Table = toml::from_str(text).expect("toml");
            let kind = t["kind"].as_str().expect("kind").to_owned();
            let mut t = t;
            t.remove("kind");
            validate_table(&kind, &t).expect_err("refused").to_string()
        };
        let e = bad("kind = \"water\"\n[rivers]\ncell_m = 4");
        assert!(
            e.contains("water") && e.contains("rivers.cell_m = 4") && e.contains("16..=4096"),
            "{e}"
        );
        let e = bad("kind = \"water\"\nlake_radius_min_cm = 900\nlake_radius_max_cm = 800");
        assert!(
            e.contains("lake_radius_min_cm = 900 is more than lake_radius_max_cm"),
            "{e}"
        );
        let e = bad("kind = \"trees\"\n[[species]]\nheight_cm = [900, 500]");
        assert!(e.contains("species[].height_cm = [900, 500]"), "{e}");
        let e = bad("kind = \"scatter\"\nchance_permille = 1200");
        assert!(e.contains("0..=1000"), "{e}");
        for s in builtin_stages() {
            let d = builtin_defaults(&s.kind).expect("defaults");
            validate_table(&s.kind, &d).expect("the defaults are valid");
        }
    }
}
