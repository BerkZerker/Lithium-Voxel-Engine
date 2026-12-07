//! The `relief` stage's parameters ([`ReliefConfig`]).

use serde::{Deserialize, Serialize};

use crate::math::profile::ProfilePoints;
use crate::terrain::scars::{ScarConfig, hash_profile};

/// Parameters of the `relief` stage (lengths in metres or centimetres,
/// shares in per mille; integers so the config hashes exactly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ReliefConfig {
    /// Wavelength of the continental mask, metres.
    pub continent_wavelength_m: u32,
    /// Ground of the deep sea floor, centimetres.
    pub sea_floor_cm: i32,
    /// Ground of the lowland plains, centimetres.
    pub lowland_cm: i32,
    /// Ground of the uplands (the continent's interior), centimetres.
    pub upland_cm: i32,
    /// Wavelength of the domain warp, metres.
    pub warp_wavelength_m: u32,
    /// How far the warp moves a point, centimetres.
    pub warp_cm: u32,
    /// Wavelength of the mountain-region mask, metres.
    pub mountain_region_wavelength_m: u32,
    /// Share of the land in mountain regions, per mille (the mask's
    /// threshold).
    pub mountain_region_permille: u32,
    /// Wavelength of the ridges, metres.
    pub mountain_wavelength_m: u32,
    /// Height of a full ridge over the land, centimetres.
    pub mountain_cm: u32,
    /// Octaves of the ridged multifractal.
    pub mountain_octaves: u32,
    /// Wavelength of the valley field, metres.
    pub valley_wavelength_m: u32,
    /// Width of a valley floor in the field's units, per mille (wider
    /// valleys with more).
    pub valley_width_permille: u32,
    /// Depth of a valley below the land around it, centimetres.
    pub valley_depth_cm: u32,
    /// Lowest valley floor, centimetres (valleys stay above the sea).
    pub valley_floor_cm: i32,
    /// Wavelength of the plateau mask, metres.
    pub plateau_wavelength_m: u32,
    /// Height of a plateau's top over the land, centimetres.
    pub plateau_cm: u32,
    /// Wavelength of the terrace mask, metres.
    pub terrace_wavelength_m: u32,
    /// Height of one terrace step, centimetres.
    pub terrace_step_cm: u32,
    /// Radius of the optional spawn meadow around the origin, metres (0:
    /// none, the default: a game that wants a flat start sets it).
    pub spawn_radius_m: u32,
    /// Ground of the spawn meadow, centimetres.
    pub spawn_height_cm: i32,
    /// Where in the relief's noise the world's origin lies, metres: a
    /// pack picks the landscape around its spawn for a seed by moving
    /// the noise under it (the spawn meadow stays at the origin).
    pub origin_x_m: i32,
    /// See `origin_x_m`.
    pub origin_z_m: i32,
    /// Radius around the origin of the disc the spawn's seeded start is
    /// drawn, metres (0: the origin).
    pub spawn_search_m: u32,
    /// Steepest ground the spawn may land on (rise over a metre), per
    /// mille.
    pub spawn_slope_permille: u32,
    /// Wavelength of the crag mask, metres: where mountain flanks step in
    /// tall sheer faces.
    pub crag_wavelength_m: u32,
    /// Share of the mountains with crags, per mille.
    pub crag_permille: u32,
    /// Height of one crag step (a sheer face and the ledge over it),
    /// centimetres (0: no crags).
    pub crag_step_cm: u32,
    /// Wavelength of the canyon field, metres: canyons and gorges run
    /// along its zero lines.
    pub canyon_wavelength_m: u32,
    /// Wavelength of the canyon regions, metres.
    pub canyon_region_wavelength_m: u32,
    /// Share of the uplands and mountains in canyon regions, per mille.
    pub canyon_region_permille: u32,
    /// Width of a canyon in the field's units, per mille.
    pub canyon_width_permille: u32,
    /// Depth of a canyon below the land around it, centimetres (0: no
    /// canyons).
    pub canyon_depth_cm: u32,
    /// Lowest canyon floor, centimetres.
    pub canyon_floor_cm: i32,
    /// Wavelength of the chasm field, metres: chasms are narrow cracks
    /// along its zero lines.
    pub chasm_wavelength_m: u32,
    /// Wavelength of the chasm regions, metres.
    pub chasm_region_wavelength_m: u32,
    /// Share of the uplands and mountains in chasm regions, per mille.
    pub chasm_region_permille: u32,
    /// Mean width of a chasm, centimetres.
    pub chasm_width_cm: u32,
    /// Depth of a chasm below the land around it, centimetres (0: no
    /// chasms).
    pub chasm_depth_cm: u32,
    /// Lowest chasm floor, centimetres.
    pub chasm_floor_cm: i32,
    /// Wavelength of the erosion field, metres (0: none, the erosion is 0
    /// everywhere). A slow field in about `[-1, 1]` that the relief and
    /// the biomes both read: low erosion lets tall, sharp land stand,
    /// high erosion wears it to plains.
    pub erosion_wavelength_m: u32,
    /// The mountains' height factor by erosion: `[[erosion permille,
    /// factor permille], ...]` (empty: 1 everywhere).
    pub erosion_mountains: ProfilePoints,
    /// The region landforms' (the hills') height factor by erosion
    /// (empty: 1 everywhere).
    pub erosion_hills: ProfilePoints,
    /// Cataclysm craters, the Scar (off by default).
    pub scars: ScarConfig,
    /// Sea cliffs: the height of the step the land takes at the coastline
    /// by erosion, `[[erosion permille, height centimetres], ...]`
    /// (empty: none; low erosion, tall cliffs).
    pub sea_cliffs: ProfilePoints,
    /// Fjords: valleys drowned where they reach a coast of low erosion
    /// ([`super::FjordConfig`]; off by default).
    pub fjords: super::FjordConfig,
    /// Terrain detail: metre-scale bumps, gullies and outcrops on top of
    /// the large forms ([`super::DetailConfig`]; off by default).
    pub detail: super::DetailConfig,
}

impl ReliefConfig {
    /// The default world's relief.
    pub const DEFAULT: Self = Self {
        continent_wavelength_m: 2400,
        sea_floor_cm: -1800,
        lowland_cm: 350,
        upland_cm: 2600,
        warp_wavelength_m: 520,
        warp_cm: 7000,
        mountain_region_wavelength_m: 1000,
        mountain_region_permille: 450,
        mountain_wavelength_m: 380,
        mountain_cm: 18500,
        mountain_octaves: 3,
        valley_wavelength_m: 900,
        valley_width_permille: 90,
        valley_depth_cm: 1800,
        valley_floor_cm: 150,
        plateau_wavelength_m: 650,
        plateau_cm: 1400,
        terrace_wavelength_m: 450,
        terrace_step_cm: 450,
        spawn_radius_m: 0,
        spawn_height_cm: 450,
        // Seed 1's spawn: a meadow between the sea (west) and a mountain
        // range (east, in the default camera's view).
        origin_x_m: 6500,
        origin_z_m: -3500,
        spawn_search_m: 3000,
        spawn_slope_permille: 500,
        crag_wavelength_m: 520,
        crag_permille: 450,
        crag_step_cm: 3000,
        canyon_wavelength_m: 1100,
        canyon_region_wavelength_m: 1700,
        canyon_region_permille: 220,
        canyon_width_permille: 40,
        canyon_depth_cm: 3500,
        canyon_floor_cm: 300,
        chasm_wavelength_m: 700,
        chasm_region_wavelength_m: 1300,
        chasm_region_permille: 200,
        chasm_width_cm: 500,
        chasm_depth_cm: 4000,
        chasm_floor_cm: 300,
        erosion_wavelength_m: 0,
        erosion_mountains: ProfilePoints::NONE,
        erosion_hills: ProfilePoints::NONE,
        scars: ScarConfig::OFF,
        sea_cliffs: ProfilePoints::NONE,
        fjords: super::FjordConfig::OFF,
        detail: super::DetailConfig::OFF,
    };

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.continent_wavelength_m,
            self.sea_floor_cm as u32,
            self.lowland_cm as u32,
            self.upland_cm as u32,
            self.warp_wavelength_m,
            self.warp_cm,
            self.mountain_region_wavelength_m,
            self.mountain_region_permille,
            self.mountain_wavelength_m,
            self.mountain_cm,
            self.mountain_octaves,
            self.valley_wavelength_m,
            self.valley_width_permille,
            self.valley_depth_cm,
            self.valley_floor_cm as u32,
            self.plateau_wavelength_m,
            self.plateau_cm,
            self.terrace_wavelength_m,
            self.terrace_step_cm,
            self.spawn_radius_m,
            self.spawn_height_cm as u32,
            self.origin_x_m as u32,
            self.origin_z_m as u32,
            self.spawn_search_m,
            self.spawn_slope_permille,
            self.crag_wavelength_m,
            self.crag_permille,
            self.crag_step_cm,
            self.canyon_wavelength_m,
            self.canyon_region_wavelength_m,
            self.canyon_region_permille,
            self.canyon_width_permille,
            self.canyon_depth_cm,
            self.canyon_floor_cm as u32,
            self.chasm_wavelength_m,
            self.chasm_region_wavelength_m,
            self.chasm_region_permille,
            self.chasm_width_cm,
            self.chasm_depth_cm,
            self.chasm_floor_cm as u32,
            self.erosion_wavelength_m,
        ] {
            h.write_u32(v);
        }
        hash_profile(h, &self.erosion_mountains);
        hash_profile(h, &self.erosion_hills);
        self.scars.hash_into(h);
        // Only when set: a relief without sea cliffs hashes as before.
        if !self.sea_cliffs.is_empty() {
            hash_profile(h, &self.sea_cliffs);
        }
        if self.detail.is_on() {
            self.detail.hash_into(h);
        }
        if self.fjords.is_on() {
            self.fjords.hash_into(h);
        }
    }

    /// Why the parameters cannot make a relief, if they cannot.
    pub fn check(&self) -> Result<(), String> {
        self.erosion_mountains.check()?;
        self.erosion_hills.check()?;
        self.sea_cliffs.check()?;
        self.fjords.check()?;
        self.detail.check()?;
        self.scars.check()
    }

    /// The highest ground the relief can produce, metres (bounds for
    /// features that search the height range).
    pub fn max_height_m(&self) -> f32 {
        let erosion = crate::math::profile::Profile::of(&self.erosion_mountains, 1.0, 0.001, 1.0);
        let scar = (self.scars.cell_m > 0) as u32 as f32
            * (self.scars.radius_m[1] as f32
                * crate::math::profile::Profile::of(&self.scars.profile, 1.0, 0.1, 0.0).max()
                + self.scars.rim_noise_cm as f32);
        (self.upland_cm.max(self.lowland_cm) as f32
            + 1.6 * self.mountain_cm as f32 * erosion.max().max(1.0)
            + scar
            + 1.25
                * crate::math::profile::Profile::of(&self.sea_cliffs, 1.0, 1.0, 0.0)
                    .max()
                    .max(0.0)
            + self.plateau_cm as f32
            + self.terrace_step_cm.max(self.crag_step_cm) as f32)
            / 100.0
            + self.detail.max_m()
    }
}

impl Default for ReliefConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}
