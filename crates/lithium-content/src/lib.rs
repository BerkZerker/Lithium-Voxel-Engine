//! Lithium content packs (`docs/systems/extending.md` "Content packs").
//!
//! A content pack is a directory a game ships next to its binary:
//!
//! | File | What it holds | Parsed by |
//! |---|---|---|
//! | `pack.toml` | name and version (saves and recordings refuse another) | [`PackId`] |
//! | `materials.toml` | the material table: looks and physics | `MaterialRegistry::from_toml` |
//! | `generator.toml` | the generator stages and their parameters | `GeneratorPipeline::from_toml` |
//! | `rules.toml` | the built-in tick rules to run, plus data rules | `RulesFile::from_toml` |
//! | `tools.toml` | force tool presets, gusts and the torch | `tools_from_toml`, `torch_from_toml` |
//! | `sounds.toml` | footsteps, material sounds, ambience categories, rule, tool and event sounds | `SoundTable::from_toml` |
//! | `music.toml` | the music tracks, how they follow one another and how places colour them | `MusicConfig::from_toml` |
//! | `sway.toml` | how foliage moves in the wind: per sway class gains, bend height, largest displacement; the trees' swing | `SwaySettings::from_toml` |
//! | `wind.toml` | the world's wind a new world starts from: speeds, gust and turbulence sizes, the slow cycle of strength and direction | `WindPack::from_toml` |
//! | `sky.toml` | the day (length, start hour), the sun's path, the moon, the stars, the clouds, the night exposure | `SkySettings::from_toml` |
//! | `particles.toml` | the particle caps, how remnants fly and what they stamp, falling leaves, dust | `ParticleSettings::from_toml` |
//! | `look.toml` | the image pipeline's defaults: field of view, exposure, display transform, sun size, haze and fog, colour variation | `LookSettings::from_toml` |
//! | `player.toml` | the player: its walking box, the controller that moves it and the walker's numbers | `PlayerConfig::from_toml` |
//! | `reactions.toml` | the heat field (`[heat]`, its sources) and the material reactions | `ReactionsFile::from_toml` |
//! | `items.toml` | the items the hotbar and the inventory hold, their categories, the default hotbar | [`ItemRegistry::from_toml`] |
//! | `patterns.toml` | the placement patterns: masonry, stone, plank and pane families with their parameters and default materials | `patterns_from_toml` |
//! | `ui.toml` | the menus' and HUD's look: colours, drawing style (flat or voxel), corners, spacing, text sizes, fonts | [`UiTheme::from_toml`] |
//! | `viewmodels.toml` | the held view: the hand tools' voxel models, the hands, the animations and which item shows which model | `ViewModelSet::from_toml` |
//!
//! Every file is required: a pack that lacks one is refused with
//! [`ContentError::Missing`] naming it, and the engine keeps no Rust copy
//! of a file to fall back on. A file may be empty or leave keys out where
//! its parser gives them defaults (an empty `reactions.toml`: no heat
//! field and no reactions; an empty `patterns.toml`: no patterns; an
//! empty `viewmodels.toml`: nothing drawn in the hands). Sample
//! files a `sounds.toml` names must each be listed in
//! `sounds/LICENSES.toml` (CC0 or CC BY); a built-in pack's sample files, if it has any, are
//! built in too. Each
//! crate parses its own file; [`ContentPack`] ties them together and
//! builds what a session needs ([`ContentPack::pipeline`],
//! [`ContentPack::rules`]). The engine's public test world lives in
//! `content/example` (its own materials and world, the parsers' key
//! defaults written out). The default pack, this crate's `pack/`,
//! is built into the crate ([`ContentPack::builtin`]), so a
//! binary runs from anywhere; a build with
//! `LITHIUM_DEFAULT_PACK=DIR` makes another pack the default and the
//! built-in one ([`DEFAULT_CONTENT_DIR`]).
//!
//! The Rust API is the second door: a game registers its own stage kinds
//! ([`lithium_gen::GeneratorRegistry`]), rules
//! ([`lithium_sim::RuleRegistry::register`]), tools and commands in code,
//! next to or instead of the files.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lithium_audio::samples::{SampleError, check_licences};
use lithium_audio::table::{SoundFileError, SoundTable};
use lithium_core::command::GustRegistry;
use lithium_core::destruct::{
    ToolFileError, ToolRegistry, carry_from_toml, tools_from_toml, torch_from_toml,
};
use lithium_core::look::LookSettings;
use lithium_core::materials::data::MaterialFileError;
use lithium_core::object::carry::CarrySettings;
use lithium_core::place::SharedPattern;
use lithium_core::place::file::{PatternFileError, patterns_from_toml};
use lithium_core::sky::SkySettings;
use lithium_core::sway::SwaySettings;
use lithium_core::torch::TorchSettings;
use lithium_core::viewmodel::{ViewModelFileError, ViewModelSet};
use lithium_core::wind::WindPack;
use lithium_core::{MaterialRegistry, World};
use lithium_entity::PlayerConfig;
use lithium_gen::{GenError, GeneratorPipeline, GeneratorRegistry};
use lithium_sim::particles::ParticleSettings;
use lithium_sim::rules::{ReactionsFile, RulesFile};
use lithium_sim::{GrowthSource, RuleError, RuleRegistry, TerrainGrowth};
use thiserror::Error;

pub use items::{HOTBAR_SLOTS, Item, ItemFileError, ItemRegistry, ItemUse};
pub use ui::{Rgba, UiColors, UiShape, UiSpacing, UiStyle, UiText, UiTheme, UiThemeError};

pub mod ui;

/// The default content pack directory, chosen when the engine is built
/// (`LITHIUM_DEFAULT_PACK`, a directory relative to the workspace root,
/// this crate's `pack/` when unset). [`ContentPack::find`]
/// loads it when it exists, else the copy built in from it
/// ([`ContentPack::builtin`]).
pub const DEFAULT_CONTENT_DIR: &str = env!("LITHIUM_DEFAULT_PACK_DIR");
/// Environment variable naming a content directory.
pub const CONTENT_DIR_ENV: &str = "LITHIUM_CONTENT_DIR";

/// File names in a pack directory.
pub mod files {
    /// Name and version.
    pub const PACK: &str = "pack.toml";
    /// Material table.
    pub const MATERIALS: &str = "materials.toml";
    /// Generator stages.
    pub const GENERATOR: &str = "generator.toml";
    /// Tick rules.
    pub const RULES: &str = "rules.toml";
    /// Tools and gusts.
    pub const TOOLS: &str = "tools.toml";
    /// Sounds.
    pub const SOUNDS: &str = "sounds.toml";
    /// Music.
    pub const MUSIC: &str = "music.toml";
    /// Foliage motion.
    pub const SWAY: &str = "sway.toml";
    /// The world's wind.
    pub const WIND: &str = "wind.toml";
    /// The sky and the time of day.
    pub const SKY: &str = "sky.toml";
    /// Particles.
    pub const PARTICLES: &str = "particles.toml";
    /// The look of the image.
    pub const LOOK: &str = "look.toml";
    /// The player: its box, controller and walker numbers.
    pub const PLAYER: &str = "player.toml";
    /// Heat and reactions.
    pub const REACTIONS: &str = "reactions.toml";
    /// Hotbar and inventory items.
    pub const ITEMS: &str = "items.toml";
    /// Placement patterns.
    pub const PATTERNS: &str = "patterns.toml";
    /// The menus' and HUD's look.
    pub const UI: &str = "ui.toml";
    /// The held view: models, hands, animations.
    pub const VIEW_MODELS: &str = "viewmodels.toml";
    /// Every pack file: a pack ships each one.
    pub const ALL: [&str; 18] = [
        PACK,
        MATERIALS,
        GENERATOR,
        RULES,
        TOOLS,
        SOUNDS,
        MUSIC,
        SWAY,
        WIND,
        SKY,
        PARTICLES,
        LOOK,
        PLAYER,
        REACTIONS,
        ITEMS,
        PATTERNS,
        UI,
        VIEW_MODELS,
    ];
}

/// The built-in pack's files and samples ([`DEFAULT_CONTENT_DIR`], read
/// when the crate is built).
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_pack.rs"));
}

/// Why a content pack could not be loaded or used.
#[derive(Debug, Error)]
pub enum ContentError {
    /// The pack lacks one of its files (every pack file is required).
    #[error("{path}: missing (a pack ships every pack file)")]
    Missing {
        /// The file.
        path: PathBuf,
    },
    /// A file could not be read.
    #[error("reading {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// The error.
        source: std::io::Error,
    },
    /// `pack.toml` is malformed.
    #[error("{path}: {message}")]
    Pack {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        message: String,
    },
    /// `sky.toml` was refused.
    #[error("{path}: {source}")]
    Sky {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        source: lithium_core::sky::SkyFileError,
    },
    /// `particles.toml` was refused, or its deposit table names a
    /// material the pack lacks.
    #[error("{path}: {message}")]
    Particles {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        message: String,
    },
    /// `look.toml` was refused.
    #[error("{path}: {source}")]
    Look {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        source: lithium_core::look::LookFileError,
    },
    /// `player.toml` was refused.
    #[error("{path}: {source}")]
    Player {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        source: lithium_entity::PlayerConfigError,
    },
    /// `sway.toml` was refused.
    #[error("{path}: {source}")]
    Sway {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        source: lithium_core::sway::SwayFileError,
    },
    /// `wind.toml` was refused.
    #[error("{path}: {source}")]
    Wind {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        source: lithium_core::wind::WindFileError,
    },
    /// `materials.toml` was refused.
    #[error("{path}: {source}")]
    Materials {
        /// The file.
        path: PathBuf,
        /// The error.
        source: MaterialFileError,
    },
    /// `generator.toml` was refused, or a stage does not fit the pack's
    /// materials.
    #[error("{path}: {source}")]
    Generator {
        /// The file.
        path: PathBuf,
        /// The error.
        source: GenError,
    },
    /// `rules.toml` was refused, or a rule lacks a material.
    #[error("{path}: {source}")]
    Rules {
        /// The file.
        path: PathBuf,
        /// The error.
        source: RuleError,
    },
    /// `tools.toml` was refused.
    #[error("{path}: {source}")]
    Tools {
        /// The file.
        path: PathBuf,
        /// The error.
        source: ToolFileError,
    },
    /// `reactions.toml` was refused, or a row or source names a material
    /// the pack lacks.
    #[error("{path}: {source}")]
    Reactions {
        /// The file.
        path: PathBuf,
        /// The error.
        source: RuleError,
    },
    /// `items.toml` was refused, or an item names a material, tool or
    /// gust the pack lacks.
    #[error("{path}: {source}")]
    Items {
        /// The file.
        path: PathBuf,
        /// The error.
        source: ItemFileError,
    },
    /// `viewmodels.toml` was refused, or it names a material or an item
    /// the pack lacks.
    #[error("{path}: {source}")]
    ViewModels {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        source: ViewModelFileError,
    },
    /// `ui.toml` was refused.
    #[error("{path}: {source}")]
    Ui {
        /// The file.
        path: PathBuf,
        /// What was wrong.
        source: UiThemeError,
    },
    /// `patterns.toml` was refused.
    #[error("{path}: {source}")]
    Patterns {
        /// The file.
        path: PathBuf,
        /// The error.
        source: PatternFileError,
    },
    /// `sounds.toml` was refused.
    #[error("{path}: {source}")]
    Sounds {
        /// The file.
        path: PathBuf,
        /// The error.
        source: SoundFileError,
    },
    /// `music.toml` was refused.
    #[error("{path}: {source}")]
    Music {
        /// The file.
        path: PathBuf,
        /// The error.
        source: lithium_audio::music::MusicFileError,
    },
    /// A sample `sounds.toml` names has no accepted licence entry.
    #[error("{path}: {source}")]
    Samples {
        /// The pack directory.
        path: PathBuf,
        /// The error.
        source: SampleError,
    },
}

/// A content pack's identity (`pack.toml`): what saves and recordings
/// record and refuse to load with another.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackId {
    /// Pack name.
    pub name: String,
    /// Pack version (bump it whenever a world made with the pack would
    /// change).
    pub version: String,
}

/// Where a pack came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackSource {
    /// A directory.
    Dir(PathBuf),
    /// The pack built into the binary.
    Builtin,
}

/// A loaded content pack (see the crate docs).
#[derive(Debug, Clone)]
pub struct ContentPack {
    /// Name and version.
    pub id: PackId,
    /// Where it was loaded from.
    pub source: PackSource,
    /// The material table.
    pub materials: MaterialRegistry,
    /// `generator.toml` (the stages are built per seed:
    /// [`ContentPack::pipeline`]).
    pub generator: String,
    /// `rules.toml`.
    pub rules: RulesFile,
    /// Force tool presets.
    pub tools: ToolRegistry,
    /// Gust presets.
    pub gusts: GustRegistry,
    /// The torch (`tools.toml` `[torch]`).
    pub torch: TorchSettings,
    /// What the objects item carries and how it throws (`tools.toml`
    /// `[carry]`).
    pub carry: CarrySettings,
    /// Sounds (`sounds.toml`).
    pub sounds: SoundTable,
    /// Music (`music.toml`): the tracks live in the pack's directory, so
    /// a pack built into the binary plays none.
    pub music: lithium_audio::music::MusicConfig,
    /// Foliage motion (`sway.toml`).
    pub sway: SwaySettings,
    /// The wind a new world starts from (`wind.toml`).
    pub wind: WindPack,
    /// The sky and the day (`sky.toml`).
    pub sky: SkySettings,
    /// Particles (`particles.toml`).
    pub particles: ParticleSettings,
    /// The look of the image (`look.toml`).
    pub look: LookSettings,
    /// The player (`player.toml`).
    pub player: Arc<PlayerConfig>,
    /// Heat and reactions (`reactions.toml`).
    pub reactions: ReactionsFile,
    /// Hotbar and inventory items (`items.toml`).
    pub items: ItemRegistry,
    /// Placement patterns (`patterns.toml`).
    /// [`ContentPack::install`] registers them on the world.
    pub patterns: Vec<SharedPattern>,
    /// The menus' and HUD's look (`ui.toml`).
    pub ui: UiTheme,
    /// The held view (`viewmodels.toml`).
    pub view_models: ViewModelSet,
}

/// The files of one pack as text (every one is required).
struct Texts {
    pack: String,
    materials: String,
    generator: String,
    rules: String,
    tools: String,
    sounds: String,
    music: String,
    sway: String,
    wind: String,
    sky: String,
    particles: String,
    look: String,
    player: String,
    reactions: String,
    items: String,
    patterns: String,
    ui: String,
    view_models: String,
}

impl ContentPack {
    /// The built-in pack, from the copy built into this crate (the pack
    /// in [`DEFAULT_CONTENT_DIR`] when the crate was built).
    pub fn builtin() -> Self {
        let texts = Texts {
            pack: embedded::PACK.into(),
            materials: embedded::MATERIALS.into(),
            generator: embedded::GENERATOR.into(),
            rules: embedded::RULES.into(),
            tools: embedded::TOOLS.into(),
            sounds: embedded::SOUNDS.into(),
            music: embedded::MUSIC.into(),
            sway: embedded::SWAY.into(),
            wind: embedded::WIND.into(),
            sky: embedded::SKY.into(),
            particles: embedded::PARTICLES.into(),
            look: embedded::LOOK.into(),
            player: embedded::PLAYER.into(),
            reactions: embedded::REACTIONS.into(),
            items: embedded::ITEMS.into(),
            patterns: embedded::PATTERNS.into(),
            ui: embedded::UI.into(),
            view_models: embedded::VIEW_MODELS.into(),
        };
        Self::parse(texts, PackSource::Builtin, Path::new("<built-in pack>"))
            .expect("the built-in pack is valid (checked by the content tests)")
    }

    /// Load the pack in `dir` (see the crate docs for the files).
    pub fn load(dir: &Path) -> Result<Self, ContentError> {
        let read = |name: &str| {
            let path = dir.join(name);
            std::fs::read_to_string(&path).map_err(|source| match source.kind() {
                std::io::ErrorKind::NotFound => ContentError::Missing { path },
                _ => ContentError::Io { path, source },
            })
        };
        let texts = Texts {
            pack: read(files::PACK)?,
            materials: read(files::MATERIALS)?,
            generator: read(files::GENERATOR)?,
            rules: read(files::RULES)?,
            tools: read(files::TOOLS)?,
            sounds: read(files::SOUNDS)?,
            music: read(files::MUSIC)?,
            sway: read(files::SWAY)?,
            wind: read(files::WIND)?,
            sky: read(files::SKY)?,
            particles: read(files::PARTICLES)?,
            look: read(files::LOOK)?,
            player: read(files::PLAYER)?,
            reactions: read(files::REACTIONS)?,
            items: read(files::ITEMS)?,
            patterns: read(files::PATTERNS)?,
            ui: read(files::UI)?,
            view_models: read(files::VIEW_MODELS)?,
        };
        let pack = Self::parse(texts, PackSource::Dir(dir.to_path_buf()), dir)?;
        log::info!(
            "content pack {:?} {:?} from {}",
            pack.id.name,
            pack.id.version,
            dir.display()
        );
        Ok(pack)
    }

    /// The pack for this run: `dir` if given (it must load), else the
    /// directory in `$LITHIUM_CONTENT_DIR`, else [`DEFAULT_CONTENT_DIR`]
    /// when present, else [`ContentPack::builtin`].
    pub fn find(dir: Option<&Path>) -> Result<Self, ContentError> {
        let chosen = dir.map(Path::to_path_buf).or_else(|| {
            std::env::var_os(CONTENT_DIR_ENV)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        });
        match chosen {
            Some(d) => Self::load(&d),
            None if Path::new(DEFAULT_CONTENT_DIR).join(files::PACK).exists() => {
                Self::load(Path::new(DEFAULT_CONTENT_DIR))
            }
            None => {
                log::info!("content pack: the built-in default");
                Ok(Self::builtin())
            }
        }
    }

    fn parse(t: Texts, source: PackSource, dir: &Path) -> Result<Self, ContentError> {
        let at = |name: &str| dir.join(name);
        let id: PackId = toml::from_str(&t.pack).map_err(|e| ContentError::Pack {
            path: at(files::PACK),
            message: e.to_string(),
        })?;
        let materials = MaterialRegistry::from_toml(&t.materials).map_err(|source| {
            ContentError::Materials {
                path: at(files::MATERIALS),
                source,
            }
        })?;
        let generator = t.generator;
        let rules = {
            let err = |source| ContentError::Rules {
                path: at(files::RULES),
                source,
            };
            let r = RulesFile::from_toml(&t.rules).map_err(err)?;
            r.check(&materials).map_err(err)?;
            r
        };
        let (tools, gusts, torch, carry) = {
            let err = |source| ContentError::Tools {
                path: at(files::TOOLS),
                source,
            };
            let (tools, gusts) = tools_from_toml(&t.tools).map_err(err)?;
            (
                tools,
                gusts,
                torch_from_toml(&t.tools).map_err(err)?,
                carry_from_toml(&t.tools).map_err(err)?,
            )
        };
        let sounds = SoundTable::from_toml(&t.sounds).map_err(|source| ContentError::Sounds {
            path: at(files::SOUNDS),
            source,
        })?;
        let mut music =
            lithium_audio::music::MusicConfig::from_toml(&t.music).map_err(|source| {
                ContentError::Music {
                    path: at(files::MUSIC),
                    source,
                }
            })?;
        if let PackSource::Dir(d) = &source {
            music.root = Some(d.clone());
        }
        let sway = SwaySettings::from_toml(&t.sway).map_err(|source| ContentError::Sway {
            path: at(files::SWAY),
            source,
        })?;
        let wind = WindPack::from_toml(&t.wind).map_err(|source| ContentError::Wind {
            path: at(files::WIND),
            source,
        })?;
        let sky = SkySettings::from_toml(&t.sky).map_err(|source| ContentError::Sky {
            path: at(files::SKY),
            source,
        })?;
        let particles = {
            let err = |message: String| ContentError::Particles {
                path: at(files::PARTICLES),
                message,
            };
            let p = ParticleSettings::from_toml(&t.particles).map_err(|e| err(e.to_string()))?;
            if let Some(name) = p.unknown_material(&materials) {
                return Err(err(format!("deposit: no material named {name:?}")));
            }
            p
        };
        let look = LookSettings::from_toml(&t.look).map_err(|source| ContentError::Look {
            path: at(files::LOOK),
            source,
        })?;
        let player = Arc::new(PlayerConfig::from_toml(&t.player).map_err(|source| {
            ContentError::Player {
                path: at(files::PLAYER),
                source,
            }
        })?);
        let reactions = {
            let err = |source| ContentError::Reactions {
                path: at(files::REACTIONS),
                source,
            };
            let f = ReactionsFile::from_toml(&t.reactions).map_err(err)?;
            // Refuse materials the pack lacks now, not at the first tick.
            f.heat_field(&materials).map_err(err)?;
            f.rule(&materials).map_err(err)?;
            f
        };
        let items = {
            let err = |source| ContentError::Items {
                path: at(files::ITEMS),
                source,
            };
            let r = ItemRegistry::from_toml(&t.items).map_err(err)?;
            r.check(&materials, &tools, &gusts).map_err(err)?;
            r
        };
        let patterns = patterns_from_toml(&t.patterns, &materials).map_err(|source| {
            ContentError::Patterns {
                path: at(files::PATTERNS),
                source,
            }
        })?;
        let ui = UiTheme::from_toml(&t.ui).map_err(|source| ContentError::Ui {
            path: at(files::UI),
            source,
        })?;
        let view_models = {
            let err = |source| ContentError::ViewModels {
                path: at(files::VIEW_MODELS),
                source,
            };
            let v = ViewModelSet::from_toml(&t.view_models).map_err(err)?;
            v.check(&materials).map_err(err)?;
            if let Some((name, _)) = v.items().find(|(n, _)| items.get(n).is_none()) {
                return Err(err(ViewModelFileError::Invalid(format!(
                    "item {name:?} is not in items.toml"
                ))));
            }
            v
        };
        if let PackSource::Dir(d) = &source {
            check_licences(d, &sounds.sample_files()).map_err(|source| ContentError::Samples {
                path: d.clone(),
                source,
            })?;
        }
        let pack = Self {
            id,
            source,
            materials,
            generator,
            rules,
            tools,
            gusts,
            torch,
            carry,
            sounds,
            music,
            sway,
            wind,
            sky,
            particles,
            look,
            player,
            reactions,
            items,
            patterns,
            ui,
            view_models,
        };
        // Refuse a generator that does not fit the materials now, not at
        // the first chunk.
        match pack.pipeline(0, &GeneratorRegistry::new()) {
            // A stage kind a game registers in code is checked when the
            // game builds the pipeline with its registry.
            Ok(_)
            | Err(ContentError::Generator {
                source: GenError::UnknownKind(_),
                ..
            }) => {}
            Err(e) => return Err(e),
        }
        Ok(pack)
    }

    /// The pack's directory (sample files are relative to it), if it was
    /// loaded from one.
    pub fn dir(&self) -> Option<&Path> {
        match &self.source {
            PackSource::Dir(d) => Some(d),
            PackSource::Builtin => None,
        }
    }

    /// Where this pack's sample files are: its directory, or the default
    /// pack's files built into this crate for [`ContentPack::builtin`].
    pub fn sample_source(&self) -> lithium_audio::samples::SampleSource {
        use lithium_audio::samples::SampleSource;
        match &self.source {
            PackSource::Dir(d) => SampleSource::Dir(d.clone()),
            PackSource::Builtin => SampleSource::Embedded(embedded::SAMPLES),
        }
    }

    /// The bytes of the font file `rel` (relative to the pack, as
    /// `ui.toml` names it): read from the pack's directory, or the
    /// built-in pack's copy (its `fonts/` are embedded).
    pub fn font_bytes(&self, rel: &str) -> std::io::Result<std::borrow::Cow<'static, [u8]>> {
        match &self.source {
            PackSource::Dir(d) => std::fs::read(d.join(rel)).map(std::borrow::Cow::Owned),
            PackSource::Builtin => {
                let rel = rel.trim_start_matches("./").replace('\\', "/");
                embedded::FONTS
                    .iter()
                    .find(|(p, _)| *p == rel)
                    .map(|(_, b)| std::borrow::Cow::Borrowed(*b))
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            format!("the built-in pack has no font {rel} (only files under fonts/ are built in)"),
                        )
                    })
            }
        }
    }

    /// The file `name` of this pack, for error messages.
    fn path(&self, name: &str) -> PathBuf {
        match &self.source {
            PackSource::Dir(d) => d.join(name),
            PackSource::Builtin => PathBuf::from(format!("<built-in>/{name}")),
        }
    }

    /// The generator for `seed`: `generator.toml`'s stages (kinds a game
    /// added come from `registry`), checked against the pack's materials.
    pub fn pipeline(
        &self,
        seed: u64,
        registry: &GeneratorRegistry,
    ) -> Result<GeneratorPipeline, ContentError> {
        let err = |source| ContentError::Generator {
            path: self.path(files::GENERATOR),
            source,
        };
        let p = GeneratorPipeline::from_toml(&self.generator, seed, registry, &self.materials)
            .map_err(err)?;
        p.check_materials(&self.materials).map_err(err)?;
        Ok(p)
    }

    /// The terrain generator's flora for the simulation (grass blades,
    /// river flows, ground water).
    pub fn growth(&self, generator: Arc<GeneratorPipeline>) -> TerrainGrowth {
        TerrainGrowth::new(generator)
    }

    /// The tick rules: `rules.toml`'s built-in rules and data rules and
    /// `reactions.toml`'s `reactions` rule, resolved against the pack's
    /// materials (add a game's Rust rules to
    /// the result with `register`).
    pub fn rules(&self, growth: Arc<dyn GrowthSource>) -> Result<RuleRegistry, ContentError> {
        let mut r = self
            .rules
            .build(&self.materials, growth)
            .map_err(|source| ContentError::Rules {
                path: self.path(files::RULES),
                source,
            })?;
        // The reaction rows' rule (none without rows).
        let reactions = |source| ContentError::Reactions {
            path: self.path(files::REACTIONS),
            source,
        };
        if let Some(rule) = self.reactions.rule(&self.materials).map_err(reactions)? {
            r.register(rule).map_err(reactions)?;
        }
        Ok(r)
    }

    /// The heat field `reactions.toml` describes (`None` without one),
    /// for `Simulation::set_heat`.
    pub fn heat_field(&self) -> Result<Option<lithium_sim::heat::HeatField>, ContentError> {
        self.reactions
            .heat_field(&self.materials)
            .map_err(|source| ContentError::Reactions {
                path: self.path(files::REACTIONS),
                source,
            })
    }

    /// Give `world` the pack's material table and placement patterns
    /// (before the first step; the renderer uploads the palette). A
    /// pattern whose name is already registered (a game's own, in code)
    /// is skipped.
    pub fn install(&self, world: &mut World) {
        world.materials = self.materials.clone();
        world.materials_changed();
        for p in &self.patterns {
            if world.patterns.id_of(p.name()).is_none()
                && let Err(e) = world.patterns.register_arc(p.clone())
            {
                log::warn!("content pack pattern {:?}: {e}", p.name());
            }
        }
    }
}

/// Everything most users of the crate need.
pub mod prelude {
    pub use crate::{ContentError, ContentPack, PackId, PackSource};
}

pub mod items;
#[cfg(test)]
mod tests;
