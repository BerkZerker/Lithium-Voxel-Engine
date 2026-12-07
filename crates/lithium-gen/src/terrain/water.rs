//! Generated still water (first half): seas below the sea level and lakes
//! in hollows, written as voxels of the stage's [`WaterConfig::water`]
//! material at every level of detail, born settled (the water simulation
//! has nothing to do in a fresh world: every body is contained).
//!
//! - **Seas.** With [`WaterConfig::sea`], every column whose ground lies
//!   below the sea level holds water up to it. A level set of the height
//!   field is contained by construction: its neighbours are at or above
//!   the sea level.
//! - **Lakes.** At most one per [`WaterConfig::lake_cell_m`] square, hashed, on fairly
//!   flat land above the sea. A lake's level is the lowest ground on two
//!   rings around it (the shore and the bank), less a margin, rounded
//!   down to a level 0 voxel so the surface is flat at full detail. Inside
//!   the wobbly shore the ground is lowered to a bowl under the level;
//!   in the bank ring around it, ground that dips below the level is
//!   raised a voxel above it (a levee), so the water is contained whatever
//!   the terrain does between the rings. Lakes keep away from collapsed
//!   caverns (whose pits would drain them).
//!
//! Everything is a pure function of the column in metres (and the
//! config), so every level shows the same water and chunks agree at
//! their borders. Wet columns get a bed ([`WaterConfig::bed`]) and no
//! grass; trees and
//! props do not stand in water. The parameters are [`WaterConfig`], a
//! `serde` field of [`super::TerrainConfig`] hashed into its
//! [`super::TerrainConfig::stable_hash`].

use glam::{IVec2, IVec3, Vec2};
use lithium_core::MaterialRegistry;
use lithium_core::materials::AIR;
use serde::{Deserialize, Serialize};

use std::borrow::Cow;
use std::sync::Arc;

use super::box_cache::{BoxCache, box_key};
use super::collapse::{CollapseConfig, sites_in_box};
use super::columns::{ColumnGrid, MARGIN, SIDE};
use super::field::{Fields, Strata};
use super::flora::top_voxel;
use super::rivers::{NearSeg, River, RiverCache, RiverConfig, RiverHit, rivers_in_box};
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, next, unit, value2};
use crate::registry::{GenError, MaterialName, resolve_material};

pub mod cenote;
mod ice;
pub use cenote::CenoteConfig;

/// Salt of the lake site hashes.
pub(crate) const LAKE_SALT: u32 = 0x7F4A_7C15;
/// Salt of the cenote choice.
const CENOTE_SALT: u32 = 0x5E0C_47E1;
/// Salt of the outlet choice.
const OUTLET_SALT: u32 = 0x0B7E_1E75;
/// Distance beyond the reach where an outlet's ground must lie below its
/// lip, metres (the fall needs somewhere to go).
const OUTLET_DROP_AT: f32 = 2.0;
/// How far below the lip that ground must lie, metres.
const OUTLET_DROP: f32 = 0.25;
/// Most a lake reaches from its centre (bank included), as a share of
/// its cell: centres stay in the middle 40 % of their cell, so two lakes
/// never touch.
const MAX_LAKE_REACH: f32 = 0.3;
/// Bank ring outer radius as a multiple of the shore radius.
const BANK: f32 = 1.6;
/// Steepest bank, rise over run: the ground around the shore is lowered
/// to at most this slope above the level, so a lake sits in a hollow
/// instead of behind a wall.
const BANK_SLOPE: f32 = 0.7;
/// Highest ground over the level on the rims, metres (and at most a
/// 40 % of the radius): steeper sites are refused.
const MAX_RIM_RISE: f32 = 4.0;
/// Amplitude of the shore's wobble, metres.
const WOBBLE: f32 = 0.8;
/// Level 0 voxel edge, metres (lake levels sit on its multiples).
const VOXEL0: f32 = 1.0 / 16.0;
/// Rim samples per ring.
const RIM_SAMPLES: usize = 16;
/// Trees and props keep this far above the sea (metres).
const SHORE_CLEARANCE: f32 = 0.25;
/// Points tried per lake cell; the lowest is the lake's centre.
const LAKE_CANDIDATES: usize = 6;

/// Generator parameters of seas and lakes. Integers so the config stays
/// `Eq` and hashes exactly.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WaterConfig {
    /// Fill every column below the sea level with water.
    pub sea: bool,
    /// Sea level, centimetres above y = 0 (also where the shore's sand
    /// band sits, with or without seas).
    pub sea_level_cm: i32,
    /// Lake sites per square kilometre (0 turns lakes off); about a third
    /// survive the site rules (flat land, above the sea, no sinkhole).
    pub lakes_per_km2: u32,
    /// Smallest mean shore radius, centimetres.
    pub lake_radius_min_cm: u32,
    /// Largest mean shore radius, centimetres (at most a fifth of
    /// `lake_cell_m` after the bank and the lobes).
    pub lake_radius_max_cm: u32,
    /// Shallowest depth at the centre, centimetres.
    pub lake_depth_min_cm: u32,
    /// Deepest depth at the centre, centimetres.
    pub lake_depth_max_cm: u32,
    /// Percentage of lakes with an outlet: a notch in the bank down to a
    /// lip below the level on the side where the land falls away, so the
    /// lake is the source of a fall.
    pub outlet_percent: u32,
    /// Height of the lake's level over its outlet's lip, centimetres.
    pub outlet_head_cm: u32,
    /// Width of an outlet, centimetres.
    pub outlet_width_cm: u32,
    /// How much farther than 2 m past the bank an outlet's channel may run
    /// to reach falling land, centimetres (a lake in a basin spills at its
    /// lowest rim and its channel runs on downhill).
    pub outlet_run_cm: u32,
    /// Side of the square that holds at most one lake, metres (a lake
    /// reaches at most 30 % of it from its centre).
    pub lake_cell_m: u32,
    /// Largest relative bulge of each of a shore's two shape harmonics,
    /// per mille.
    pub lake_lobe_permille: u32,
    /// A lake's level below the lowest ground on its rims, centimetres.
    pub rim_margin_cm: u32,
    /// The liquid seas, lakes and rivers are made of.
    pub water: MaterialName,
    /// The ground under the water (the columns' surface and layer).
    pub bed: MaterialName,
    /// Rivers from high ground to lakes and the sea ([`super::rivers`]).
    pub rivers: RiverConfig,
    /// The cenotes' sizes (where they are is the biomes'
    /// `cenotes_permille`).
    pub cenotes: CenoteConfig,
}

impl WaterConfig {
    /// The default world's seas and lakes.
    pub const DEFAULT: Self = Self {
        sea: true,
        sea_level_cm: 0,
        lakes_per_km2: 24,
        lake_radius_min_cm: 800,
        lake_radius_max_cm: 1800,
        lake_depth_min_cm: 150,
        lake_depth_max_cm: 450,
        outlet_percent: 100,
        outlet_head_cm: 50,
        outlet_width_cm: 250,
        outlet_run_cm: 1400,
        lake_cell_m: 128,
        lake_lobe_permille: 150,
        rim_margin_cm: 15,
        water: Cow::Borrowed("water"),
        bed: Cow::Borrowed("sand"),
        rivers: RiverConfig::DEFAULT,
        cenotes: CenoteConfig::DEFAULT,
    };

    /// No water at all (`--no-water`): the terrain of a world without
    /// water, beaches at the sea level included.
    pub const OFF: Self = Self {
        sea: false,
        lakes_per_km2: 0,
        rivers: RiverConfig::OFF,
        ..Self::DEFAULT
    };

    /// The sea level in metres.
    pub fn sea_level_m(&self) -> f32 {
        self.sea_level_cm as f32 / 100.0
    }

    /// Whether the config generates any water.
    pub fn any(&self) -> bool {
        self.sea || self.lakes_per_km2 > 0 || self.rivers.rivers_per_km2 > 0
    }

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        h.write_u32(self.sea as u32);
        h.write_u32(self.sea_level_cm as u32);
        for v in [
            self.lakes_per_km2,
            self.lake_radius_min_cm,
            self.lake_radius_max_cm,
            self.lake_depth_min_cm,
            self.lake_depth_max_cm,
            self.outlet_percent,
            self.outlet_head_cm,
            self.outlet_width_cm,
            self.outlet_run_cm,
            self.lake_cell_m,
            self.lake_lobe_permille,
            self.rim_margin_cm,
        ] {
            h.write_u32(v);
        }
        h.write_bytes(self.water.as_bytes());
        h.write_bytes(self.bed.as_bytes());
        self.rivers.hash_into(h);
        self.cenotes.hash_into(h);
    }

    /// Side of a lake's cell, metres.
    pub fn lake_cell(&self) -> f32 {
        self.lake_cell_m.max(16) as f32
    }

    /// Most a lake reaches from its centre (bank included), metres.
    pub fn max_lake_reach(&self) -> f32 {
        MAX_LAKE_REACH * self.lake_cell()
    }

    fn lobe(&self) -> f32 {
        self.lake_lobe_permille.min(400) as f32 / 1000.0
    }

    /// Hash threshold for "this cell has a lake site", the chance scaled
    /// by `permille` (a biome's).
    fn threshold(&self, permille: u32) -> u64 {
        let area = (self.lake_cell() * self.lake_cell()) as u64;
        let t = self.lakes_per_km2 as u64 * area * (1u64 << 32) / 1_000_000;
        (t.min(u32::MAX as u64) * permille as u64 / 1000).min(u32::MAX as u64)
    }

    /// The largest shore radius, metres, capped so a lake stays within
    /// [`WaterConfig::max_lake_reach`].
    fn radius_cap(&self) -> f32 {
        let r = self.lake_radius_max_cm as f32 / 100.0;
        r.min((self.max_lake_reach() - WOBBLE) / (BANK * (1.0 + 2.0 * self.lobe())))
    }
}

impl Default for WaterConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// [`WaterConfig`]'s materials resolved against a pack's table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WaterMaterials {
    /// [`WaterConfig::water`].
    pub water: u8,
    /// [`WaterConfig::bed`].
    pub bed: u8,
}

impl WaterMaterials {
    /// Resolve `config`'s names in `materials`.
    pub fn resolve(config: &WaterConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        Ok(Self {
            water: resolve_material(materials, "water", &config.water)?,
            bed: resolve_material(materials, "water", &config.bed)?,
        })
    }
}

/// The outlet of a lake: a notch through the bank down to the lip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outlet {
    /// Direction from the centre (unit, x z).
    pub dir: Vec2,
    /// The notch's ground, metres (a multiple of a level 0 voxel, below
    /// the level).
    pub lip: f32,
    /// Half the notch's width, metres.
    pub half_width: f32,
    /// Where the channel ends, metres from the centre (the land beyond
    /// lies below the lip).
    pub length: f32,
}

/// One generated lake.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lake {
    /// Site grid cell.
    pub cell: (i32, i32),
    /// Centre (x, z metres).
    pub centre: Vec2,
    /// Mean shore radius, metres.
    pub radius: f32,
    /// Water surface, metres (a multiple of a level 0 voxel).
    pub level: f32,
    /// Depth of the bowl at the centre below the level, metres.
    pub depth: f32,
    /// Farthest the lake (with its bank) reaches from its centre, metres.
    pub reach: f32,
    /// Its outlet, if it has one.
    pub outlet: Option<Outlet>,
    /// A cenote: a shaft with sheer walls, its water well under the rim,
    /// no bank and no outlet.
    pub cenote: bool,
    /// The ice it is frozen under and its thickness, metres (material 0:
    /// open water).
    pub ice: (u8, f32),
    lobes: [(Vec2, f32); 2],
    seed: u32,
}

impl Lake {
    /// The lake of cell `(cx, cz)`, if it has one.
    pub fn for_cell(
        fields: &Fields,
        cfg: &WaterConfig,
        collapse: &CollapseConfig,
        seed: u32,
        cx: i32,
        cz: i32,
    ) -> Option<Lake> {
        let h0 = hash2(seed ^ LAKE_SALT, cx, cz);
        let cell = cfg.lake_cell();
        // The chance and size of the biome at the cell's middle, and its
        // share of cenotes.
        let b = match fields.lake_biomes.as_ref() {
            Some(b) if (h0 as u64) < cfg.threshold(b.most_permille) => {
                b.at(fields, (cx as f32 + 0.5) * cell, (cz as f32 + 0.5) * cell)
            }
            _ => super::lake_biomes::LakeBiome::DEFAULT,
        };
        if (h0 as u64) >= cfg.threshold(b.chance_permille) {
            return None;
        }
        let mut h = h0;
        let mut rnd = || {
            h = next(h);
            unit(h)
        };
        // The lowest of a few hashed points in the middle of the cell: a
        // lake sits in a hollow the relief made.
        let mut centre = Vec2::ZERO;
        let mut lowest = f32::INFINITY;
        for _ in 0..LAKE_CANDIDATES {
            let p = Vec2::new(
                (cx as f32 + 0.3 + 0.4 * rnd()) * cell,
                (cz as f32 + 0.3 + 0.4 * rnd()) * cell,
            );
            let y = fields.water_ground(p.x, p.y);
            if y < lowest {
                (centre, lowest) = (p, y);
            }
        }
        // The craters' bowls and blast fields stay dry.
        if fields.scars.any() && fields.scar_influence(centre.x, centre.y) > fields.scars.dry {
            return None;
        }
        if b.cenotes > 0.0 && unit(next(h0 ^ CENOTE_SALT)) < b.cenotes {
            return Self::cenote(fields, cfg, collapse, seed, h0, (cx, cz), centre, &mut rnd);
        }
        let lerp = |a: u32, b: u32, t: f32| (a as f32 + (b as f32 - a as f32) * t) / 100.0;
        let radius = (lerp(cfg.lake_radius_min_cm, cfg.lake_radius_max_cm, rnd()) * b.radius)
            .min(cfg.radius_cap())
            .max(1.0);
        let depth = lerp(cfg.lake_depth_min_cm, cfg.lake_depth_max_cm, rnd()).max(VOXEL0);
        let mut lobe = || {
            let a = rnd() * std::f32::consts::TAU;
            let axis = Vec2::new(crate::math::cos(a), crate::math::sin(a));
            (axis, cfg.lobe() * (2.0 * rnd() - 1.0))
        };
        let lobes = [lobe(), lobe()];
        let seed_shore = next(h0 ^ LAKE_SALT);
        let mut lake = Lake {
            cell: (cx, cz),
            centre,
            radius,
            level: 0.0,
            depth,
            reach: radius * (1.0 + 2.0 * cfg.lobe()) * BANK + WOBBLE,
            outlet: None,
            cenote: false,
            ice: b.ice,
            lobes,
            seed: seed_shore,
        };
        // The rims: the lowest ground at the shore and at the bank's
        // outer edge sets the level.
        let y0 = fields.water_ground(centre.x, centre.y);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        // The spill point: the direction of the lowest ground on the
        // bank's outer ring, where an outlet would lead.
        let (mut low_rim, mut low_dir) = (f32::INFINITY, Vec2::X);
        for i in 0..RIM_SAMPLES {
            let a = i as f32 * (std::f32::consts::TAU / RIM_SAMPLES as f32);
            let dir = Vec2::new(crate::math::cos(a), crate::math::sin(a));
            for k in [1.0, BANK] {
                let p = centre + dir * (lake.shore_of(dir, Vec2::ZERO, false) * k);
                let y = fields.water_ground(p.x, p.y);
                lo = lo.min(y);
                hi = hi.max(y);
                if k == BANK && y < low_rim {
                    (low_rim, low_dir) = (y, dir);
                }
            }
        }
        lake.level = ((lo - cfg.rim_margin_cm as f32 / 100.0) / VOXEL0).floor() * VOXEL0;
        // Above the sea, on fairly flat land, the centre in a hollow or
        // a plain (not a hill top that would need a crater).
        let sea = fields.sea_level;
        let rise = hi - lake.level;
        if lake.level < sea + 0.5 || rise > MAX_RIM_RISE.min(0.4 * radius) || y0 - lake.level > 3.0
        {
            return None;
        }
        // Away from collapsed caverns, whose pits would drain it.
        let mut sites = Vec::new();
        let r = Vec2::splat(lake.reach);
        sites_in_box(fields, collapse, seed, centre - r, centre + r, &mut sites);
        if !sites.is_empty() {
            return None;
        }
        // An outlet at the spill point, its channel running on until the
        // land falls away below its lip.
        let ho = next(h0 ^ OUTLET_SALT);
        if (ho % 100) < cfg.outlet_percent {
            let head = (cfg.outlet_head_cm as f32 / 100.0 / VOXEL0)
                .round()
                .max(1.0)
                * VOXEL0;
            let lip = lake.level - head;
            let half_width = (cfg.outlet_width_cm as f32 / 200.0).max(VOXEL0);
            let mut d = lake.reach + OUTLET_DROP_AT;
            let run = cfg.outlet_run_cm as f32 / 100.0;
            let end = (lake.reach + OUTLET_DROP_AT + run).min(cfg.max_lake_reach() - half_width);
            while d <= end {
                let p = centre + low_dir * d;
                if fields.water_ground(p.x, p.y) < lip - OUTLET_DROP {
                    lake.outlet = Some(Outlet {
                        dir: low_dir,
                        lip,
                        half_width,
                        length: d,
                    });
                    break;
                }
                d += 1.0;
            }
        }
        Some(lake)
    }

    /// The voxel at the floor of the outlet's notch just outside the
    /// shore, if the lake has an outlet.
    pub fn lip_voxel(&self) -> Option<glam::IVec3> {
        let o = self.outlet?;
        let p = self.centre + o.dir * (self.shore_of(o.dir, Vec2::ZERO, false) + 1.0);
        Some(glam::IVec3::new(
            (p.x / VOXEL0).floor() as i32,
            (o.lip / VOXEL0).round() as i32,
            (p.y / VOXEL0).floor() as i32,
        ))
    }

    /// Shore radius in direction `dir` (unit, from the centre), with the
    /// fine wobble at point `p` when `wobble`.
    fn shore_of(&self, dir: Vec2, p: Vec2, wobble: bool) -> f32 {
        let c2 = dir.dot(self.lobes[0].0);
        let c3 = dir.dot(self.lobes[1].0);
        let shape = 1.0
            + self.lobes[0].1 * (2.0 * c2 * c2 - 1.0)
            + self.lobes[1].1 * (4.0 * c3 * c3 * c3 - 3.0 * c3);
        let w = if wobble {
            WOBBLE * (2.0 * value2(self.seed, p.x * 0.25, p.y * 0.25) - 1.0)
        } else {
            0.0
        };
        self.radius * shape + w
    }

    /// What the lake does to the column at `(x, z)` (metres) with ground
    /// `h`: the new ground and, if the column holds water, its surface.
    /// `None` outside its reach.
    pub fn column(&self, x: f32, z: f32, h: f32) -> Option<(f32, Option<f32>)> {
        let p = Vec2::new(x, z);
        let d = p - self.centre;
        if self.cenote {
            return self.cenote_column(p, d, h);
        }
        let rho2 = d.length_squared();
        // The outlet's strip: the bed, the notch through the bank down
        // to the lip and the channel beyond, so the water meets the notch.
        let lip = self.outlet.and_then(|o| {
            let along = d.dot(o.dir);
            (along > 0.0
                && along <= o.length
                && (d - o.dir * along).length_squared() < o.half_width * o.half_width)
                .then_some(o.lip)
        });
        if rho2 >= self.reach * self.reach {
            // A dry channel with a sand bed beyond the bank.
            return lip.map(|lip| {
                let g = h.min(lip);
                (g, Some(g))
            });
        }
        let rho = rho2.sqrt();
        let dir = if rho > 1e-6 { d / rho } else { Vec2::X };
        let shore = self.shore_of(dir, p, true).max(0.5);
        if rho < shore {
            let t = rho / shore;
            let bed = self.level - self.depth * (1.0 - t * t);
            let g = h.min(bed).min(lip.unwrap_or(f32::INFINITY));
            return Some((g, (g < self.level).then_some(self.level)));
        }
        if let Some(lip) = lip {
            // A dry channel with a sand bed (its surface is its ground: no
            // water, no grass).
            let g = h.min(lip);
            return Some((g, Some(g)));
        }
        if rho < shore * BANK {
            // The bank: lowered to a slope up from the level, and never
            // below a voxel over it (a levee where the land dips).
            let slope = self.level + BANK_SLOPE * (rho - shore);
            return Some((h.min(slope).max(self.level + VOXEL0), None));
        }
        Some((h, None))
    }

    /// Whether a trunk or prop based at `(x, z)` with footprint radius
    /// `r` would stand in or on the bank of the lake.
    pub fn blocks(&self, x: f32, z: f32, r: f32) -> bool {
        let e = self.extent() + r;
        (Vec2::new(x, z) - self.centre).length_squared() < e * e
    }

    /// Farthest anything of the lake (its bank or its outlet channel)
    /// reaches from its centre, metres.
    pub fn extent(&self) -> f32 {
        self.outlet
            .map_or(self.reach, |o| self.reach.max(o.length + o.half_width))
    }
}

/// The lakes whose reach meets the `xz` box `[lo, hi]` (metres), cell
/// order (z, then x).
pub fn lakes_in_box(
    fields: &Fields,
    cfg: &WaterConfig,
    collapse: &CollapseConfig,
    seed: u32,
    lo: Vec2,
    hi: Vec2,
    out: &mut Vec<Lake>,
) {
    out.clear();
    if cfg.lakes_per_km2 == 0 {
        return;
    }
    let (reach, cell) = (cfg.max_lake_reach(), cfg.lake_cell());
    let c0 = ((lo - reach) / cell).floor().as_ivec2();
    let c1 = ((hi + reach) / cell).floor().as_ivec2();
    for cz in c0.y..=c1.y {
        for cx in c0.x..=c1.x {
            if let Some(l) = Lake::for_cell(fields, cfg, collapse, seed, cx, cz) {
                let q = l.centre.clamp(lo, hi);
                if (q - l.centre).length_squared() < l.extent() * l.extent() {
                    out.push(l);
                }
            }
        }
    }
}

/// A river near a chunk and the segments of it that may reach the
/// chunk.
#[derive(Debug, Clone)]
pub struct NearRiver {
    /// The river.
    pub river: Arc<River>,
    /// Its segments near the chunk ([`River::segments_in_box`]).
    pub segs: Vec<u32>,
}

/// The ground and water surface of the column at `(x, z)` with ground
/// `h`, given the lakes and rivers near it and the sea (`sea`: its level
/// when seas are on). Lakes come first; a river's channel crosses the
/// bank of the lake it flows into (the same level: one body), and no
/// river lowers a lake's bank below a voxel over the lake.
pub fn column(
    lakes: &[Lake],
    rivers: &[NearRiver],
    sea: Option<f32>,
    x: f32,
    z: f32,
    h: f32,
) -> (f32, Option<f32>) {
    let segs: Vec<Vec<NearSeg>> = rivers
        .iter()
        .map(|r| {
            r.segs
                .iter()
                .map(|&seg| NearSeg { seg, lb2: 0.0 })
                .collect()
        })
        .collect();
    let views: Vec<(&River, &[NearSeg])> = rivers
        .iter()
        .zip(&segs)
        .map(|(r, s)| (&*r.river, &s[..]))
        .collect();
    column_in(lakes, &views, sea, x, z, h)
}

/// [`column`] with each river given as the segments that may reach the
/// column ([`River::segments_near`]).
///
/// Where rivers meet, the highest channel level and the highest bank
/// level decide: a channel holds its water unless a higher river's bank
/// (or the bank of a lake of another level) stands there, which dams it,
/// so water of one level never touches lower water. Rivers of one level
/// simply join. Outside every channel and bank, the lowest valley wins.
fn column_in(
    lakes: &[Lake],
    rivers: &[(&River, &[NearSeg])],
    sea: Option<f32>,
    x: f32,
    z: f32,
    h: f32,
) -> (f32, Option<f32>) {
    let mut ground = h;
    let mut top = None;
    // The level of the lake whose reach holds the column where it is dry
    // there (its bank), and the ground the lake gives it.
    let mut lake_bank = None;
    let mut wet = false;
    for l in lakes {
        if let Some((g, w)) = l.column(x, z, h) {
            ground = g;
            top = w;
            if w.is_some() {
                wet = true;
            } else {
                lake_bank = Some((l.level, g));
            }
            // Lakes never overlap (their cell and reach).
            break;
        }
    }
    if !wet && !rivers.is_empty() {
        let mut chan: Option<(f32, f32)> = None;
        let mut bank: Option<(f32, bool)> = None;
        let mut valley = f32::INFINITY;
        for (r, segs) in rivers {
            match r.hit(segs, x, z, ground) {
                Some(RiverHit::Channel { level, bed }) => {
                    if chan.is_none_or(|(l, b)| level > l || (level == l && bed < b)) {
                        chan = Some((level, bed));
                    }
                }
                Some(RiverHit::Bank { level, levee }) => {
                    if bank.is_none_or(|(l, v)| level > l || (level == l && levee && !v)) {
                        bank = Some((level, levee));
                    }
                }
                Some(RiverHit::Valley { ground: g }) => valley = valley.min(g),
                None => {}
            }
        }
        let open = |level: f32| {
            bank.is_none_or(|(b, _)| b <= level) && lake_bank.is_none_or(|(l, _)| l == level)
        };
        match (chan, bank) {
            (Some((level, bed)), _) if open(level) => {
                ground = ground.min(bed);
                top = Some(level);
            }
            (_, Some((level, levee))) => ground = RiverHit::bank_ground(level, levee, ground),
            // A channel dammed by a lake's bank of another level: the
            // lake's ground stays.
            (Some(_), None) => {}
            (None, None) => ground = ground.min(valley),
        }
        if top.is_none()
            && let Some((level, g)) = lake_bank
        {
            // Never under a voxel over the lake where its bank stood
            // higher (the bank ring keeps the lake contained).
            ground = ground.max(g.min(level + VOXEL0));
        }
    }
    if let Some(s) = sea
        && ground < s
    {
        top = Some(top.map_or(s, |t: f32| t.max(s)));
    }
    (ground, top)
}

/// The water of one chunk, reused between chunks.
#[derive(Debug, Default)]
pub struct WaterGrid {
    /// Lakes near the chunk (cell order).
    pub lakes: Vec<Lake>,
    /// Rivers near the chunk (cell order).
    pub rivers: Vec<NearRiver>,
    found: Vec<Arc<River>>,
    /// Per column of the chunk plus margin (`ColumnGrid` order): the
    /// water surface, metres, or `-inf` when dry.
    tops: Vec<f32>,
    /// The sea level when seas are on.
    sea: Option<f32>,
    /// Highest water surface over the chunk's lakes and sea, if any.
    pub top_max: Option<f32>,
    /// Per river and bin of [`BIN`] x [`BIN`] columns: the range of
    /// `bin_segs` holding the segments that may reach the bin.
    bin_ranges: Vec<(u32, u32)>,
    bin_segs: Vec<NearSeg>,
}

/// What [`WaterGrid::find`] collects for a box, cached for the box's
/// other rows ([`WaterGrid::find_cached`]).
#[derive(Debug)]
pub(crate) struct WaterFound {
    lakes: Vec<Lake>,
    rivers: Vec<NearRiver>,
    top_max: Option<f32>,
    bed: Option<f32>,
}

/// Columns per side of a bin of [`WaterGrid::apply`]'s segment lists.
const BIN: i32 = 10;
/// Bins per side of a chunk's columns.
const BINS: i32 = (SIDE + BIN - 1) / BIN;

impl WaterGrid {
    /// Forget the last chunk's water (a pipeline without the stage).
    pub fn clear(&mut self) {
        self.lakes.clear();
        self.rivers.clear();
        self.found.clear();
        self.tops.clear();
        self.sea = None;
        self.top_max = None;
    }

    /// Collect the lakes near the chunk whose columns start at global
    /// voxel `base` (x, z) at voxel size `vs`, padded by `pad` metres
    /// (trees reach in from outside). Returns the lowest lake bed, if
    /// any lake is near.
    #[allow(clippy::too_many_arguments)] // reason: the generator's state, passed through
    pub fn find(
        &mut self,
        fields: &Fields,
        cfg: &WaterConfig,
        collapse: &CollapseConfig,
        seed: u32,
        rivers: &RiverCache,
        base: IVec2,
        vs: f32,
        pad: f32,
    ) -> Option<f32> {
        self.sea = cfg.sea.then(|| cfg.sea_level_m());
        let lo = base.as_vec2() * vs - pad;
        let hi = (base + 64).as_vec2() * vs + pad;
        lakes_in_box(fields, cfg, collapse, seed, lo, hi, &mut self.lakes);
        rivers_in_box(fields, cfg, collapse, seed, rivers, lo, hi, &mut self.found);
        self.rivers.clear();
        for r in &self.found {
            let mut segs = Vec::new();
            r.segments_in_box(lo, hi, &mut segs);
            if !segs.is_empty() {
                self.rivers.push(NearRiver {
                    river: r.clone(),
                    segs,
                });
            }
        }
        self.top_max = self
            .lakes
            .iter()
            .map(|l| l.level)
            .chain(self.rivers.iter().map(|r| r.river.highest_level()))
            .reduce(f32::max);
        self.lakes
            .iter()
            .map(|l| l.level - l.depth)
            .chain(self.rivers.iter().map(|r| r.river.lowest_bed()))
            .reduce(f32::min)
    }

    /// [`Self::find`] through `cache`: the rows of a chunk column find the
    /// same water.
    #[allow(clippy::too_many_arguments)] // reason: the generator's state, passed through
    pub(crate) fn find_cached(
        &mut self,
        cache: &BoxCache<WaterFound>,
        stage: usize,
        fields: &Fields,
        cfg: &WaterConfig,
        collapse: &CollapseConfig,
        seed: u32,
        rivers: &RiverCache,
        base: IVec2,
        vs: f32,
        pad: f32,
    ) -> Option<f32> {
        let lo = base.as_vec2() * vs - pad;
        let hi = (base + 64).as_vec2() * vs + pad;
        let key = box_key(lo, hi, 0.0, stage);
        if let Some(f) = cache.get(&key) {
            self.sea = cfg.sea.then(|| cfg.sea_level_m());
            self.lakes.clone_from(&f.lakes);
            self.rivers.clone_from(&f.rivers);
            self.top_max = f.top_max;
            return f.bed;
        }
        let bed = self.find(fields, cfg, collapse, seed, rivers, base, vs, pad);
        cache.put(
            key,
            WaterFound {
                lakes: self.lakes.clone(),
                rivers: self.rivers.clone(),
                top_max: self.top_max,
                bed,
            },
        );
        bed
    }

    /// Shape the columns of `cols` (chunk plus margin) for the water:
    /// lake bowls and banks, beds of `bed` without grass under water, and
    /// the surface of every wet column. Call after the pits.
    pub fn apply(&mut self, cols: &mut ColumnGrid, vs: f32, bed: u8) {
        self.tops.clear();
        self.tops.resize((SIDE * SIDE) as usize, f32::NEG_INFINITY);
        if self.lakes.is_empty() && self.rivers.is_empty() && self.sea.is_none() {
            return;
        }
        // Each river's segments by bin of columns: a column scans only
        // the segments that may reach its bin.
        self.bin_ranges.clear();
        self.bin_segs.clear();
        for r in &self.rivers {
            for bz in 0..BINS {
                for bx in 0..BINS {
                    let v0 = cols.origin + IVec2::new(bx, bz) * BIN;
                    let lo = v0.as_vec2() * vs;
                    let hi = (v0 + BIN).as_vec2() * vs;
                    let start = self.bin_segs.len() as u32;
                    r.river.segments_near(&r.segs, lo, hi, &mut self.bin_segs);
                    self.bin_ranges.push((start, self.bin_segs.len() as u32));
                }
            }
        }
        let mut views: Vec<(&River, &[NearSeg])> = Vec::with_capacity(self.rivers.len());
        let bins = (BINS * BINS) as usize;
        for lz in 0..SIDE {
            for lx in 0..SIDE {
                let v = cols.origin + IVec2::new(lx, lz);
                let (x, z) = ((v.x as f32 + 0.5) * vs, (v.y as f32 + 0.5) * vs);
                let i = (lz * SIDE + lx) as usize;
                let bin = ((lz / BIN) * BINS + lx / BIN) as usize;
                views.clear();
                for (k, r) in self.rivers.iter().enumerate() {
                    let (a, b) = self.bin_ranges[k * bins + bin];
                    if a < b {
                        views.push((&*r.river, &self.bin_segs[a as usize..b as usize]));
                    }
                }
                let c = &mut cols.cols[i];
                let (ground, top) = column_in(&self.lakes, &views, self.sea, x, z, c.h);
                c.h = ground;
                if let Some(t) = top {
                    self.tops[i] = t;
                    c.strata = Strata::layered(bed, bed, 0.5);
                    c.grass = 0.0;
                    if self.sea == Some(t) {
                        self.top_max = Some(self.top_max.map_or(t, |m: f32| m.max(t)));
                    }
                }
            }
        }
    }

    /// The water surface of chunk column `(x, z)` (may be in the margin),
    /// metres, if it holds water.
    pub fn top(&self, x: i32, z: i32) -> Option<f32> {
        let t = *self.tops.get(((z + MARGIN) * SIDE + x + MARGIN) as usize)?;
        (t > f32::NEG_INFINITY).then_some(t)
    }

    /// Whether a trunk or prop based at `(x, z)` (ground `y`, metres)
    /// with footprint radius `r` would stand in water or on a lake or
    /// river bank.
    pub fn blocks(&self, x: f32, y: f32, z: f32, r: f32) -> bool {
        self.sea.is_some_and(|s| y < s + SHORE_CLEARANCE)
            || self.lakes.iter().any(|l| l.blocks(x, z, r))
            || self.rivers.iter().any(|n| n.river.blocks(&n.segs, x, z, r))
    }

    /// Whether the column at `(x, z)` (ground `y`, metres) lies within
    /// `r` metres of a lake's or a river's bank, or on the sea's
    /// waterline (the surface rules' `near_water_cm`). The sea's distance
    /// is not known per column, so it counts only at its edge.
    pub fn near(&self, x: f32, y: f32, z: f32, r: f32) -> bool {
        self.blocks(x, y, z, r)
    }

    /// Fill the water into the chunk at `base` (after everything else:
    /// water takes only air). A voxel is water when its centre lies below
    /// the surface, so coarse levels round the surface to their nearest
    /// voxel boundary.
    pub fn fill(&self, cols: &ColumnGrid, base: IVec3, vs: f32, water: u8, out: &mut ChunkBuilder) {
        if self.top_max.is_none_or(|t| t <= base.y as f32 * vs) {
            return;
        }
        for lz in 0..64 {
            for lx in 0..64 {
                let Some(t) = self.top(lx, lz) else {
                    continue;
                };
                let ground = top_voxel(cols.at(lx, lz).h, vs);
                // Voxels whose centre is below the surface: gy < t/vs - 0.5.
                let end = (t / vs - 0.5).ceil() as i32;
                for gy in (ground + 1).max(base.y)..end.min(base.y + 64) {
                    let p = IVec3::new(lx, gy - base.y, lz);
                    if out.get(p.x as u32, p.y as u32, p.z as u32) == AIR {
                        out.set(p.x as u32, p.y as u32, p.z as u32, water);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "water_tests.rs"]
mod tests;
