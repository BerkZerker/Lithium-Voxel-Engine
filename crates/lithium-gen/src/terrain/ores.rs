//! Ore veins (generation.md §7, generation-math §8): thin sheets of ore
//! where a vein noise crosses zero, in patches, only in the rock that
//! lines a cave (the **shell**: where the cave value lies just above its
//! carve threshold). Ore deep inside solid rock would be invisible and
//! would turn uniform rock into mixed bricks, so a vein shows where a
//! cave wall cuts it and nowhere else.

use glam::IVec3;
use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use super::caves;
use super::field::{feature_seed, smoothstep};
use super::flora::top_voxel;
use super::stages::Scratch;
use crate::builder::ChunkBuilder;
use crate::math::noise::gradient3;
use crate::registry::GenError;

/// First generator feature number of the ores' noise seeds (two per ore).
const FEATURE_BASE: u32 = 80;
/// Most ores an `ores` stage lists.
pub const MAX_ORES: usize = 8;

/// One ore (`[[stage.ore]]` of the `ores` stage). Lengths in centimetres,
/// shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OreConfig {
    /// The ore's material (required: no default names one).
    pub material: String,
    /// Shallowest the ore lies below the surface, centimetres.
    pub depth_min_cm: u32,
    /// Deepest, centimetres.
    pub depth_max_cm: u32,
    /// Wavelength of the vein noise (the spacing of the sheets),
    /// centimetres.
    pub wavelength_cm: u32,
    /// Half thickness of a sheet in the vein noise's units, per mille
    /// (about 40: sheets a few voxels thick at a 7 m wavelength).
    pub width_permille: u32,
    /// Wavelength of the patches a sheet shows in, centimetres.
    pub patch_wavelength_cm: u32,
    /// Share of the sheets that show, per mille.
    pub patch_permille: u32,
}

impl Default for OreConfig {
    fn default() -> Self {
        Self {
            material: String::new(),
            depth_min_cm: 600,
            depth_max_cm: 7000,
            wavelength_cm: 700,
            width_permille: 45,
            patch_wavelength_cm: 1400,
            patch_permille: 350,
        }
    }
}

/// Parameters of the `ores` stage.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OresConfig {
    /// How far past its carve threshold a cave value counts as the
    /// cave's lining, per mille of the threshold (500: the rock up to a
    /// few voxels behind a tunnel wall, more in caverns).
    pub shell_permille: u32,
    /// The rock an ore may replace.
    pub hosts: Vec<String>,
    /// The ores, the first that matches a voxel wins.
    #[serde(rename = "ore")]
    pub ores: Vec<OreConfig>,
}

impl Default for OresConfig {
    fn default() -> Self {
        Self {
            shell_permille: 300,
            hosts: vec!["stone".into(), "limestone".into()],
            ores: Vec::new(),
        }
    }
}

impl OresConfig {}

/// One ore resolved for a seed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ore {
    /// The ore's material.
    pub material: u8,
    depth_min: f32,
    depth_max: f32,
    inv_wavelength: f32,
    width: f32,
    inv_patch: f32,
    patch_lo: f32,
}

impl Ore {
    /// Whether the voxel at `(x, y, z)` metres, `depth` below the
    /// surface, is this ore (the caller has checked the host rock and the
    /// shell).
    #[inline]
    fn at(&self, seeds: [u32; 2], x: f32, y: f32, z: f32, depth: f32) -> bool {
        if depth < self.depth_min || depth > self.depth_max {
            return false;
        }
        let k = self.inv_wavelength;
        let n = gradient3(seeds[0], x * k, y * k, z * k);
        if n.abs() >= self.width {
            return false;
        }
        let q = self.inv_patch;
        smoothstep(
            self.patch_lo,
            self.patch_lo + 0.1,
            gradient3(seeds[1], x * q, y * q, z * q),
        ) > 0.5
    }
}

/// The `ores` stage's parameters resolved for a pack and a seed.
#[derive(Debug, Clone, PartialEq)]
pub struct OreSet {
    /// The ores in order.
    pub ores: Vec<Ore>,
    /// The shell: a cave value below `1 + shell` (in units of the carve
    /// threshold) is the cave's lining.
    pub shell: f32,
    /// The rock an ore replaces (a table by material id).
    hosts: [bool; 256],
}

impl OreSet {
    /// `config` resolved in `materials`.
    pub fn new(config: &OresConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        if config.ores.len() > MAX_ORES {
            return Err(GenError::Invalid {
                stage: "ores".into(),
                reason: format!("at most {MAX_ORES} ores"),
            });
        }
        let id = |m: &str| {
            materials.id_of(m).ok_or_else(|| GenError::UnknownMaterial {
                stage: "ores".into(),
                material: m.to_owned(),
            })
        };
        let mut hosts = [false; 256];
        for h in &config.hosts {
            hosts[id(h)? as usize] = true;
        }
        let ores = config
            .ores
            .iter()
            .map(|o| {
                Ok(Ore {
                    material: id(&o.material)?,
                    depth_min: o.depth_min_cm as f32 / 100.0,
                    depth_max: o.depth_max_cm as f32 / 100.0,
                    inv_wavelength: 100.0 / o.wavelength_cm.max(10) as f32,
                    width: o.width_permille as f32 / 1000.0,
                    inv_patch: 100.0 / o.patch_wavelength_cm.max(10) as f32,
                    patch_lo: 0.35 - 0.7 * (o.patch_permille.min(1000) as f32 / 1000.0),
                })
            })
            .collect::<Result<Vec<_>, GenError>>()?;
        Ok(Self {
            ores,
            shell: config.shell_permille as f32 / 1000.0,
            hosts,
        })
    }

    /// The noise seeds of ore `i` for world seed `seed`.
    fn seeds(seed: u64, i: usize) -> [u32; 2] {
        let s = |k: u32| {
            let f = FEATURE_BASE + 2 * i as u32 + k;
            feature_seed(seed, f).wrapping_add(f)
        };
        [s(0), s(1)]
    }

    /// Whether the cave grid of a box (its least values, as the `caves`
    /// stage summarised them) reaches the shell anywhere, so the box
    /// must be filled for its ores.
    pub(crate) fn box_has_shell(&self, s: &Scratch, threshold: f32) -> bool {
        !self.ores.is_empty()
            && (s.deep_min < 1.0 + self.shell
                || s.surface_min < threshold * s.surface_region_max * (1.0 + self.shell))
    }
}

/// What [`paint`] reads besides the scratch.
pub(crate) struct OreCx<'a> {
    pub(crate) set: &'a OreSet,
    pub(crate) cp: &'a super::field::CaveParams,
    pub(crate) deep_from: f32,
    pub(crate) surface_depth: f32,
    pub(crate) base: IVec3,
    pub(crate) vs: f32,
    pub(crate) world_seed: u64,
}

/// Replace host rock in the shell of the box's caves by the ores whose
/// veins pass through it.
pub(crate) fn paint(t: &OreCx<'_>, s: &Scratch, out: &mut ChunkBuilder) {
    let (base, vs, set, cp) = (t.base, t.vs, t.set, t.cp);
    let shell = 1.0 + set.shell;
    // The cell ranges are built (`CaveGrid::build_ranges`) for the fields
    // the box sampled.
    let deep = s.deep_min < shell;
    let mut seeds = [[0; 2]; MAX_ORES];
    for (i, o) in seeds.iter_mut().zip(0..set.ores.len()) {
        *i = OreSet::seeds(t.world_seed, o);
    }
    let surface = s.surface_min < cp.threshold * s.surface_region_max * shell;
    let surface_lim = cp.threshold * s.surface_region_max * shell;
    // Whole grid cells first: a cell whose values cannot reach the shell
    // holds no lining.
    let off = s.caves.offset();
    let cells = (off + 63).div_euclid(IVec3::splat(caves::GRID)) + 1;
    for cz in 0..cells.z {
        for cy in 0..cells.y {
            for cx in 0..cells.x {
                let v0 = (IVec3::new(cx, cy, cz) * caves::GRID - off).max(IVec3::ZERO);
                let v1 = ((IVec3::new(cx, cy, cz) + 1) * caves::GRID - off).min(IVec3::splat(64));
                let deep_cell = deep && {
                    let r = s.caves.deep_cell_range(v0.x, v0.y, v0.z);
                    r[0] < shell && r[1] >= 1.0
                };
                let surface_cell = surface && s.caves.cell_range(v0.x, v0.y, v0.z)[0] < surface_lim;
                if !deep_cell && !surface_cell {
                    continue;
                }
                for lz in v0.z..v1.z {
                    for lx in v0.x..v1.x {
                        let col = s.cols.at(lx, lz);
                        let top = top_voxel(col.h, vs) - base.y;
                        if top < v0.y {
                            continue;
                        }
                        let region = if surface_cell {
                            s.caves.region(lx, lz)
                        } else {
                            0.0
                        };
                        let cc = if region > 0.0 {
                            s.cave_cols[(lz * 64 + lx) as usize]
                        } else {
                            caves::CaveColumn {
                                roof: cp.roof,
                                fade_top: cp.fade,
                                cap: f32::NEG_INFINITY,
                            }
                        };
                        let (x, z) = (
                            ((base.x + lx) as f32 + 0.5) * vs,
                            ((base.z + lz) as f32 + 0.5) * vs,
                        );
                        for ly in v0.y..v1.y.min(top + 1) {
                            let m = out.get(lx as u32, ly as u32, lz as u32);
                            if !set.hosts[m as usize] {
                                continue;
                            }
                            let wy = ((base.y + ly) as f32 + 0.5) * vs;
                            let depth = col.h - wy;
                            let mut lining = false;
                            if deep_cell && depth > t.deep_from {
                                let v = s.caves.sample_deep(lx, ly, lz);
                                lining = (1.0..shell).contains(&v);
                            }
                            if !lining
                                && region > 0.0
                                && depth > cc.roof
                                && depth < t.surface_depth
                                && wy > cp.floor
                            {
                                let thr = cc.threshold(cp, wy, depth, t.surface_depth) * region;
                                if thr > 0.0 {
                                    let v = s.caves.sample(lx, ly, lz) / thr;
                                    lining = (1.0..shell).contains(&v);
                                }
                            }
                            if !lining {
                                continue;
                            }
                            if let Some(o) = set
                                .ores
                                .iter()
                                .zip(seeds)
                                .find(|(o, k)| o.at(*k, x, wy, z, depth))
                                .map(|(o, _)| o)
                            {
                                out.set(lx as u32, ly as u32, lz as u32, o.material);
                            }
                        }
                    }
                }
            }
        }
    }
}
