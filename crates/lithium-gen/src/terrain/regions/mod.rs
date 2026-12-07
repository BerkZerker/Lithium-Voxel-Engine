//! Landform regions (generation.md §3, generation-math.md §3c):
//! the hills of the relief as a layer of kinds
//! chosen per region. A Worley field on warped coordinates splits the
//! land into regions of about [`RegionsConfig::cell_m`]; each region
//! takes one landform (plains, rolling hills, downs, knolls, mesas,
//! foothills: content, `[[stage.regions.landform]]`) drawn from the
//! weights of the biome at its site, and the regions blend over a band
//! [`RegionsConfig::blend_m`] wide. Every landform is a fractal of its
//! own octaves on a shared two-level domain warp, so ridges bend and
//! knolls are not circles; a landform can also level the relief's frame
//! under it (`flatten_permille`: the plains), and a micro relief of a few
//! decimetres covers the ground that is not levelled.
//!
//! The biome at a site comes from the relief's frame (the relief without
//! this layer), so there is no cycle; the site's landform and level are
//! memoised per thread (a pure function of the seed and the site, so the
//! cache never changes a result).

mod shapes;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use super::biomes::BiomeTable;
use super::field::{feature_seed, smoothstep};
use super::landforms::{Landform, LandformConfig};
use crate::hash::{hash2, next};
use crate::math::noise::{Octaves, fbm2, gradient2, worley_point};

/// Generator feature number of the regions' noises.
const FEATURE: u32 = 30;
/// Most landform kinds a region table holds.
pub const MAX_LANDFORMS: usize = 16;

/// The region layer's parameters (`[stage.regions]` of the `biomes`
/// stage). Lengths in metres or centimetres, shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RegionsConfig {
    /// Size of a region's cell, metres.
    pub cell_m: u32,
    /// How far a region's site strays from its cell's centre, per mille
    /// of the cell.
    pub jitter_permille: u32,
    /// Width of the blend between two regions, metres.
    pub blend_m: u32,
    /// How far the warp moves a point before the regions are found
    /// (so their edges are not straight), centimetres.
    pub warp_cm: u32,
    /// Wavelength of that warp, metres.
    pub warp_wavelength_m: u32,
    /// Wavelength of the landforms' shared shape warp (each landform
    /// sets how far it moves, `warp_cm`; its second level runs at a
    /// quarter of this), metres.
    pub shape_warp_wavelength_m: u32,
    /// Height of the micro relief (hollow to crest), centimetres: no lawn
    /// is a plane at the voxel scale; levelled ground has none.
    pub micro_cm: u32,
    /// Wavelength of the micro relief, metres.
    pub micro_wavelength_m: u32,
    /// The landforms, by name (biomes weigh them in `landforms`). Empty:
    /// no layer (the relief's own `hills` swell).
    #[serde(rename = "landform")]
    pub landforms: Vec<LandformConfig>,
}

impl Default for RegionsConfig {
    fn default() -> Self {
        Self {
            cell_m: 700,
            jitter_permille: 900,
            blend_m: 150,
            warp_cm: 15_000,
            warp_wavelength_m: 900,
            shape_warp_wavelength_m: 260,
            micro_cm: 50,
            micro_wavelength_m: 6,
            landforms: Vec::new(),
        }
    }
}

/// A biome's landform weights by name (`landforms = { rolling = 40 }`).
pub type LandformWeights = BTreeMap<String, u32>;

/// What the relief hands the layer at a point.
#[derive(Debug, Clone, Copy)]
pub struct RegionInput {
    /// How much of the layer the point takes: 0 at and below the
    /// coastline, 1 inland.
    pub land: f32,
    /// The widened mountain mask (1 at the foot of a range): the
    /// foothills grow with it.
    pub foothill: f32,
}

/// What the layer gives the relief at a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerSample {
    /// Metres the landforms add.
    pub height: f32,
    /// How much the frame under the point is levelled (0 none, 1 flat at
    /// `level`): the continent's slope, terraces and valleys fade.
    pub flatten: f32,
    /// The ground the levelled frame goes to: the regions' sites'
    /// continent ground, blended like the landforms, metres.
    pub level: f32,
}

/// The landform weights at a point and the regions' level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionWeights {
    /// Weight of each landform (they sum to 1).
    pub forms: [f32; MAX_LANDFORMS],
    /// The sites' continent ground, blended like the landforms, metres.
    pub level: f32,
}

/// [`RegionsConfig`] resolved for one seed and one biome table.
#[derive(Debug, Clone)]
pub struct Regions {
    /// Cache namespace of this instance (see the module docs).
    id: u32,
    seed: u32,
    cell: f32,
    inv_cell: f32,
    jitter: f32,
    blend: f32,
    warp: f32,
    inv_warp: f32,
    inv_shape_warp: f32,
    micro: f32,
    inv_micro: f32,
    forms: Vec<Landform>,
    names: Vec<String>,
    /// Per biome: cumulative weights over `forms`, and their total.
    weights: Vec<(Vec<(u8, u32)>, u32)>,
}

impl PartialEq for Regions {
    /// Equal parameters (the cache namespace aside).
    fn eq(&self, o: &Self) -> bool {
        self.seed == o.seed
            && self.cell == o.cell
            && self.jitter == o.jitter
            && self.blend == o.blend
            && self.warp == o.warp
            && self.inv_warp == o.inv_warp
            && self.inv_shape_warp == o.inv_shape_warp
            && self.micro == o.micro
            && self.inv_micro == o.inv_micro
            && self.forms == o.forms
            && self.names == o.names
            && self.weights == o.weights
    }
}

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// A memoised site: `(key, landform, level)`.
type SiteEntry = (u64, u8, f32);

thread_local! {
    /// Site landforms and levels, direct-mapped.
    static SITES: RefCell<Vec<SiteEntry>> = RefCell::new(vec![(0, 0, 0.0); 1024]);
}

impl Regions {
    /// The layer of `config` over `table`'s biomes for world seed `seed`;
    /// `None` without landforms. Errors name an unknown landform.
    pub fn new(
        config: &RegionsConfig,
        biome_weights: &[(String, LandformWeights)],
        seed: u64,
    ) -> Result<Option<Self>, String> {
        if config.landforms.is_empty() {
            return Ok(None);
        }
        if config.landforms.len() > MAX_LANDFORMS {
            return Err(format!("at most {MAX_LANDFORMS} region landforms"));
        }
        let names: Vec<String> = config.landforms.iter().map(|l| l.name.clone()).collect();
        let mut weights = Vec::with_capacity(biome_weights.len());
        for (biome, w) in biome_weights {
            let mut cum = Vec::new();
            let mut total = 0u32;
            for (name, &weight) in w {
                let i = names
                    .iter()
                    .position(|n| n == name)
                    .ok_or_else(|| format!("biome {biome:?} names unknown landform {name:?}"))?;
                if weight > 0 {
                    total += weight;
                    cum.push((i as u8, total));
                }
            }
            weights.push((cum, total));
        }
        let c = config;
        Ok(Some(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            seed: feature_seed(seed, FEATURE).wrapping_add(FEATURE),
            cell: c.cell_m.max(1) as f32,
            inv_cell: 1.0 / c.cell_m.max(1) as f32,
            jitter: c.jitter_permille.min(1000) as f32 / 1000.0,
            blend: c.blend_m.max(1) as f32,
            warp: c.warp_cm as f32 / 100.0,
            inv_warp: 1.0 / c.warp_wavelength_m.max(1) as f32,
            inv_shape_warp: 1.0 / c.shape_warp_wavelength_m.max(1) as f32,
            micro: c.micro_cm as f32 / 100.0,
            inv_micro: 1.0 / c.micro_wavelength_m.max(1) as f32,
            forms: c.landforms.iter().map(Landform::of).collect(),
            names,
            weights,
        }))
    }

    /// The same layer for world seed `seed` (a new cache namespace).
    pub fn with_seed(&self, seed: u64) -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            seed: feature_seed(seed, FEATURE).wrapping_add(FEATURE),
            ..self.clone()
        }
    }

    /// The landform names, in table order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The landform weights at `(x, z)` and the regions' level; `site`
    /// gives the relief's frame height (for a site's climate) and its
    /// continent ground (the site's level) at a point.
    pub fn weights_at(
        &self,
        table: &BiomeTable,
        sea: f32,
        site: &dyn Fn(f32, f32) -> (f32, f32),
        x: f32,
        z: f32,
    ) -> RegionWeights {
        let (ux, uz) = (x * self.inv_warp, z * self.inv_warp);
        let wx = x + self.warp * 0.6 * gradient2(self.seed ^ 0x11, ux, uz);
        let wz = z + self.warp * 0.6 * gradient2(self.seed ^ 0x12, ux, uz);
        let (gx, gz) = (wx * self.inv_cell, wz * self.inv_cell);
        let (cx, cz) = (gx.floor() as i32, gz.floor() as i32);
        let mut d = [(0.0f32, 0i32, 0i32, 0.0f32, 0.0f32); 9];
        let mut f1 = f32::INFINITY;
        for (j, slot) in d.iter_mut().enumerate() {
            let (i, k) = (cx + (j % 3) as i32 - 1, cz + (j / 3) as i32 - 1);
            let (px, pz, _) = worley_point(self.seed ^ 0x13, i, k, self.jitter);
            let dist = ((px - gx) * (px - gx) + (pz - gz) * (pz - gz)).sqrt() * self.cell;
            *slot = (dist, i, k, px * self.cell, pz * self.cell);
            f1 = f1.min(dist);
        }
        let mut forms = [0.0f32; MAX_LANDFORMS];
        let (mut level, mut total) = (0.0, 0.0);
        for &(dist, i, k, sx, sz) in &d {
            let w = 1.0 - smoothstep(0.0, self.blend, dist - f1);
            if w <= 0.0 {
                continue;
            }
            let (form, l) = self.site(table, sea, site, i, k, sx, sz);
            forms[form as usize] += w;
            level += w * l;
            total += w;
        }
        for a in &mut forms {
            *a /= total;
        }
        RegionWeights {
            forms,
            level: level / total,
        }
    }

    /// The landform and the level of the region of cell `(i, k)`, whose
    /// site is `(sx, sz)` metres (memoised per thread).
    #[allow(clippy::too_many_arguments)] // reason: the site and its context, all distinct
    fn site(
        &self,
        table: &BiomeTable,
        sea: f32,
        site: &dyn Fn(f32, f32) -> (f32, f32),
        i: i32,
        k: i32,
        sx: f32,
        sz: f32,
    ) -> (u8, f32) {
        let key = ((self.id as u64) << 42)
            | (((i as u32 & 0x1F_FFFF) as u64) << 21)
            | (k as u32 & 0x1F_FFFF) as u64;
        let key = key | 1 << 63;
        let slot = (hash2(0x5173, i, k) as usize ^ self.id as usize) & 1023;
        if let Some(hit) = SITES.with(|c| {
            let e = c.borrow()[slot];
            (e.0 == key).then_some((e.1, e.2))
        }) {
            return hit;
        }
        let (h, level) = site(sx, sz);
        let hh = hash2(self.seed ^ 0x14, i, k);
        let biome = table.mix(&table.climate(sx, sz, h, sea)).pick(hh) as usize;
        let form = match self.weights.get(biome) {
            Some((cum, total)) if *total > 0 => {
                let r = next(hh) % total;
                cum.iter().find(|&&(_, c)| r < c).map_or(0, |&(f, _)| f)
            }
            _ => 0,
        };
        SITES.with(|c| c.borrow_mut()[slot] = (key, form, level));
        (form, level)
    }

    /// The layer at `(x, z)` metres with landform weights `w` (from
    /// [`Regions::weights_at`]): the landforms' height, how much they
    /// level the frame and the level, all faded to 0 at the coast.
    pub fn sample(&self, w: &RegionWeights, input: RegionInput, x: f32, z: f32) -> LayerSample {
        let mut h = 0.0;
        let mut flatten = 0.0;
        let mut warp = None;
        for (i, &wi) in w.forms.iter().enumerate().take(self.forms.len()) {
            if wi <= 0.0 {
                continue;
            }
            let l = &self.forms[i];
            flatten += wi * l.flatten;
            h += wi * self.shape(i as u32, l, input, &mut warp, x, z);
        }
        if self.micro > 0.0 && flatten < 1.0 {
            let n = fbm2(
                self.seed ^ 0x15,
                x * self.inv_micro,
                z * self.inv_micro,
                Octaves::new(2),
            );
            h += (1.0 - flatten) * self.micro * 0.5 * shapes::soft(n, 2.5);
        }
        LayerSample {
            height: h * input.land,
            flatten: flatten * input.land,
            level: w.level,
        }
    }
}
