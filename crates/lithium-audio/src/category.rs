//! Ambience categories and their layers (`docs/systems/audio.md`
//! "Categories").
//!
//! A category says what sounds (its source: materials counted by the
//! sound map, another category's counts, the water simulation, or the
//! listener alone), how loud and bright it is (its driver, an
//! [`AmbienceLayer`] by name) and with which voice. The
//! [`AmbienceRegistry`] holds them by stable name; built-ins get ids from
//! 0 in table order, a game's from [`GAME_IDS`].

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::Vec3;
use lithium_core::wind::WindField;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::sound_ref::SoundRef;
use crate::voice::PARAMS;

/// First id of categories a game registers (built-ins take ids below).
pub const GAME_IDS: u16 = 1000;

/// Default reach of a category, metres (the sound map's radius).
pub const DEFAULT_RADIUS_M: f32 = 48.0;

fn default_radius() -> f32 {
    DEFAULT_RADIUS_M
}

/// Where a category's counts come from besides material lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Special {
    /// No map counts: one emitter around the listener (open-air wind,
    /// cave bed).
    Listener,
    /// The water simulation's flux per brick (flowing water).
    WaterFlux,
    /// The water simulation's foam per brick (white water).
    Foam,
    /// Surface water voxels, full weight where the chunk also has dry
    /// ground (shorelines), less on open water.
    Shore,
}

/// One category as `sounds.toml` writes it (`[category.NAME]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CategoryDef {
    /// Materials counted, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<String>,
    /// Material flags that must all be set (`foliage`, `blade`,
    /// `liquid`, `emissive`, `translucent`) for a material to count.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<String>,
    /// Material flags none of which may be set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_flags: Vec<String>,
    /// Other categories whose counts this one reads (birds from leaves).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<String>,
    /// A source that is not a material count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Special>,
    /// The layer (by name) that turns counts and the world into a level
    /// and voice parameters.
    pub driver: String,
    /// What it sounds like.
    pub voice: SoundRef,
    /// Reach in metres.
    #[serde(default = "default_radius")]
    pub radius_m: f32,
    /// Gain in dB on top of the layer's level.
    #[serde(default)]
    pub gain_db: f32,
    /// One extra point emitter for the strongest near cluster.
    #[serde(default)]
    pub hero: bool,
}

/// What a layer knows about one chunk when weighting it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkInfo {
    /// The category's count in the chunk (voxels, flux or foam units).
    pub count: f32,
    /// Centroid of what was counted, world metres.
    pub centroid: Vec3,
    /// Height of the dry ground surface in the chunk's column, if any is
    /// loaded (metres).
    pub ground_y: Option<f32>,
}

/// The world as a layer reads it when driving an emitter.
#[derive(Clone, Copy)]
pub struct DriveContext<'a> {
    /// The world's wind.
    pub wind: &'a WindField,
    /// Presentation time, seconds.
    pub time_s: f64,
    /// Hour of the day, 0..24.
    pub hour: f32,
    /// The frame every position here is in (metres from a lattice point
    /// near the listener; [`crate::frame::AudioFrame::to_world`] for
    /// world reads such as the wind).
    pub frame: crate::frame::AudioFrame,
    /// The listener, frame metres.
    pub listener: Vec3,
    /// Sky openness at the listener, 0..1 (acoustics).
    pub openness: f32,
    /// Enclosure at the listener, 0..1 (acoustics).
    pub enclosure: f32,
    /// Birds' fear, 0 (calm) to 1 (silent): explosions and fire nearby.
    pub startle: f32,
    /// The listener's airspeed while gliding, m/s (0 otherwise).
    pub rush: f32,
}

/// One virtual emitter's aggregate, as a layer reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmitterInput {
    /// Energy: weighted counts times distance attenuation.
    pub energy: f32,
    /// Weighted counts without attenuation.
    pub count: f32,
    /// Position (energy centroid), frame metres
    /// ([`DriveContext::frame`]).
    pub position: Vec3,
    /// Distance from the listener, metres.
    pub distance: f32,
    /// The hero emitter of its category.
    pub hero: bool,
}

/// A layer's answer: the emitter's level (linear, before the category's
/// gain) and its voice's parameters.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Drive {
    /// Linear level.
    pub level: f32,
    /// Voice parameters (meaning per voice).
    pub params: [f32; PARAMS],
}

/// Turns a category's aggregate and the world into a level and voice
/// parameters. Implement it to give a category a new driver; register it
/// in the [`AmbienceRegistry`].
pub trait AmbienceLayer: Send + Sync {
    /// The weight of one chunk (default: its count). Return 0 to leave
    /// a chunk out (birds keep canopy only).
    fn chunk_weight(&self, chunk: &ChunkInfo, cx: &DriveContext<'_>) -> f32 {
        let _ = cx;
        chunk.count
    }

    /// The level and parameters of one emitter.
    fn drive(&self, cx: &DriveContext<'_>, e: &EmitterInput) -> Drive;
}

/// Why a category could not be registered.
#[derive(Debug, Clone, Error, PartialEq)]
pub enum CategoryError {
    /// The name is taken.
    #[error("category {0:?} is already registered")]
    Duplicate(String),
    /// No layer has the driver's name.
    #[error("category {name:?}: no ambience layer {driver:?}")]
    UnknownDriver {
        /// The category.
        name: String,
        /// The missing layer.
        driver: String,
    },
    /// `from` names a category that does not exist (or comes later).
    #[error("category {name:?}: reads unknown category {from:?}")]
    UnknownFrom {
        /// The category.
        name: String,
        /// The missing one.
        from: String,
    },
}

/// A registered category.
#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    /// Stable id (built-ins from 0, games from [`GAME_IDS`]).
    pub id: u16,
    /// Stable name.
    pub name: String,
    /// Definition.
    pub def: CategoryDef,
}

/// The categories and the layers that drive them.
#[derive(Clone, Default)]
pub struct AmbienceRegistry {
    categories: Vec<Category>,
    layers: BTreeMap<String, Arc<dyn AmbienceLayer>>,
    next_game_id: u16,
}

impl std::fmt::Debug for AmbienceRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AmbienceRegistry")
            .field("categories", &self.categories)
            .field("layers", &self.layers.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl AmbienceRegistry {
    /// An empty registry with the built-in layers
    /// ([`crate::layers::register_builtins`]).
    pub fn with_builtin_layers() -> Self {
        let mut r = Self {
            next_game_id: GAME_IDS,
            ..Default::default()
        };
        crate::layers::register_builtins(&mut r);
        r
    }

    /// Add or replace a layer under `name`.
    pub fn register_layer(&mut self, name: &str, layer: Arc<dyn AmbienceLayer>) {
        self.layers.insert(name.to_string(), layer);
    }

    /// The layer named `name`.
    pub fn layer(&self, name: &str) -> Option<&Arc<dyn AmbienceLayer>> {
        self.layers.get(name)
    }

    fn check(&self, name: &str, def: &CategoryDef) -> Result<(), CategoryError> {
        if self.categories.iter().any(|c| c.name == name) {
            return Err(CategoryError::Duplicate(name.into()));
        }
        if !self.layers.contains_key(&def.driver) {
            return Err(CategoryError::UnknownDriver {
                name: name.into(),
                driver: def.driver.clone(),
            });
        }
        if let Some(f) = def
            .from
            .iter()
            .find(|f| !self.categories.iter().any(|c| &c.name == *f))
        {
            return Err(CategoryError::UnknownFrom {
                name: name.into(),
                from: f.clone(),
            });
        }
        Ok(())
    }

    /// Add a built-in category (ids in order from 0); for tables.
    pub fn add_builtin(&mut self, name: &str, def: CategoryDef) -> Result<u16, CategoryError> {
        self.check(name, &def)?;
        let id = self.categories.iter().filter(|c| c.id < GAME_IDS).count() as u16;
        self.categories.push(Category {
            id,
            name: name.into(),
            def,
        });
        Ok(id)
    }

    /// Register a game's category (ids from [`GAME_IDS`]).
    pub fn register(&mut self, name: &str, def: CategoryDef) -> Result<u16, CategoryError> {
        self.check(name, &def)?;
        let id = self.next_game_id.max(GAME_IDS);
        self.next_game_id = id + 1;
        self.categories.push(Category {
            id,
            name: name.into(),
            def,
        });
        Ok(id)
    }

    /// Remove a category by name (a game dropping a built-in); whether
    /// it existed. Categories reading it lose that source.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.categories.len();
        self.categories.retain(|c| c.name != name);
        for c in &mut self.categories {
            c.def.from.retain(|f| f != name);
        }
        before != self.categories.len()
    }

    /// The categories in registration order.
    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    /// A category by name.
    pub fn get(&self, name: &str) -> Option<&Category> {
        self.categories.iter().find(|c| c.name == name)
    }
}
