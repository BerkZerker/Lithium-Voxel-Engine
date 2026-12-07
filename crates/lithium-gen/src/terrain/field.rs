//! Continuous noise fields in world metres. Everything the terrain needs
//! is a pure function of `(seed, x, y, z)` here, built on the generator's
//! own noise library ([`crate::math::noise`]; bit-exact). The relief is
//! [`super::relief`]; the climate behind the biomes is [`super::biomes`].

use super::relief::{Relief, ReliefConfig};
use crate::math::noise::{Octaves, fbm2, gradient2, gradient3};

/// Default for [`super::CaveConfig::max_lod`]: caves are generated
/// at this LOD and finer only. They start at least
/// [`CaveParams::roof`] underground, so coarser levels (used beyond 64 m) never
/// see them, and they would cost about half of the brick budget there.
pub const DEFAULT_CAVE_MAX_LOD: u8 = 0;
/// Hermite step from 0 at `e0` to 1 at `e1`.
#[inline]
pub(crate) fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The 32-bit seed of generator feature `feature` (a noise field, or
/// placement hashing) from the 64-bit world seed. The low word is xored
/// with a hash of the high word that is zero when the high word is zero,
/// so seeds that differ only above bit 32 differ in every feature (the
/// old fold `seed ^ (seed >> 32)` made such seeds collide).
pub fn feature_seed(seed: u64, feature: u32) -> u32 {
    let (lo, hi) = (seed as u32, (seed >> 32) as u32);
    // An odd multiplier is a bijection, and hash_u32(0) == 0.
    lo ^ crate::hash::hash_u32(hi.wrapping_mul(feature.wrapping_mul(0x9E37_79B9) | 1))
}

/// Generator feature numbers of the fields' noise seeds
/// ([`feature_seed`]); the relief uses 1-5 and 17-20, the climate 21-22.
mod feature {
    pub(super) const FOREST: u32 = 6;
    pub(super) const GRASS: u32 = 7;
    pub(super) const PATCH: u32 = 8;
    pub(super) const CAVE_A: u32 = 9;
    pub(super) const CAVE_B: u32 = 10;
    pub(super) const CAVE_REGION: u32 = 11;
    pub(super) const SPECIES: u32 = 12;
    pub(super) const STAND: u32 = 76;
    pub(super) const GRASS_HEIGHT: u32 = 14;
    pub(super) const WIND: u32 = 15;
    pub(super) const BANDS: u32 = 23;
    pub(super) const CAVERN: u32 = 24;
    pub(super) const CAVE_WIDTH: u32 = 73;
    pub(super) const CHEESE: u32 = 74;
    pub(super) const CAVE_ENTRANCE: u32 = 75;
    pub(super) const DETAIL: u32 = 91;
}

/// The seeded noise fields: the relief, and the slow fields that shape
/// the flora, the caves and the rock bands.
#[derive(Debug, Clone)]
pub struct Fields {
    /// The ground height ([`Relief`]).
    pub relief: Relief,
    forest: u32,
    grass: u32,
    patch: u32,
    cave_a: u32,
    cave_b: u32,
    cave_region: u32,
    cavern: u32,
    cave_width: u32,
    cheese: u32,
    cave_entrance: u32,
    species: u32,
    stand: u32,
    grass_height: u32,
    wind: u32,
    bands: u32,
    /// Sea level in metres: where the shore's sand band sits and, with
    /// seas on, the water's surface ([`super::water::WaterConfig`];
    /// [`DEFAULT_SEA_LEVEL`] until a generator sets its config's).
    pub sea_level: f32,
    /// The cave field's parameters ([`CaveParams::DEFAULT`] until a
    /// generator sets its `caves` stage's).
    pub cave: CaveParams,
    /// The biomes' landforms on top of the relief (none without a
    /// `biomes` stage whose biomes have one).
    pub landforms: Option<std::sync::Arc<super::landforms::Landforms>>,
    /// The cataclysm craters pressed into the ground (the relief's
    /// `[stage.scars]`).
    pub scars: super::scars::Scars,
    /// The terrain detail on the landforms' ground (the relief's
    /// `[stage.detail]`).
    pub detail: super::relief::Detail,
    /// The tepuis standing on the ground (the `biomes` stage's
    /// `[stage.tepuis]`, none without one).
    pub tepuis: Option<super::tepuis::Tepuis>,
    /// The biomes' lake chances and sizes (none when every biome keeps
    /// the water stage's).
    pub lake_biomes: Option<super::lake_biomes::LakeBiomes>,
}

/// The `caves` stage's parameters resolved to metres and fractions
/// ([`super::CaveConfig`]): the near-surface cave field, its regions and
/// its depth band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaveParams {
    /// Carve threshold of the field.
    pub threshold: f32,
    /// Wavelength of the tunnel fields, metres.
    pub tunnel_wavelength: f32,
    /// Vertical squash of the tunnel fields.
    pub tunnel_squash: f32,
    /// Wavelength of the cavern field, metres.
    pub cavern_wavelength: f32,
    /// Vertical squash of the cavern field.
    pub cavern_squash: f32,
    /// The cavern field's level.
    pub cavern_level: f32,
    /// The cavern field's gain past its level.
    pub cavern_gain: f32,
    /// Wavelength of the cave regions, metres.
    pub region_wavelength: f32,
    /// Region noise where caves start.
    pub region_start: f32,
    /// Region noise where caves are at full strength.
    pub region_full: f32,
    /// Rock over a cave under gentle ground, metres.
    pub roof: f32,
    /// Fade depth below the roof and above the deepest cave, metres.
    pub fade: f32,
    /// Lowest height a cave is carved at, metres.
    pub floor: f32,
    /// Fade height above the floor, metres.
    pub floor_fade: f32,
    /// Reciprocal wavelength of the tunnels' width field (0: one width).
    pub inv_width: f32,
    /// Narrowest and widest tunnel, factors on the carve threshold.
    pub width: (f32, f32),
    /// Reciprocal wavelength of the cheese caverns (0: none).
    pub inv_cheese: f32,
    /// Vertical squash of the cheese field.
    pub cheese_squash: f32,
    /// The cheese field's level.
    pub cheese_level: f32,
    /// The cheese field's gain past its level.
    pub cheese_gain: f32,
    /// Reciprocal wavelength of the entrance regions (0: none).
    pub inv_entrance: f32,
    /// The entrance noise where the regions start.
    pub entrance_lo: f32,
    /// Slope from which a hillside in an entrance region opens.
    pub entrance_slope: f32,
}

impl CaveParams {
    /// The default world's caves.
    pub const DEFAULT: Self = Self {
        threshold: 0.012,
        tunnel_wavelength: 42.0,
        tunnel_squash: 1.7,
        cavern_wavelength: 70.0,
        cavern_squash: 2.4,
        cavern_level: 0.42,
        cavern_gain: 12.0,
        region_wavelength: 260.0,
        region_start: 0.1,
        region_full: 0.4,
        roof: 3.0,
        fade: 5.0,
        floor: -60.0,
        floor_fade: 10.0,
        inv_width: 0.0,
        width: (1.0, 1.0),
        inv_cheese: 0.0,
        cheese_squash: 1.5,
        cheese_level: 0.4,
        cheese_gain: 10.0,
        inv_entrance: 0.0,
        entrance_lo: 1.0,
        entrance_slope: 0.3,
    };

    /// `config` in metres and fractions.
    pub fn of(config: &super::CaveConfig) -> Self {
        let cm = |v: u32| v as f32 / 100.0;
        let pm = |v: u32| v as f32 / 1000.0;
        // Reciprocal of a wavelength in centimetres (0: off).
        let inv = |v: u32| if v == 0 { 0.0 } else { 100.0 / v as f32 };
        Self {
            threshold: config.threshold_ppm as f32 / 1_000_000.0,
            tunnel_wavelength: cm(config.tunnel_wavelength_cm.max(1)),
            tunnel_squash: pm(config.tunnel_squash_permille),
            cavern_wavelength: cm(config.cavern_wavelength_cm.max(1)),
            cavern_squash: pm(config.cavern_squash_permille),
            cavern_level: pm(config.cavern_level_permille),
            cavern_gain: config.cavern_gain as f32,
            region_wavelength: config.region_wavelength_m.max(1) as f32,
            region_start: pm(config.region_start_permille),
            region_full: pm(config
                .region_full_permille
                .max(config.region_start_permille + 1)),
            roof: cm(config.roof_cm),
            fade: cm(config.fade_cm.max(1)),
            floor: config.floor_cm as f32 / 100.0,
            floor_fade: cm(config.floor_fade_cm.max(1)),
            inv_width: inv(config.width_wavelength_cm),
            width: (
                pm(config.width_permille[0]).max(0.05),
                pm(config.width_permille[1]).max(0.05),
            ),
            inv_cheese: inv(config.cheese_wavelength_cm),
            cheese_squash: pm(config.cheese_squash_permille),
            cheese_level: pm(config.cheese_level_permille),
            cheese_gain: config.cheese_gain as f32,
            inv_entrance: if config.entrance_permille == 0 {
                0.0
            } else {
                inv(config.entrance_wavelength_m * 100)
            },
            // Gradient noise spreads about +-0.5: the share of it above
            // the start.
            entrance_lo: 0.5 - pm(config.entrance_permille.min(1000)),
            entrance_slope: pm(config.entrance_slope_permille),
        }
    }
}

impl Default for CaveParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The cheese value of a cave field without cheese chambers: large and
/// finite, so interpolating it stays exact.
pub const NO_CHEESE: f32 = 1.0e30;

/// The sea level [`Fields::new`] starts with, metres.
pub const DEFAULT_SEA_LEVEL: f32 = 0.0;

impl Fields {
    /// Every field for one 64-bit world seed with the default relief.
    pub fn new(seed: u64) -> Self {
        Self::with_relief(seed, ReliefConfig::DEFAULT)
    }

    /// Every field for `seed` with the relief `relief` (each field seeded
    /// by [`feature_seed`]).
    pub fn with_relief(seed: u64, relief: ReliefConfig) -> Self {
        use feature::*;
        let s = |f: u32| feature_seed(seed, f).wrapping_add(f);
        Self {
            relief: Relief::new(relief, seed),
            scars: super::scars::Scars::new(&relief.scars, seed),
            detail: super::relief::Detail::new(&relief.detail, s(DETAIL)),
            forest: s(FOREST),
            grass: s(GRASS),
            patch: s(PATCH),
            cave_a: s(CAVE_A),
            cave_b: s(CAVE_B),
            cave_region: s(CAVE_REGION),
            cavern: s(CAVERN),
            cave_width: s(CAVE_WIDTH),
            cheese: s(CHEESE),
            cave_entrance: s(CAVE_ENTRANCE),
            species: s(SPECIES),
            stand: s(STAND),
            grass_height: s(GRASS_HEIGHT),
            wind: s(WIND),
            bands: s(BANDS),
            sea_level: DEFAULT_SEA_LEVEL,
            cave: CaveParams::DEFAULT,
            landforms: None,
            tepuis: None,
            lake_biomes: None,
        }
    }

    /// Terrain surface height in metres at `(x, z)`: the relief (its
    /// hills the region layer's landforms when the biomes have one), the
    /// biomes' own landforms and the craters.
    #[inline]
    pub fn height(&self, x: f32, z: f32) -> f32 {
        let h = self.height_without_scars(x, z);
        match self.scar_at(x, z) {
            Some(s) => self.scars.shape(&s, self.sea_level, x, z, h),
            None => h,
        }
    }

    /// [`Fields::height`] without the terrain detail (the relief's
    /// `[stage.detail]`): the ground the lakes and rivers are laid out on,
    /// so their sites, levels and courses follow the land's forms, not
    /// its bumps (a river's descent would stop in the first hollow). The
    /// water's own banks contain it on the bumpy ground.
    #[inline]
    pub fn water_ground(&self, x: f32, z: f32) -> f32 {
        if !self.detail.is_on() {
            return self.height(x, z);
        }
        let h = self.height_without_scars_with(x, z, false);
        match self.scar_at(x, z) {
            Some(s) => self.scars.shape(&s, self.sea_level, x, z, h),
            None => h,
        }
    }

    /// The erosion at `(x, z)` in `[-1, 1]` ([`super::relief::ErosionField`]).
    #[inline]
    pub fn erosion(&self, x: f32, z: f32) -> f32 {
        self.relief.erosion_field().at(x, z)
    }

    /// Whether the column at `(x, z)` with ground `h` is a lava pool of a
    /// landform (its top voxel lava).
    pub fn lava_at(&self, x: f32, z: f32, h: f32) -> bool {
        self.landforms.as_ref().is_some_and(|l| l.at(x, z, h).lava)
    }

    /// Local forest patchiness in `[0, 1]`: within a biome's forest
    /// density, groves and clearings.
    pub fn forest_patch(&self, x: f32, z: f32) -> f32 {
        let n = fbm2(self.forest, x / 140.0, z / 140.0, Octaves::new(2));
        smoothstep(-0.3, 0.3, n)
    }

    /// How much of a closed stand `(x, z)` is in `[0, 1]`, for a biome
    /// whose closed stands cover `share` of its ground (0-1): a 300 m
    /// noise with soft edges (about 25 m).
    pub fn stand(&self, x: f32, z: f32, share: f32) -> f32 {
        smoothstep(-0.05, 0.05, self.stand_noise(x, z) + (share - 0.5) * 0.9)
    }

    /// The noise of [`Self::stand`], without the share.
    pub fn stand_noise(&self, x: f32, z: f32) -> f32 {
        fbm2(self.stand, x / 300.0, z / 300.0, Octaves::new(2))
    }

    /// Tree species noise in about `[-1, 1]`: neighbouring trees tend to
    /// be of one species (stands), with mixed edges.
    pub fn species(&self, x: f32, z: f32) -> f32 {
        gradient2(self.species, x / 90.0, z / 90.0)
    }

    /// Grass height in `[0, 1]`: short meadows near 0, tall grass patches
    /// near 1.
    pub fn grass_height(&self, x: f32, z: f32) -> f32 {
        smoothstep(
            -0.45,
            0.35,
            gradient2(self.grass_height, x / 26.0, z / 26.0),
        )
    }

    /// Wind direction in the xz plane (unit vector) that combs the grass;
    /// it turns slowly across the landscape.
    pub fn wind(&self, x: f32, z: f32) -> (f32, f32) {
        let a = self.wind_angle(x, z);
        (crate::math::cos(a), crate::math::sin(a))
    }

    /// The angle of [`Fields::wind`] in radians from +x towards +z: the
    /// direction the grass is combed (its rest lean) at `(x, z)`.
    pub fn wind_angle(&self, x: f32, z: f32) -> f32 {
        0.6 + 2.2 * gradient2(self.wind, x / 70.0, z / 70.0)
    }

    /// Local grass density noise in `[0, 1]` (a biome scales it).
    pub fn grass_density(&self, x: f32, z: f32) -> f32 {
        0.5 + 0.5 * gradient2(self.grass, x / 23.0, z / 23.0)
    }

    /// Small-scale patch noise in `[-1, 1]` for material patches and flowers.
    pub fn patch(&self, x: f32, z: f32) -> f32 {
        gradient2(self.patch, x / 11.0, z / 11.0)
    }

    /// The vertical offset of the rock bands at `(x, z)` in `[-1, 1]` (the
    /// strata stage scales it): bands undulate instead of lying flat.
    pub fn band_warp(&self, x: f32, z: f32) -> f32 {
        gradient2(self.bands, x / 45.0, z / 45.0)
    }

    /// Cave field; carve where it is below the threshold
    /// ([`CaveParams::threshold`], scaled by depth and region,
    /// [`super::caves::CaveColumn::threshold`]). Tunnels run where the ridges of two
    /// 3D noise fields meet (both near zero: `a^2 + b^2` small),
    /// flattened vertically so they wind more than they climb; caverns
    /// are where a third, slower and flatter field rises above
    /// [`CaveParams::cavern_level`], folded into the same value so one
    /// threshold carves both.
    ///
    /// `mods` are the slow modifiers at the point ([`Fields::cave_mods`],
    /// or interpolated from a coarser lattice of them).
    pub fn cave_with(&self, x: f32, y: f32, z: f32, mods: (f32, f32)) -> f32 {
        let p = &self.cave;
        let (u, v, w) = (
            x / p.tunnel_wavelength,
            y * (p.tunnel_squash / p.tunnel_wavelength),
            z / p.tunnel_wavelength,
        );
        let a = gradient3(self.cave_a, u, v, w);
        let b = gradient3(self.cave_b, u, v, w);
        let c = gradient3(
            self.cavern,
            x / p.cavern_wavelength,
            y * (p.cavern_squash / p.cavern_wavelength),
            z / p.cavern_wavelength,
        );
        let cavern = p.threshold * (1.0 + (p.cavern_level - c) * p.cavern_gain);
        // Spaghetti to noodles: the tunnel field divided by a slowly
        // varying width (a wider tunnel where the width is larger); cheese:
        // big chambers where a slow, flat field rises past its level,
        // pillars where it dips back under it.
        let (width, cheese) = mods;
        ((a * a + b * b) / width).min(cavern).min(cheese)
    }

    /// The cave field at `(x, y, z)` metres (see [`Fields::cave_with`]).
    pub fn cave(&self, x: f32, y: f32, z: f32) -> f32 {
        self.cave_with(x, y, z, self.cave_mods(x, y, z))
    }

    /// Whether the cave field has slow modifiers (a width field or cheese
    /// chambers), which [`super::caves::CaveGrid`] samples on a coarser
    /// lattice.
    pub fn cave_has_mods(&self) -> bool {
        self.cave.inv_width > 0.0 || self.cave.inv_cheese > 0.0
    }

    /// The cave field's slow modifiers at `(x, y, z)` metres: the
    /// tunnels' width factor and the cheese chambers' value (on the carve
    /// threshold's scale); `(1, NO_CHEESE)` without them.
    pub fn cave_mods(&self, x: f32, y: f32, z: f32) -> (f32, f32) {
        let p = &self.cave;
        let width = if p.inv_width > 0.0 {
            let w = gradient3(
                self.cave_width,
                x * p.inv_width,
                y * p.inv_width,
                z * p.inv_width,
            );
            p.width.0 + (p.width.1 - p.width.0) * smoothstep(-0.4, 0.4, w)
        } else {
            1.0
        };
        let cheese = if p.inv_cheese > 0.0 {
            let k = gradient3(
                self.cheese,
                x * p.inv_cheese,
                y * (p.cheese_squash * p.inv_cheese),
                z * p.inv_cheese,
            );
            p.threshold * (1.0 + (p.cheese_level - k) * p.cheese_gain)
        } else {
            NO_CHEESE
        };
        (width, cheese)
    }

    /// How strongly `(x, z)` lies in a cave entrance region, `[0, 1]`
    /// (0 everywhere without entrance regions): hillsides there open to
    /// the caves under them ([`super::caves::CaveColumn`]).
    pub fn cave_entrance(&self, x: f32, z: f32) -> f32 {
        let p = &self.cave;
        if p.inv_entrance <= 0.0 {
            return 0.0;
        }
        smoothstep(
            p.entrance_lo,
            p.entrance_lo + 0.15,
            gradient2(self.cave_entrance, x * p.inv_entrance, z * p.inv_entrance),
        )
    }

    /// Regional cave abundance in `[0, 1]`: caves exist only where this is
    /// positive, so cave systems come in clusters instead of everywhere.
    pub fn cave_region(&self, x: f32, z: f32) -> f32 {
        let p = &self.cave;
        smoothstep(
            p.region_start,
            p.region_full,
            gradient2(
                self.cave_region,
                x / p.region_wavelength,
                z / p.region_wavelength,
            ),
        )
    }
}

/// Surface material choice for a column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strata {
    /// Top voxel material.
    pub surface: u8,
    /// Material below the top voxel down to `sub_depth`.
    pub sub: u8,
    /// Depth in metres of the `sub` layer; stone below.
    pub sub_depth: f32,
    /// Whether the column is exposed rock: its voxels down to `sub_depth`
    /// are the strata stage's rock bands by height (`surface` and `sub`
    /// are then only what a point query reports).
    pub banded: bool,
}

impl Strata {
    /// A layered column: `surface` over `sub` down to `sub_depth` metres.
    pub const fn layered(surface: u8, sub: u8, sub_depth: f32) -> Self {
        Self {
            surface,
            sub,
            sub_depth,
            banded: false,
        }
    }
}

/// Generator feature number of the wind's noise seed ([`feature_seed`]).
const WIND_FEATURE: u32 = 16;

impl crate::GeneratorPipeline {
    /// The world's default wind (`lithium_core::WindField` settings): the
    /// engine defaults blowing along the grass's comb at the origin, so
    /// gusts add to the generated rest lean instead of fighting it, with
    /// a noise seed derived from the world seed. A game replaces it by
    /// setting `World::wind` (a session setting saves keep).
    pub fn default_wind(&self) -> lithium_core::WindSettings {
        let deg = self.terrain.fields.wind_angle(0.0, 0.0) * (180.0 / std::f32::consts::PI);
        lithium_core::WindSettings {
            seed: feature_seed(self.terrain.world_seed, WIND_FEATURE),
            direction_deg: deg.rem_euclid(360.0),
            ..Default::default()
        }
    }
}
