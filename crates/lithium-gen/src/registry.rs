//! The generator registry: the stage kinds a `generator.toml` may name
//! beyond the built-in ones. A game registers its kinds before building
//! the pipeline; the registry is closed afterwards
//! ([`GeneratorRegistry::close`]), so every machine builds the same
//! stages from the same file.

use std::collections::BTreeMap;
use std::sync::Arc;

use lithium_core::MaterialRegistry;
use thiserror::Error;

use crate::pipeline::GeneratorStage;
use crate::terrain::StageConfig;

/// Why a pipeline could not be built.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum GenError {
    /// `generator.toml` is not valid TOML or has the wrong shape.
    #[error("generator.toml: {0}")]
    Parse(String),
    /// A `[[stage]]` table names a kind nobody registered.
    #[error(
        "unknown generator stage kind {0:?} (built in: relief, strata, biomes, caves, ores, grotto, collapse, flora, props, trees, formations, islands, water, structures, scatter; `lithium gen-stages` lists every kind and its parameters)"
    )]
    UnknownKind(String),
    /// A stage's parameters were refused.
    #[error("stage {kind:?}: {message}")]
    Stage {
        /// The stage kind.
        kind: String,
        /// What was wrong.
        message: String,
    },
    /// A built-in stage appears twice.
    #[error("stage {0:?} appears twice")]
    Duplicate(String),
    /// A built-in stage needs another one.
    #[error("stage {stage:?} needs the {needs:?} stage")]
    Requires {
        /// The stage.
        stage: String,
        /// The stage it needs.
        needs: String,
    },
    /// A stage was resolved against another material table than the one
    /// it is used with ([`crate::GeneratorPipeline::check_materials`]): it
    /// writes a material as an id the table gives another name (or lacks).
    #[error(
        "stage {stage:?} writes material {material:?} as id {id}, but the content pack's id {id} is {found:?}; build the stage against the pack's materials"
    )]
    Material {
        /// The stage.
        stage: String,
        /// The material's name when the stage was built.
        material: String,
        /// Its id then.
        id: u8,
        /// What the pack calls that id.
        found: Option<String>,
    },
    /// A stage names a material the pack does not have.
    #[error("stage {stage:?} names material {material:?}, which the content pack lacks")]
    UnknownMaterial {
        /// The stage.
        stage: String,
        /// The material name.
        material: String,
    },
    /// A stage's parameters are inconsistent.
    #[error("stage {stage:?}: {reason}")]
    Invalid {
        /// The stage.
        stage: String,
        /// Why.
        reason: String,
    },
    /// Registration after [`GeneratorRegistry::close`].
    #[error("the generator registry is closed (register stage kinds before building the world)")]
    Closed,
}

/// A material named in a stage's parameters (`generator.toml`): stages
/// store names and resolve them to ids once, when the stage is built
/// against the pack's material table ([`resolve_material`]). A `Cow` so
/// parameter structs keep `const` defaults.
pub type MaterialName = std::borrow::Cow<'static, str>;

/// The id of material `name` in `materials`, or the error naming stage
/// `stage` (what every built-in stage resolves its names with).
pub fn resolve_material(
    materials: &MaterialRegistry,
    stage: &str,
    name: &str,
) -> Result<u8, GenError> {
    materials
        .id_of(name)
        .ok_or_else(|| GenError::UnknownMaterial {
            stage: stage.into(),
            material: name.into(),
        })
}

/// Builds a game's stage from its `[[stage]]` table (without `kind`) and
/// the pack's materials.
pub type StageFactory = Arc<
    dyn Fn(&toml::Table, &MaterialRegistry) -> Result<Arc<dyn GeneratorStage>, GenError>
        + Send
        + Sync,
>;

/// Stage kinds a game adds to the built-in ones (see the module docs).
#[derive(Clone)]
pub struct GeneratorRegistry {
    kinds: BTreeMap<String, StageFactory>,
    /// The default tables kinds were registered with
    /// ([`GeneratorRegistry::register_with_defaults`]), for the catalogue.
    defaults: BTreeMap<String, (String, toml::Table)>,
    /// The structure layouts a `structures` stage may name: the built-in
    /// ones and the game's ([`GeneratorRegistry::register_layout`]).
    layouts: crate::terrain::structures::Layouts,
    closed: bool,
}

impl std::fmt::Debug for GeneratorRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneratorRegistry")
            .field("kinds", &self.kinds.keys().collect::<Vec<_>>())
            .field("layouts", &self.layouts.keys().collect::<Vec<_>>())
            .field("closed", &self.closed)
            .finish()
    }
}

impl Default for GeneratorRegistry {
    fn default() -> Self {
        Self {
            kinds: BTreeMap::new(),
            defaults: BTreeMap::new(),
            layouts: crate::terrain::structures::builtin_layouts(),
            closed: false,
        }
    }
}

impl GeneratorRegistry {
    /// Only the built-in kinds and structure layouts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Let a `structures` stage's sets name the layout `name`
    /// (`layout = "name"`): a game's structure program
    /// ([`crate::terrain::structures::layout::StructureLayout`]). A
    /// built-in layout cannot be replaced.
    pub fn register_layout(
        &mut self,
        name: &str,
        layout: std::sync::Arc<dyn crate::terrain::structures::layout::StructureLayout>,
    ) -> Result<(), GenError> {
        if self.closed {
            return Err(GenError::Closed);
        }
        if name == "jigsaw" || self.layouts.contains_key(name) {
            return Err(GenError::Duplicate(name.to_owned()));
        }
        self.layouts.insert(name.to_owned(), layout);
        Ok(())
    }

    /// The structure layouts sets may name (built in and registered).
    pub fn layouts(&self) -> impl Iterator<Item = &str> {
        self.layouts.keys().map(String::as_str)
    }

    /// Let `generator.toml` name `kind`, built by `factory`. A built-in
    /// kind cannot be replaced (insert a stage of your own kind instead).
    pub fn register(
        &mut self,
        kind: &str,
        factory: impl Fn(&toml::Table, &MaterialRegistry) -> Result<Arc<dyn GeneratorStage>, GenError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), GenError> {
        if self.closed {
            return Err(GenError::Closed);
        }
        if StageConfig::is_builtin(kind) || self.kinds.contains_key(kind) {
            return Err(GenError::Duplicate(kind.to_owned()));
        }
        self.kinds.insert(kind.to_owned(), Arc::new(factory));
        Ok(())
    }

    /// [`GeneratorRegistry::register`] with the kind's default
    /// `[[stage]]` table (without `kind`) and a line on what it adds: the
    /// catalogue ([`GeneratorRegistry::catalog`]) lists its parameters,
    /// and [`GeneratorRegistry::parse`] checks its tables against the
    /// key-name rules ([`crate::catalog::validate_table`]).
    pub fn register_with_defaults(
        &mut self,
        kind: &str,
        summary: &str,
        defaults: toml::Table,
        factory: impl Fn(&toml::Table, &MaterialRegistry) -> Result<Arc<dyn GeneratorStage>, GenError>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), GenError> {
        self.register(kind, factory)?;
        self.defaults
            .insert(kind.to_owned(), (summary.to_owned(), defaults));
        Ok(())
    }

    /// Every stage kind a `generator.toml` may name: the built-in ones in
    /// the default pipeline order, then the registered ones (sorted), with
    /// their parameters (a kind registered without defaults lists none).
    pub fn catalog(&self) -> Vec<crate::catalog::StageInfo> {
        let mut all = crate::catalog::builtin_stages();
        for kind in self.kinds.keys() {
            let (summary, params) = self.defaults.get(kind).map_or_else(
                || (String::new(), Vec::new()),
                |(s, d)| (s.clone(), crate::catalog::params_of(kind, d)),
            );
            all.push(crate::catalog::StageInfo {
                kind: kind.clone(),
                builtin: false,
                summary,
                params,
            });
        }
        all
    }

    /// The registered kinds, sorted.
    pub fn kinds(&self) -> impl Iterator<Item = &str> {
        self.kinds.keys().map(String::as_str)
    }

    /// Refuse further registration.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Whether [`GeneratorRegistry::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The stages of `generator.toml` text, in order.
    pub fn parse(
        &self,
        text: &str,
        materials: &MaterialRegistry,
    ) -> Result<Vec<Arc<dyn GeneratorStage>>, GenError> {
        let mut doc: toml::Table =
            toml::from_str(text).map_err(|e| GenError::Parse(e.to_string()))?;
        let list = doc
            .remove("stage")
            .unwrap_or(toml::Value::Array(Vec::new()));
        if let Some(key) = doc.keys().next() {
            return Err(GenError::Parse(format!(
                "unknown key {key:?} (a generator file is a list of [[stage]] tables)"
            )));
        }
        let toml::Value::Array(list) = list else {
            return Err(GenError::Parse("`stage` must be an array of tables".into()));
        };
        let mut stages = Vec::with_capacity(list.len());
        for v in list {
            let toml::Value::Table(mut table) = v else {
                return Err(GenError::Parse(
                    "every `stage` entry must be a table".into(),
                ));
            };
            let kind = match table.get("kind") {
                Some(toml::Value::String(k)) => k.clone(),
                _ => return Err(GenError::Parse("a stage needs `kind = \"...\"`".into())),
            };
            if StageConfig::is_builtin(&kind) {
                let config: StageConfig =
                    toml::Value::Table(table)
                        .try_into()
                        .map_err(|e: toml::de::Error| GenError::Stage {
                            kind: kind.clone(),
                            message: e.to_string(),
                        })?;
                if let StageConfig::Structures(c) = &config {
                    config.validate()?;
                    let stage: Arc<dyn GeneratorStage> =
                        Arc::new(crate::terrain::stages::Structures::with_layouts(
                            c.clone(),
                            &self.layouts,
                            materials,
                        )?);
                    stages.push(stage);
                } else {
                    stages.push(config.build(materials)?);
                }
            } else {
                let factory = self
                    .kinds
                    .get(&kind)
                    .ok_or_else(|| GenError::UnknownKind(kind.clone()))?;
                table.remove("kind");
                if self.defaults.contains_key(&kind) {
                    crate::catalog::validate_table(&kind, &table)?;
                }
                stages.push(factory(&table, materials)?);
            }
        }
        Ok(stages)
    }
}
