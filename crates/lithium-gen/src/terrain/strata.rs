//! Surface materials and rock (generation.md §4, generation-math.md §4):
//! what a column is made of by height and slope.
//!
//! - **Soil** (`grass` over `dirt` in the default pack) on gentle ground:
//!   the generic marker the `biomes` stage replaces by its biome's ground.
//! - **Beach** (sand) on the shore, **subsoil and scree** (dirt and
//!   gravel) on steep slopes.
//!
//! Every material is a name in the stage's parameters, resolved once
//! when the stage is built ([`StrataParams::resolve`]); the resolved
//! roles ([`StrataParams::soil`], ...) are how the other stages recognise
//! a surface (trees stand on soil, rocks lie on scree).
//! - **Exposed rock** on cliffs and terrace risers: the column's voxels
//!   down to [`StrataConfig::cliff_depth_cm`] are **rock bands** by
//!   height (stone, limestone, sandstone, repeating, undulating with a
//!   noise), so cliffs show horizontal layers.
//! - **Karst**: in cave regions the rock under the soil is limestone
//!   (porous: the water cycle's natural absorbers next to the caves the
//!   water finds).

use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;
use serde::{Deserialize, Serialize};

use super::field::{Fields, Strata};
use crate::registry::{GenError, resolve_material};

/// Parameters of the `strata` stage (heights in centimetres, slopes as
/// rise over run in per mille; integers so the config hashes exactly).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StrataConfig {
    /// The rock bands of cliffs, bottom to top, repeating (material
    /// names in the pack).
    pub bands: Vec<String>,
    /// Thickness of one band, centimetres.
    pub band_thickness_cm: u32,
    /// How far the bands undulate up and down, centimetres.
    pub band_warp_cm: u32,
    /// Slope above which a column is exposed rock, per mille.
    pub cliff_slope_permille: u32,
    /// Depth of the banded rock behind a cliff face, centimetres.
    pub cliff_depth_cm: u32,
    /// Slope above which soil gives way to dirt and gravel, per mille.
    pub steep_slope_permille: u32,
    /// Height of the sand band over the sea level, centimetres.
    pub beach_cm: u32,
    /// The rock under the soil in cave regions (karst; empty: stone).
    pub karst: String,
    /// Cave-region weight above which the rock is karst, per mille.
    pub karst_region_permille: u32,
    /// The rock: under the soil, behind a cliff's bands, deep down (and
    /// the karst when `karst` is empty).
    pub rock: String,
    /// The generic soil of gentle ground, which a `biomes` stage replaces
    /// by its biomes' ground and which trees, shrubs and logs stand on.
    pub soil: String,
    /// The layer under the soil, and the surface of steep slopes.
    pub subsoil: String,
    /// The shore's surface and layer up to `beach_cm` over the sea level.
    pub beach: String,
    /// The loose stone on patches of steep slopes.
    pub scree: String,
}

impl Default for StrataConfig {
    fn default() -> Self {
        Self {
            bands: [
                "stone",
                "limestone",
                "stone",
                "sandstone",
                "limestone",
                "sandstone",
            ]
            .map(String::from)
            .to_vec(),
            band_thickness_cm: 110,
            band_warp_cm: 150,
            cliff_slope_permille: 1300,
            cliff_depth_cm: 80,
            steep_slope_permille: 800,
            beach_cm: 120,
            karst: "limestone".into(),
            karst_region_permille: 300,
            rock: "stone".into(),
            soil: "grass".into(),
            subsoil: "dirt".into(),
            beach: "sand".into(),
            scree: "gravel".into(),
        }
    }
}

impl StrataConfig {
    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut StableHasher) {
        h.write_u32(self.bands.len() as u32);
        for b in &self.bands {
            h.write_bytes(b.as_bytes());
        }
        for v in [
            self.band_thickness_cm,
            self.band_warp_cm,
            self.cliff_slope_permille,
            self.cliff_depth_cm,
            self.steep_slope_permille,
            self.beach_cm,
        ] {
            h.write_u32(v);
        }
        h.write_bytes(self.karst.as_bytes());
        h.write_u32(self.karst_region_permille);
        for m in [
            &self.rock,
            &self.soil,
            &self.subsoil,
            &self.beach,
            &self.scree,
        ] {
            h.write_bytes(m.as_bytes());
        }
    }
}

/// Most rock bands a strata stage holds.
pub const MAX_BANDS: usize = 16;

/// Salt of the band order.
pub(crate) const BAND_SALT: u32 = 0x2F8B_A1C5;

/// [`StrataConfig`] resolved against a material table: ids and metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrataParams {
    bands: [u8; MAX_BANDS],
    band_count: usize,
    band_thickness: f32,
    band_warp: f32,
    /// Slope of exposed rock.
    pub cliff_slope: f32,
    /// Depth of the banded rock behind a face, metres.
    pub cliff_depth: f32,
    /// Slope of subsoil and scree.
    pub steep_slope: f32,
    /// The beach band over the sea level, metres.
    pub beach_height: f32,
    /// The karst rock (the rock when none).
    pub karst: u8,
    /// Cave-region weight above which the rock is karst.
    pub karst_region: f32,
    /// The rock ([`StrataConfig::rock`]).
    pub rock: u8,
    /// The generic soil ([`StrataConfig::soil`]).
    pub soil: u8,
    /// The subsoil ([`StrataConfig::subsoil`]).
    pub subsoil: u8,
    /// The beach ([`StrataConfig::beach`]).
    pub beach: u8,
    /// The scree ([`StrataConfig::scree`]).
    pub scree: u8,
}

impl StrataParams {
    /// `config`'s numbers in metres and fractions, every material air.
    fn numbers(config: &StrataConfig) -> Self {
        Self {
            bands: [0; MAX_BANDS],
            band_count: config.bands.len().clamp(1, MAX_BANDS),
            band_thickness: (config.band_thickness_cm as f32 / 100.0).max(1.0 / 16.0),
            band_warp: config.band_warp_cm as f32 / 100.0,
            cliff_slope: config.cliff_slope_permille as f32 / 1000.0,
            cliff_depth: config.cliff_depth_cm as f32 / 100.0,
            steep_slope: config.steep_slope_permille as f32 / 1000.0,
            beach_height: config.beach_cm as f32 / 100.0,
            karst: 0,
            karst_region: config.karst_region_permille as f32 / 1000.0,
            rock: 0,
            soil: 0,
            subsoil: 0,
            beach: 0,
            scree: 0,
        }
    }

    /// The parameters of a pipeline without a `strata` stage: the default
    /// numbers and every material air, so no surface counts as soil, beach
    /// or scree.
    pub fn bare() -> Self {
        Self::numbers(&StrataConfig::default())
    }

    /// Resolve `config`'s material names in `materials`.
    pub fn resolve(config: &StrataConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let id = |name: &str| resolve_material(materials, "strata", name);
        if config.bands.len() > MAX_BANDS {
            return Err(GenError::Invalid {
                stage: "strata".into(),
                reason: format!("at most {MAX_BANDS} bands"),
            });
        }
        let rock = id(&config.rock)?;
        let mut bands = [rock; MAX_BANDS];
        for (slot, name) in bands.iter_mut().zip(&config.bands) {
            *slot = id(name)?;
        }
        Ok(Self {
            bands,
            karst: if config.karst.is_empty() {
                rock
            } else {
                id(&config.karst)?
            },
            rock,
            soil: id(&config.soil)?,
            subsoil: id(&config.subsoil)?,
            beach: id(&config.beach)?,
            scree: id(&config.scree)?,
            ..Self::numbers(config)
        })
    }

    /// The materials the stage writes: the bands, the karst and the
    /// roles.
    pub fn materials(&self) -> impl Iterator<Item = u8> + '_ {
        self.bands[..self.band_count].iter().copied().chain([
            self.karst,
            self.rock,
            self.soil,
            self.subsoil,
            self.beach,
            self.scree,
        ])
    }

    /// Whether `m` is the generic soil that a biome replaces (never in a
    /// pipeline without a `strata` stage, whose roles are air).
    #[inline]
    pub fn is_soil(&self, m: u8) -> bool {
        m == self.soil && m != 0
    }

    /// Whether `m` is the subsoil (never without a `strata` stage).
    #[inline]
    pub fn is_subsoil(&self, m: u8) -> bool {
        m == self.subsoil && m != 0
    }

    /// Whether `m` is the beach (never without a `strata` stage).
    #[inline]
    pub fn is_beach(&self, m: u8) -> bool {
        m == self.beach && m != 0
    }

    /// Whether `m` is the scree (never without a `strata` stage).
    #[inline]
    pub fn is_scree(&self, m: u8) -> bool {
        m == self.scree && m != 0
    }

    /// The rock band at height `y` metres in a column whose band offset
    /// is `warp` (metres, [`StrataParams::warp_at`]): band `k` (counted
    /// from y = 0 in steps of the thickness) is one of the list, picked
    /// by a hash of `k`, so the layers do not repeat in a visible cycle.
    #[inline]
    pub fn band(&self, y: f32, warp: f32) -> u8 {
        let k = ((y + warp) / self.band_thickness).floor() as i32;
        let h = crate::hash::hash_u32(k as u32 ^ BAND_SALT);
        self.bands[(h % self.band_count as u32) as usize]
    }

    /// The band at height `y` (offset `warp`) from `list` instead of the
    /// strata's own (a biome's bands): the same layers, the same hash per
    /// layer.
    #[inline]
    pub fn band_of(&self, list: &[u8], y: f32, warp: f32) -> u8 {
        if list.is_empty() {
            return self.band(y, warp);
        }
        let k = ((y + warp) / self.band_thickness).floor() as i32;
        let h = crate::hash::hash_u32(k as u32 ^ BAND_SALT);
        list[(h % list.len() as u32) as usize]
    }

    /// The bands' vertical offset at `(x, z)`, metres.
    #[inline]
    pub fn warp_at(&self, fields: &Fields, x: f32, z: f32) -> f32 {
        self.band_warp * fields.band_warp(x, z)
    }

    /// Materials of a column of height `h`, slope `slope` (rise over
    /// run) and patch noise `patch` with the sea at `sea` metres. Gentle
    /// ground is the generic soil (over the subsoil) a biome replaces.
    pub fn classify(&self, h: f32, slope: f32, patch: f32, sea: f32) -> Strata {
        if slope > self.cliff_slope {
            Strata {
                surface: self.band(h, 0.0),
                sub: self.rock,
                sub_depth: self.cliff_depth,
                banded: true,
            }
        } else if h < sea + self.beach_height + patch * 0.5 {
            Strata::layered(self.beach, self.beach, 1.5)
        } else if slope > self.steep_slope {
            if patch > 0.25 {
                Strata::layered(self.scree, self.subsoil, 0.6)
            } else {
                Strata::layered(self.subsoil, self.subsoil, 0.6)
            }
        } else {
            Strata::layered(self.soil, self.subsoil, 0.8 + 0.4 * patch)
        }
    }
}

/// Terrain surface height, slope (`|grad h|` over +-0.5 m) and generic
/// surface material at `(x, z)`: what a plant or prop placed there
/// stands on (the soil role is ground a biome covers).
pub fn ground(fields: &Fields, params: &StrataParams, x: f32, z: f32) -> (f32, f32, u8) {
    let y = fields.height(x, z);
    let (slope, surface) = slope_surface(fields, params, x, z, y);
    (y, slope, surface)
}

/// [`ground`]'s slope and surface at `(x, z)`, whose height `y` is known.
pub fn slope_surface(fields: &Fields, params: &StrataParams, x: f32, z: f32, y: f32) -> (f32, u8) {
    let dx = fields.height(x + 0.5, z) - fields.height(x - 0.5, z);
    let dz = fields.height(x, z + 0.5) - fields.height(x, z - 0.5);
    let slope = (dx * dx + dz * dz).sqrt();
    (
        slope,
        params
            .classify(y, slope, fields.patch(x, z), fields.sea_level)
            .surface,
    )
}
