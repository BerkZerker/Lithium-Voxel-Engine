//! Collapsed caverns: a cave whose roof fell in long ago leaves a
//! sinkhole, a steep-walled pit open to the sky with a cone of rubble
//! (gravel and stone blocks) on its floor.
//!
//! Sites sit at most one per [`COLLAPSE_CELL`] square, hashed, only where
//! caves form ([`Fields::cave_region`]) on ground that is neither a cliff
//! nor a beach. A site lowers the columns inside its wall to the rubble
//! cone's surface and slumps a lip around it; everything is a pure
//! function of the column (and, for the rubble, the voxel) in metres, so
//! every level of detail shows the same pits and chunks agree at their
//! borders. Trees and props whose base falls inside a pit are not placed.
//! The parameters are [`CollapseConfig`], a `serde` field of
//! [`super::TerrainConfig`], so can lift this into a generator stage
//! unchanged.

use std::borrow::Cow;

use glam::{IVec3, Vec2};
use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use super::columns::{ColumnGrid, MARGIN, SIDE};
use super::field::{Fields, Strata};
use super::flora::top_voxel;
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, hash3, next, unit, value2};
use crate::registry::{GenError, MaterialName, resolve_material};

/// Salt of the site hashes.
pub(crate) const COLLAPSE_SALT: u32 = 0xE9B5_DBA5;
/// Salt of the rubble blocks.
pub(crate) const RUBBLE_SALT: u32 = 0xB5C0_FBCF;
/// Salt of the choice of a shaft.
pub(crate) const SHAFT_SALT: u32 = 0x72BE_5D74;

/// Side of the square that holds at most one site, metres. With
/// [`CollapseConfig::per_km2`] the chance a cell has a site is
/// `per_km2 * 64^2 / 10^6`, so densities above 244 per km² saturate.
pub const COLLAPSE_CELL: f32 = 64.0;
/// Amplitude of the roughness of the pit wall, metres: a coarse wobble
/// (about 1 m features) plus a fine one (0.2 m).
const WALL_WOBBLE: f32 = 0.6;
const WALL_FINE: f32 = 0.15;
/// Thinnest rubble layer over the pit floor, metres.
const MIN_RUBBLE: f32 = 0.5;
/// Width of the slumped lip around the wall, as a fraction of the radius.
const RIM: f32 = 0.3;
/// Largest relative wall bulge of each of the two shape harmonics.
const LOBE: f32 = 0.2;
/// Edge of a rubble block, metres.
const BLOCK: f32 = 0.5;

/// Generator parameters of collapsed caverns. Integers so the config
/// stays `Eq` and hashes exactly ([`super::TerrainConfig::stable_hash`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollapseConfig {
    /// Sites per square kilometre of cave region (0 turns the feature
    /// off).
    pub per_km2: u32,
    /// Smallest pit radius at the surface, centimetres.
    pub radius_min_cm: u32,
    /// Largest pit radius at the surface, centimetres.
    pub radius_max_cm: u32,
    /// Shallowest pit floor below the surface at the centre, centimetres.
    pub depth_min_cm: u32,
    /// Deepest pit floor below the surface at the centre, centimetres.
    pub depth_max_cm: u32,
    /// Height of the rubble cone's apex above the floor, per mille of the
    /// pit's depth.
    pub cone_permille: u32,
    /// Slope of the rubble cone, per mille (rise over run). The default,
    /// 700 (35°), is under gravel's 38° angle of repose, so the cone
    /// stands when the granular settle (`lithium_core::destruct`) touches
    /// it.
    pub cone_slope_permille: u32,
    /// Share of the rubble that is stone blocks instead of gravel, per
    /// mille.
    pub stone_permille: u32,
    /// Share of the sites that are shafts (narrow, deep sinkholes that
    /// drop into the deep cave floors), per mille.
    pub shaft_permille: u32,
    /// Smallest shaft radius at the surface, centimetres.
    pub shaft_radius_min_cm: u32,
    /// Largest shaft radius, centimetres.
    pub shaft_radius_max_cm: u32,
    /// Shallowest shaft floor below the surface, centimetres.
    pub shaft_depth_min_cm: u32,
    /// Deepest shaft floor below the surface, centimetres.
    pub shaft_depth_max_cm: u32,
    /// The rubble cone's loose material and the pit floor's surface.
    pub rubble: MaterialName,
    /// The blocks in the rubble (`stone_permille` of it).
    pub blocks: MaterialName,
}

impl CollapseConfig {
    /// The default world's sinkholes.
    pub const DEFAULT: Self = Self {
        per_km2: 40,
        radius_min_cm: 300,
        radius_max_cm: 900,
        depth_min_cm: 500,
        depth_max_cm: 1200,
        cone_permille: 600,
        cone_slope_permille: 700,
        stone_permille: 300,
        shaft_permille: 250,
        shaft_radius_min_cm: 250,
        shaft_radius_max_cm: 500,
        shaft_depth_min_cm: 3000,
        shaft_depth_max_cm: 5200,
        rubble: Cow::Borrowed("gravel"),
        blocks: Cow::Borrowed("stone"),
    };

    /// No sinkholes.
    pub const OFF: Self = Self {
        per_km2: 0,
        ..Self::DEFAULT
    };

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.per_km2,
            self.radius_min_cm,
            self.radius_max_cm,
            self.depth_min_cm,
            self.depth_max_cm,
            self.cone_permille,
            self.cone_slope_permille,
            self.stone_permille,
            self.shaft_permille,
            self.shaft_radius_min_cm,
            self.shaft_radius_max_cm,
            self.shaft_depth_min_cm,
            self.shaft_depth_max_cm,
        ] {
            h.write_u32(v);
        }
        h.write_bytes(self.rubble.as_bytes());
        h.write_bytes(self.blocks.as_bytes());
    }

    /// Farthest a site's effect reaches from its centre, metres.
    fn reach(&self) -> f32 {
        let r = self
            .radius_min_cm
            .max(self.radius_max_cm)
            .max(if self.shaft_permille > 0 {
                self.shaft_radius_max_cm
            } else {
                0
            }) as f32
            / 100.0;
        r * (1.0 + 2.0 * LOBE + RIM) + WALL_WOBBLE + WALL_FINE
    }

    /// Hash threshold for "this cell has a site".
    fn threshold(&self) -> u64 {
        let area = (COLLAPSE_CELL * COLLAPSE_CELL) as u64;
        (self.per_km2 as u64 * area * (1u64 << 32) / 1_000_000).min(u32::MAX as u64)
    }
}

impl Default for CollapseConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// [`CollapseConfig`]'s materials resolved against a pack's table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PitMaterials {
    /// [`CollapseConfig::rubble`].
    pub rubble: u8,
    /// [`CollapseConfig::blocks`].
    pub blocks: u8,
}

impl PitMaterials {
    /// Resolve `config`'s names in `materials`.
    pub fn resolve(
        config: &CollapseConfig,
        materials: &MaterialRegistry,
    ) -> Result<Self, GenError> {
        Ok(Self {
            rubble: resolve_material(materials, "collapse", &config.rubble)?,
            blocks: resolve_material(materials, "collapse", &config.blocks)?,
        })
    }
}

/// One collapsed cavern.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Site {
    /// Site grid cell.
    pub cell: (i32, i32),
    /// Centre of the pit (x, z metres).
    pub centre: Vec2,
    /// Mean wall radius, metres.
    pub radius: f32,
    /// Height of the pit floor under the rubble, metres.
    pub floor: f32,
    /// Where the rubble cone peaks (x, z metres).
    pub apex: Vec2,
    /// Cone height above the floor at the apex, metres.
    pub cone: f32,
    /// Cone slope (rise over run).
    slope: f32,
    /// Depth of the lip at the wall, metres.
    lip: f32,
    /// Farthest the site reaches from its centre, metres.
    pub reach: f32,
    /// Second and third harmonic of the wall: axis and amplitude.
    lobes: [(Vec2, f32); 2],
    seed: u32,
}

/// What a site does to one column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cut {
    /// Nothing.
    None,
    /// Inside the wall: the column ends at `top` (the rubble's surface);
    /// rubble fills it down to `floor`.
    Pit {
        /// New surface height, metres.
        top: f32,
        /// Bottom of the rubble, metres.
        floor: f32,
    },
    /// The slumped lip around the wall: the column ends at `top`.
    Lip {
        /// New surface height, metres.
        top: f32,
    },
}

impl Site {
    /// The site of cell `(cx, cz)`, if it has one.
    pub fn for_cell(
        fields: &Fields,
        cfg: &CollapseConfig,
        seed: u32,
        cx: i32,
        cz: i32,
    ) -> Option<Site> {
        let h0 = hash2(seed ^ COLLAPSE_SALT, cx, cz);
        if (h0 as u64) >= cfg.threshold() {
            return None;
        }
        let mut h = h0;
        let mut rnd = || {
            h = next(h);
            unit(h)
        };
        let centre = Vec2::new(
            (cx as f32 + 0.2 + 0.6 * rnd()) * COLLAPSE_CELL,
            (cz as f32 + 0.2 + 0.6 * rnd()) * COLLAPSE_CELL,
        );
        let lerp = |a: u32, b: u32, t: f32| (a as f32 + (b as f32 - a as f32) * t) / 100.0;
        let mut radius = lerp(cfg.radius_min_cm, cfg.radius_max_cm, rnd());
        let mut depth = lerp(cfg.depth_min_cm, cfg.depth_max_cm, rnd());
        // A shaft: narrow and deep, with a low pile of rubble.
        let hs = next(h0 ^ SHAFT_SALT);
        let shaft = (hs % 1000) < cfg.shaft_permille;
        if shaft {
            let hr = next(hs);
            radius = lerp(cfg.shaft_radius_min_cm, cfg.shaft_radius_max_cm, unit(hr));
            depth = lerp(
                cfg.shaft_depth_min_cm,
                cfg.shaft_depth_max_cm,
                unit(next(hr)),
            );
        }
        let apex_off = Vec2::new(rnd() - 0.5, rnd() - 0.5) * (0.5 * radius);
        let mut lobe = || {
            let a = rnd() * std::f32::consts::TAU;
            let axis = Vec2::new(crate::math::cos(a), crate::math::sin(a));
            (axis, LOBE * (2.0 * rnd() - 1.0))
        };
        let lobes = [lobe(), lobe()];
        if fields.cave_region(centre.x, centre.y) <= 0.0 {
            return None;
        }
        let y = fields.height(centre.x, centre.y);
        let mut lo = y;
        let mut hi = y;
        for (dx, dz) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let s = fields.height(centre.x + dx * radius, centre.y + dz * radius);
            lo = lo.min(s);
            hi = hi.max(s);
        }
        // Not on cliffs (a pit there is a notch, not a sinkhole), not in
        // beaches, and the floor stays above the bottom of the cave band.
        if hi - lo > 0.6 * radius
            || lo < fields.sea_level + 2.0
            || y - depth < fields.cave.floor + 2.0
        {
            return None;
        }
        Some(Site {
            cell: (cx, cz),
            centre,
            radius,
            floor: lo - depth,
            apex: centre + apex_off,
            cone: if shaft {
                (depth * cfg.cone_permille as f32 / 1000.0).min(radius * 0.8)
            } else {
                depth * cfg.cone_permille as f32 / 1000.0
            },
            slope: cfg.cone_slope_permille as f32 / 1000.0,
            lip: (0.1 * depth).min(1.0),
            reach: cfg.reach(),
            lobes,
            seed: next(h0 ^ RUBBLE_SALT),
        })
    }

    /// What the site does to the column at `(x, z)` (metres) whose
    /// surface would be `h`.
    pub fn cut(&self, x: f32, z: f32, h: f32) -> Cut {
        let p = Vec2::new(x, z);
        let d = p - self.centre;
        let rho2 = d.length_squared();
        if rho2 >= self.reach * self.reach {
            return Cut::None;
        }
        let rho = rho2.sqrt();
        let dir = if rho > 1e-6 { d / rho } else { Vec2::X };
        let c2 = dir.dot(self.lobes[0].0);
        let c3 = dir.dot(self.lobes[1].0);
        let shape = 1.0
            + self.lobes[0].1 * (2.0 * c2 * c2 - 1.0)
            + self.lobes[1].1 * (4.0 * c3 * c3 * c3 - 3.0 * c3);
        let wobble = WALL_WOBBLE * (2.0 * value2(self.seed, x * 0.9, z * 0.9) - 1.0)
            + WALL_FINE * (2.0 * value2(!self.seed, x * 5.0, z * 5.0) - 1.0);
        let wall = self.radius * shape + wobble;
        if rho < wall {
            let cone = self.cone - (p - self.apex).length() * self.slope;
            let top = (self.floor + cone.max(MIN_RUBBLE)).min(h);
            if top <= self.floor {
                return Cut::None;
            }
            return Cut::Pit {
                top,
                floor: self.floor,
            };
        }
        let rim = RIM * self.radius;
        if rho < wall + rim {
            let t = 1.0 - (rho - wall) / rim;
            return Cut::Lip {
                top: h - self.lip * t * t,
            };
        }
        Cut::None
    }

    /// Whether a trunk or prop based at `(x, z)` with footprint radius
    /// `r` (metres) would stand in or at the edge of the pit.
    pub fn blocks(&self, x: f32, z: f32, r: f32) -> bool {
        (Vec2::new(x, z) - self.centre).length_squared() < (self.reach + r) * (self.reach + r)
    }

    /// Rubble material at world point `p` (metres): the loose rubble
    /// with `stone` per mille of blocks, hashed per `BLOCK` cell so every
    /// level sees the same blocks.
    pub fn rubble(&self, p: glam::Vec3, stone: u32, m: PitMaterials) -> u8 {
        let c = (p / BLOCK + 0.37).floor().as_ivec3();
        if hash3(self.seed, c.x, c.y, c.z) % 1000 < stone {
            m.blocks
        } else {
            m.rubble
        }
    }
}

/// The sites whose reach meets the `xz` box `[lo, hi]` (metres),
/// cell order (z, then x).
pub fn sites_in_box(
    fields: &Fields,
    cfg: &CollapseConfig,
    seed: u32,
    lo: Vec2,
    hi: Vec2,
    out: &mut Vec<Site>,
) {
    out.clear();
    if cfg.per_km2 == 0 {
        return;
    }
    let reach = cfg.reach();
    let c0 = ((lo - reach) / COLLAPSE_CELL).floor().as_ivec2();
    let c1 = ((hi + reach) / COLLAPSE_CELL).floor().as_ivec2();
    for cz in c0.y..=c1.y {
        for cx in c0.x..=c1.x {
            if let Some(s) = Site::for_cell(fields, cfg, seed, cx, cz) {
                let q = s.centre.clamp(lo, hi);
                if (q - s.centre).length_squared() < s.reach * s.reach {
                    out.push(s);
                }
            }
        }
    }
}

/// [`column()`]'s surface at one point, without collecting the sites
/// (no allocation; for cameras and walking).
pub fn surface_at(fields: &Fields, cfg: &CollapseConfig, seed: u32, x: f32, z: f32, h: f32) -> f32 {
    if cfg.per_km2 == 0 {
        return h;
    }
    let reach = cfg.reach();
    let c0 = ((Vec2::new(x, z) - reach) / COLLAPSE_CELL)
        .floor()
        .as_ivec2();
    let c1 = ((Vec2::new(x, z) + reach) / COLLAPSE_CELL)
        .floor()
        .as_ivec2();
    let mut top = h;
    for cz in c0.y..=c1.y {
        for cx in c0.x..=c1.x {
            if let Some(s) = Site::for_cell(fields, cfg, seed, cx, cz) {
                top = top.min(column(std::slice::from_ref(&s), x, z, h).0);
            }
        }
    }
    top
}

/// The lowest surface the sites give the column at `(x, z)` with natural
/// surface `h`, and, inside a pit, the rubble floor and the index of the
/// site (the one with the lowest surface; ties to the first).
pub fn column(sites: &[Site], x: f32, z: f32, h: f32) -> (f32, Option<(f32, usize)>) {
    let mut top = h;
    let mut pit = None;
    for (i, s) in sites.iter().enumerate() {
        match s.cut(x, z, h) {
            Cut::None => {}
            Cut::Lip { top: t } => top = top.min(t),
            Cut::Pit { top: t, floor: f } => {
                if t < top || pit.is_none() {
                    top = top.min(t);
                    pit = Some((f, i));
                }
            }
        }
    }
    (top, pit)
}

/// The pits of one chunk, reused between chunks.
#[derive(Debug, Default)]
pub struct PitGrid {
    /// Sites near the chunk (cell order).
    pub sites: Vec<Site>,
    /// Per chunk column (`x + z * 64`): bottom of the rubble and the
    /// site, or `None`.
    floors: Vec<Option<(f32, usize)>>,
    stone: u32,
}

impl PitGrid {
    /// Forget the last chunk's sites (a pipeline without the stage).
    pub fn clear(&mut self) {
        self.sites.clear();
        self.floors.clear();
    }

    /// Collect the sites near the chunk whose columns start at global
    /// voxel `base` (x, z) at voxel size `vs`, padded by `pad` metres
    /// (trees and props reach in from outside). Returns the lowest floor
    /// among them, or `None` without sites.
    pub fn find(
        &mut self,
        fields: &Fields,
        cfg: &CollapseConfig,
        seed: u32,
        base: glam::IVec2,
        vs: f32,
        pad: f32,
    ) -> Option<f32> {
        self.stone = cfg.stone_permille;
        let lo = base.as_vec2() * vs - pad;
        let hi = (base + 64).as_vec2() * vs + pad;
        sites_in_box(fields, cfg, seed, lo, hi, &mut self.sites);
        self.sites.iter().map(|s| s.floor).reduce(f32::min)
    }

    /// Lower the columns of `cols` (chunk plus margin) into the pits:
    /// pit columns get a rubble surface and no grass, lip columns keep
    /// their strata.
    pub fn apply(&mut self, cols: &mut ColumnGrid, vs: f32, m: PitMaterials) {
        self.floors.clear();
        if self.sites.is_empty() {
            return;
        }
        self.floors.resize(64 * 64, None);
        for lz in 0..SIDE {
            for lx in 0..SIDE {
                let v = cols.origin + glam::IVec2::new(lx, lz);
                let (x, z) = ((v.x as f32 + 0.5) * vs, (v.y as f32 + 0.5) * vs);
                let c = &mut cols.cols[(lz * SIDE + lx) as usize];
                let (top, pit) = column(&self.sites, x, z, c.h);
                c.h = top;
                if let Some(f) = pit {
                    c.strata = Strata::layered(m.rubble, m.rubble, 0.0);
                    c.grass = 0.0;
                    let (cx, cz) = (lx - MARGIN, lz - MARGIN);
                    if (0..64).contains(&cx) && (0..64).contains(&cz) {
                        self.floors[(cx + cz * 64) as usize] = Some(f);
                    }
                }
            }
        }
    }

    /// Fill the pits' rubble into the chunk at `base` (after the terrain;
    /// rubble also plugs caves that run under the floor).
    pub fn paint(
        &self,
        cols: &ColumnGrid,
        base: IVec3,
        vs: f32,
        m: PitMaterials,
        out: &mut ChunkBuilder,
    ) {
        if self.floors.is_empty() {
            return;
        }
        for lz in 0..64 {
            for lx in 0..64 {
                let Some((floor, i)) = self.floors[(lx + lz * 64) as usize] else {
                    continue;
                };
                let top = top_voxel(cols.at(lx, lz).h, vs);
                let bottom = (floor / vs).floor() as i32;
                let site = &self.sites[i];
                for gy in bottom.max(base.y)..=top.min(base.y + 63) {
                    let p = (IVec3::new(base.x + lx, gy, base.z + lz).as_vec3() + 0.5) * vs;
                    let r = site.rubble(p, self.stone, m);
                    out.set(lx as u32, (gy - base.y) as u32, lz as u32, r);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "collapse_tests.rs"]
mod tests;
