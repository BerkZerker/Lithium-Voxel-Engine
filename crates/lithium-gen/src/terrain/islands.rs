//! Floating islands high above the terrain (`docs/systems/generation.md` §3,
//! `generation-math.md` §3b): at most one per large
//! cell, a lump of rock high over the ground with a meadow on top, a
//! hanging underside of layered rock, grass, flowers and trees of their
//! own species list.

use glam::{IVec3, Vec2, Vec3};
use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use super::Terrain;
use super::field::feature_seed;
use super::flora::top_voxel;
use super::raster::Raster;
use super::trees::{TREE_MAX_HEIGHT, TREE_REACH, Tree};
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, hash3, next, unit, value2};
use crate::registry::GenError;

/// Placement salt of the islands.
pub(crate) const ISLAND_SALT: u32 = 0xD1B5_4A33;
/// Placement salt of the islands' trees.
pub(crate) const ISLAND_TREE_SALT: u32 = 0x94D0_49BB;
/// Generator feature number of the islands' noises.
const FEATURE: u32 = 128;

/// Parameters of the `islands` stage. Lengths in centimetres or metres,
/// shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IslandsConfig {
    /// Side of the square that holds at most one island, metres.
    pub cell_m: u32,
    /// Chance a cell holds one, per mille.
    pub chance_permille: u32,
    /// Lowest top of an island over the sea, centimetres.
    pub altitude_min_cm: u32,
    /// Highest.
    pub altitude_max_cm: u32,
    /// Least clear air between an island's underside and the ground
    /// under its centre, centimetres (an island over a mountain is not
    /// placed).
    pub clearance_cm: u32,
    /// Smallest radius.
    pub radius_min_cm: u32,
    /// Largest.
    pub radius_max_cm: u32,
    /// Depth of the hanging underside at the centre, per mille of the
    /// radius.
    pub depth_permille: u32,
    /// No island within this distance of the origin, metres.
    pub spawn_clear_m: u32,
    /// The top voxel.
    pub surface: String,
    /// The soil under it, a metre deep.
    pub soil: String,
    /// The rock (empty: the strata's bands).
    pub rock: String,
    /// Grass blade materials, base to tip.
    pub blades: Vec<String>,
    /// Share of the top's columns with a blade, per mille.
    pub blade_permille: u32,
    /// Flower head materials.
    pub flowers: Vec<String>,
    /// Share of the top's columns with a flower, per mille.
    pub flower_permille: u32,
    /// Tree species names (of the `trees` stage) that grow on islands.
    pub species: Vec<String>,
    /// Side of the islands' tree cells, centimetres.
    pub tree_cell_cm: u32,
    /// Chance a tree cell on an island holds a tree, per mille.
    pub tree_permille: u32,
}

impl Default for IslandsConfig {
    fn default() -> Self {
        Self {
            cell_m: 320,
            chance_permille: 300,
            altitude_min_cm: 13_000,
            altitude_max_cm: 22_000,
            clearance_cm: 5000,
            radius_min_cm: 1400,
            radius_max_cm: 3800,
            depth_permille: 900,
            spawn_clear_m: 200,
            surface: "grass".into(),
            soil: "dirt".into(),
            rock: String::new(),
            blades: ["grass_blade_dark", "grass_blade", "grass_blade_light"]
                .map(String::from)
                .to_vec(),
            blade_permille: 650,
            flowers: [
                "flower_pink",
                "flower_white",
                "flower_violet",
                "flower_blue",
            ]
            .map(String::from)
            .to_vec(),
            flower_permille: 40,
            species: ["pompom", "birch", "blossom"].map(String::from).to_vec(),
            tree_cell_cm: 800,
            tree_permille: 420,
        }
    }
}

/// The islands' parameters resolved against the materials.
#[derive(Debug, Clone, PartialEq)]
pub struct IslandSet {
    cell: f32,
    chance: f32,
    altitude: (f32, f32),
    clearance: f32,
    radius: (f32, f32),
    depth: f32,
    spawn_clear: f32,
    surface: u8,
    soil: u8,
    rock: u8,
    blades: Vec<u8>,
    blade_p: f32,
    flowers: Vec<u8>,
    flower_p: f32,
    species: Vec<String>,
    tree_cell: f32,
    tree_p: f32,
}

/// One island.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Island {
    c: Vec2,
    top: f32,
    radius: f32,
    depth: f32,
    seed: u32,
}

impl Island {
    /// The middle of its top, metres.
    pub(crate) fn top_centre(&self) -> Vec3 {
        Vec3::new(self.c.x, self.top, self.c.y)
    }
}

impl IslandSet {
    /// `config` resolved in `materials`.
    pub fn new(config: &IslandsConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let id = |m: &str| -> Result<u8, GenError> {
            if m.is_empty() {
                return Ok(0);
            }
            materials.id_of(m).ok_or_else(|| GenError::UnknownMaterial {
                stage: "islands".into(),
                material: m.to_owned(),
            })
        };
        if config.cell_m < 50 || config.tree_cell_cm < 100 {
            return Err(GenError::Invalid {
                stage: "islands".into(),
                reason: "cell_m at least 50 and tree_cell_cm at least 100".into(),
            });
        }
        let cm = |v: u32| v as f32 / 100.0;
        Ok(Self {
            cell: config.cell_m as f32,
            chance: config.chance_permille as f32 / 1000.0,
            altitude: (
                cm(config.altitude_min_cm),
                cm(config.altitude_max_cm.max(config.altitude_min_cm)),
            ),
            clearance: cm(config.clearance_cm),
            radius: (
                cm(config.radius_min_cm.max(100)),
                cm(config.radius_max_cm.max(config.radius_min_cm.max(100))),
            ),
            depth: config.depth_permille as f32 / 1000.0,
            spawn_clear: config.spawn_clear_m as f32,
            surface: id(&config.surface)?,
            soil: id(&config.soil)?,
            rock: id(&config.rock)?,
            blades: config
                .blades
                .iter()
                .map(|m| id(m))
                .collect::<Result<_, _>>()?,
            blade_p: config.blade_permille as f32 / 1000.0,
            flowers: config
                .flowers
                .iter()
                .map(|m| id(m))
                .collect::<Result<_, _>>()?,
            flower_p: config.flower_permille as f32 / 1000.0,
            species: config.species.clone(),
            tree_cell: cm(config.tree_cell_cm),
            tree_p: config.tree_permille as f32 / 1000.0,
        })
    }

    /// The materials the islands write (not the trees': the `trees`
    /// stage's).
    pub fn material_ids(&self) -> Vec<u8> {
        let mut v: Vec<u8> = [self.surface, self.soil, self.rock]
            .into_iter()
            .chain(self.blades.iter().copied())
            .chain(self.flowers.iter().copied())
            .filter(|&m| m != 0)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Lowest an island's underside reaches and highest anything on it
    /// stands, metres over the sea.
    fn band(&self) -> (f32, f32) {
        (
            self.altitude.0 - self.depth * self.radius.1 * 1.4 - 2.0,
            self.altitude.1 + 2.0 + TREE_MAX_HEIGHT,
        )
    }

    /// The island of cell `(cx, cz)`, if any.
    fn island(&self, t: &Terrain, cx: i32, cz: i32) -> Option<Island> {
        let h = hash2(t.seed ^ ISLAND_SALT, cx, cz);
        if unit(h) >= self.chance {
            return None;
        }
        let mut r = h;
        let mut rnd = || {
            r = next(r);
            unit(r)
        };
        let radius = self.radius.0 + (self.radius.1 - self.radius.0) * rnd();
        let margin = radius + TREE_REACH;
        let span = (self.cell - 2.0 * margin).max(0.0);
        let c = Vec2::new(
            cx as f32 * self.cell + margin + span * rnd(),
            cz as f32 * self.cell + margin + span * rnd(),
        );
        if c.length() < self.spawn_clear {
            return None;
        }
        let sea = t.fields.sea_level;
        let top = sea + self.altitude.0 + (self.altitude.1 - self.altitude.0) * rnd();
        let depth = self.depth * radius;
        if t.fields.height(c.x, c.y) + self.clearance > top - depth * 1.4 {
            return None;
        }
        Some(Island {
            c,
            top,
            radius,
            depth,
            seed: next(r),
        })
    }

    /// Every island whose bounds (with its trees) meet `lo..hi` metres.
    pub(crate) fn islands_in_box(&self, t: &Terrain, lo: Vec3, hi: Vec3, out: &mut Vec<Island>) {
        out.clear();
        let sea = t.fields.sea_level;
        let (b0, b1) = self.band();
        if hi.y < sea + b0 || lo.y > sea + b1 {
            return;
        }
        let pad = self.radius.1 * 1.2 + TREE_REACH;
        let c0 = ((lo.x - pad) / self.cell).floor() as i32;
        let c1 = ((hi.x + pad) / self.cell).floor() as i32;
        let d0 = ((lo.z - pad) / self.cell).floor() as i32;
        let d1 = ((hi.z + pad) / self.cell).floor() as i32;
        for cz in d0..=d1 {
            for cx in c0..=c1 {
                if let Some(i) = self.island(t, cx, cz) {
                    let r = i.radius * 1.2 + TREE_REACH;
                    let a = Vec3::new(i.c.x - r, i.top - i.depth * 1.4 - 2.0, i.c.y - r);
                    let b = Vec3::new(i.c.x + r, i.top + 2.0 + TREE_MAX_HEIGHT, i.c.y + r);
                    if a.cmple(hi).all() && b.cmpge(lo).all() {
                        out.push(i);
                    }
                }
            }
        }
    }

    /// The island's top surface at `(x, z)` and how far in from its edge
    /// the point is (`None` outside the outline): `(height, q)` with `q`
    /// 0 at the centre and 1 at the edge.
    #[inline]
    fn top_at(&self, i: &Island, noise: u32, x: f32, z: f32) -> Option<(f32, f32)> {
        let rel = Vec2::new(x - i.c.x, z - i.c.y);
        let d = rel.length();
        if d > i.radius * 1.2 {
            return None;
        }
        // The outline wanders with the direction from the centre.
        let dir = if d > 1e-3 { rel / d } else { Vec2::X };
        let edge = i.radius * (0.8 + 0.4 * value2(noise ^ i.seed, 1.7 * dir.x + 7.0, 1.7 * dir.y));
        let q = d / edge;
        if q >= 1.0 {
            return None;
        }
        let bump = 1.6 * (value2(noise, x / 9.0, z / 9.0) - 0.5);
        Some((i.top + bump - 2.5 * q * q, q))
    }

    /// Rasterise `islands` into the box at `base` (level `lod`, voxel
    /// size `vs`): rock, soil and the top, then blades and flowers (level
    /// 0 and 1), then trees.
    #[allow(clippy::too_many_arguments)] // reason: one call site, the box's whole context
    pub(crate) fn fill(
        &self,
        t: &Terrain,
        islands: &[Island],
        base: IVec3,
        lod: u8,
        vs: f32,
        out: &mut ChunkBuilder,
    ) {
        let noise = feature_seed(t.world_seed, FEATURE).wrapping_add(FEATURE);
        for i in islands {
            let r = i.radius * 1.2;
            let v0 = ((Vec2::new(i.c.x - r, i.c.y - r) / vs).floor().as_ivec2()
                - glam::IVec2::new(base.x, base.z))
            .max(glam::IVec2::ZERO);
            let v1 = ((Vec2::new(i.c.x + r, i.c.y + r) / vs).floor().as_ivec2()
                - glam::IVec2::new(base.x, base.z))
            .min(glam::IVec2::splat(63));
            for lz in v0.y..=v1.y {
                for lx in v0.x..=v1.x {
                    let (x, z) = (
                        ((base.x + lx) as f32 + 0.5) * vs,
                        ((base.z + lz) as f32 + 0.5) * vs,
                    );
                    let Some((top, q)) = self.top_at(i, noise, x, z) else {
                        continue;
                    };
                    // The hanging underside: deepest at the centre, ragged.
                    let e = 1.0 - q;
                    let hang = i.depth
                        * e
                        * e.sqrt()
                        * (0.6 + 0.8 * value2(noise ^ 0x2C1B, x / 4.5, z / 4.5));
                    let bottom = top - 1.0 - hang;
                    let ytop = top_voxel(top, vs);
                    let y0 = ((bottom / vs).floor() as i32 - base.y).max(0);
                    let y1 = (ytop - base.y).min(63);
                    let mut warp = None;
                    for ly in y0..=y1 {
                        let gy = base.y + ly;
                        let wy = (gy as f32 + 0.5) * vs;
                        let m = if gy == ytop {
                            self.surface
                        } else if wy > top - 1.0 {
                            self.soil
                        } else if self.rock != 0 {
                            self.rock
                        } else {
                            let w = *warp.get_or_insert_with(|| t.strata.warp_at(&t.fields, x, z));
                            t.strata.band(wy, w)
                        };
                        out.set(lx as u32, ly as u32, lz as u32, m);
                    }
                    // Grass and flowers at the two finest levels.
                    if lod > 1 || q > 0.97 {
                        continue;
                    }
                    let gx = base.x + lx;
                    let gz = base.z + lz;
                    let hh = hash3(noise ^ ISLAND_SALT, gx, gz, lod as i32);
                    let u = unit(hh);
                    let (m, len) = if u < self.flower_p && !self.flowers.is_empty() {
                        let k = (next(hh) % self.flowers.len() as u32) as usize;
                        (self.flowers[k], 0)
                    } else if u < self.flower_p + self.blade_p && !self.blades.is_empty() {
                        (0, 3 + (next(hh) % 6) as i32)
                    } else {
                        continue;
                    };
                    let scale = 1 << lod;
                    if m != 0 {
                        // A flower: a short stalk and a head.
                        let stalk = self.blades.first().copied().unwrap_or(m);
                        let h = (5 / scale).max(1);
                        for k in 1..=h + 1 {
                            let ly = ytop + k - base.y;
                            if (0..64).contains(&ly) {
                                let mm = if k <= h { stalk } else { m };
                                out.set_if_air(IVec3::new(lx, ly, lz), mm);
                            }
                        }
                        continue;
                    }
                    let len = (len / scale).max(1);
                    for k in 1..=len {
                        let ly = ytop + k - base.y;
                        if !(0..64).contains(&ly) {
                            continue;
                        }
                        let ramp = (k * self.blades.len() as i32 - 1) / len;
                        let mm = self.blades[(ramp as usize).min(self.blades.len() - 1)];
                        out.set_if_air(IVec3::new(lx, ly, lz), mm);
                    }
                }
            }
            self.trees(t, i, noise, base, lod, vs, out);
        }
    }

    /// The island's trees that reach into the box.
    #[allow(clippy::too_many_arguments)] // reason: one call site, the box's whole context
    fn trees(
        &self,
        t: &Terrain,
        i: &Island,
        noise: u32,
        base: IVec3,
        lod: u8,
        vs: f32,
        out: &mut ChunkBuilder,
    ) {
        let Some(set) = t.trees.as_deref() else {
            return;
        };
        if self.species.is_empty() {
            return;
        }
        let lo = base.as_vec3() * vs;
        let hi = lo + 64.0 * vs;
        if hi.y < i.top - 3.0 || lo.y > i.top + 2.0 + TREE_MAX_HEIGHT {
            return;
        }
        let cell = self.tree_cell;
        let r = i.radius * 1.2;
        let c0 = ((i.c.x - r).max(lo.x - TREE_REACH) / cell).floor() as i32;
        let c1 = ((i.c.x + r).min(hi.x + TREE_REACH) / cell).floor() as i32;
        let d0 = ((i.c.y - r).max(lo.z - TREE_REACH) / cell).floor() as i32;
        let d1 = ((i.c.y + r).min(hi.z + TREE_REACH) / cell).floor() as i32;
        let mut rs = Raster {
            out,
            base,
            vs,
            seed: t.seed,
        };
        for cz in d0..=d1 {
            for cx in c0..=c1 {
                let h = hash3(i.seed ^ ISLAND_TREE_SALT, cx, cz, 0);
                if unit(h) >= self.tree_p {
                    continue;
                }
                let p = Vec2::new(
                    (cx as f32 + 0.15 + 0.7 * unit(next(h))) * cell,
                    (cz as f32 + 0.15 + 0.7 * unit(next(next(h)))) * cell,
                );
                let Some((y, q)) = self.top_at(i, noise, p.x, p.y) else {
                    continue;
                };
                if q > 0.7 {
                    continue;
                }
                let name = &self.species[(next(h ^ 0x7F4A) % self.species.len() as u32) as usize];
                let Some(sp) = set.species.iter().position(|s| &s.name == name) else {
                    continue;
                };
                let tree = Tree::grow_species(
                    set,
                    sp,
                    Vec3::new(p.x, y, p.y),
                    next(h ^ 0x1234_5679),
                    (cx, cz),
                    false,
                );
                tree.rasterize(&mut rs, lod, set);
            }
        }
    }
}
