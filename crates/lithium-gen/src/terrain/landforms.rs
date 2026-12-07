//! Landforms per biome (generation.md §5, generation-math §5b): a biome's
//! own shape of the ground on top of the relief, weighted by the biome's
//! share of the climate blend so it fades in over the blend band: desert
//! **dunes**, badlands **mesas**, **volcanoes** with lava in their
//! craters and lava pools on the plains around them, and the
//! **flats** of the riverlands cut by channels that fall below the sea
//! level (the water stage fills them), and the sunken floor of a dry lake
//! (**playa**) with rare buttes, and **karst** towers on a levelled plain
//! (`landforms/karst.rs`), a glacier's
//! **crevasses** (`landforms/crevasses.rs`) and basalt **columns**
//! (`landforms/columns.rs`).
//!
//! The climate that weighs a landform is the biome table's at the
//! relief's own height; the landform is part of
//! [`super::field::Fields::height`], so every stage sees it.
//!
//! The same [`LandformConfig`] describes the region layer's landforms
//! (plains, rolling hills, downs, knolls, mesas, foothills;
//! [`super::regions`]), which replace the relief's hills under the
//! biomes' own landforms.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use super::biomes::{BiomeTable, Climate};
use super::field::{feature_seed, smoothstep};
use super::regions::{RegionInput, RegionWeights, Regions};
use super::relief::{Hills, Relief, ReliefSample};
use crate::hash::hash2;
use crate::math::noise::{Octaves, fbm2, gradient2};

mod columns;
mod crevasses;
mod karst;
mod volcano;

/// Generator feature number of the landforms' noises.
const FEATURE: u32 = 26;
/// Spacing of the lattice the land's smoothed level is sampled on
/// ([`Landforms::level`]), metres.
const LEVEL_CELL: f32 = 96.0;
/// The most a playa pulls the relief towards that level, metres (bounded
/// like the flats' pull).
pub const LEVEL_REACH: f32 = 6.0;
/// The level's slope where a playa's pull starts to fade, and where it
/// is gone (a dry lake lies in a basin, not on a hillside).
pub const LEVEL_SLOPE: (f32, f32) = (0.03, 0.08);

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

thread_local! {
    /// Lattice heights of [`Landforms::level`], direct-mapped:
    /// `(key, height)`.
    static LEVELS: RefCell<Vec<(u64, f32)>> = RefCell::new(vec![(0, 0.0); 1024]);
}

/// The shape a biome or a region gives its ground.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LandformKind {
    /// The relief as it is.
    #[default]
    None,
    /// Region: flat ground with a faint swell (fBm).
    Plains,
    /// Region: rounded hills and hollows (fBm).
    Rolling,
    /// Region: long smooth ridges with one steeper scarp (a ridged sum
    /// sheared along a hashed direction).
    Downs,
    /// Region: scattered domes on a plain, elongated along a hashed
    /// direction (drumlins, kopjes).
    Knolls,
    /// Region: ridges that rise towards the mountains (a ridged sum whose
    /// amplitude grows with the widened mountain mask).
    Foothills,
    /// Long sand ridges across a prevailing wind.
    Dunes,
    /// Flat-topped tablelands in steps with sheer sides.
    Mesas,
    /// Cones with a crater of lava, lava pools on the plains.
    Volcano,
    /// The ground pulled flat near the sea, cut by channels below it.
    Flats,
    /// A dry lake bed: the floor sunk under the land around by the
    /// biome's weight, rare buttes standing on it.
    Playa,
    /// Karst towers: round steep limestone towers standing on a levelled
    /// plain.
    Karst,
    /// Crevasses: narrow sheer-walled cracks across a glacier, roughly
    /// parallel.
    Crevasses,
    /// Basalt columns: patches of flat-topped hexagonal columns of
    /// jittered height.
    Columns,
}

/// A biome's landform (`[stage.biome.landform]`) or a region landform
/// (`[[stage.regions.landform]]`). Lengths in centimetres or metres,
/// shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LandformConfig {
    /// A region landform's name (the biomes' `landforms` weights name
    /// it); empty for a biome's own landform.
    pub name: String,
    /// The shape.
    pub kind: LandformKind,
    /// Height of a dune, a mesa step, a volcano, the tallest karst tower;
    /// depth of a channel, a crevasse;
    /// a region landform's height from hollow to crest at its highest,
    /// centimetres.
    pub amplitude_cm: u32,
    /// A region landform's lowest hollow-to-crest height: the amplitude
    /// swings between this and `amplitude_cm` over four wavelengths (the
    /// foothills' with the mountains), centimetres.
    pub amplitude_min_cm: u32,
    /// A region landform's octaves.
    pub octaves: u32,
    /// The amplitude ratio between octaves, per mille.
    pub gain_permille: u32,
    /// How far the region layer's shared two-level shape warp moves a
    /// point of this landform, centimetres (its wavelength is the
    /// layer's `shape_warp_wavelength_m`).
    pub warp_cm: u32,
    /// How much a region landform levels the relief's frame under it,
    /// per mille: at 1000 the continent's slope and the terraces fade to
    /// the region's level and valleys to half their depth (the plains;
    /// the micro relief fades with it). Karst: how far the plain between
    /// the towers is pulled to the land's smoothed level; columns: how far
    /// the ground under a patch is; crevasses: how far the hollows fill
    /// with ice up to that level plus `reach_cm` (an ice sheet).
    pub flatten_permille: u32,
    /// Wavelength of the dunes, the mesas' field, the channels; a
    /// volcano's or a karst tower's cell, the column patches' noise,
    /// metres.
    pub wavelength_m: u32,
    /// Mesas: the share of the land under tablelands; volcano: the
    /// chance a cell holds a cone; flats: the share of the land under
    /// channels; dunes: the share of the dune that is crest; knolls: the
    /// chance a cell holds a dome; playa: the share under buttes; karst:
    /// the chance a cell holds a tower; crevasses: how wide they are
    /// (0: 3 % of the field's swing, 1000: 9 %); columns: the share of
    /// the biome under column patches, per mille.
    pub share_permille: u32,
    /// Mesas, playa buttes: steps; volcano: the cone's radius, karst: the
    /// largest tower's radius, in metres; columns: a column's side,
    /// decimetres;
    /// flats: the height the land is pulled to over the sea,
    /// centimetres; knolls: a dome's radius, metres.
    pub size: u32,
    /// Volcanoes: the share of the plains under lava pools, per mille.
    pub pools_permille: u32,
    /// Flats: how far above their height the pull reaches, centimetres
    /// (ground higher up is lowered by the same amount, so a slope never
    /// turns over; its channels fade out over twice this height); playa:
    /// how deep the floor sinks under the land around; crevasses: how far
    /// an ice sheet stands over the land's smoothed level.
    pub reach_cm: u32,
}

impl Default for LandformConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: LandformKind::None,
            amplitude_cm: 0,
            amplitude_min_cm: 0,
            octaves: 5,
            gain_permille: 500,
            warp_cm: 0,
            flatten_permille: 0,
            wavelength_m: 100,
            share_permille: 500,
            size: 0,
            pools_permille: 0,
            reach_cm: 600,
        }
    }
}

/// A landform resolved to metres and fractions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Landform {
    pub(super) kind: LandformKind,
    pub(super) amplitude: f32,
    pub(super) amplitude_min: f32,
    pub(super) octaves: Octaves,
    pub(super) warp: f32,
    pub(super) flatten: f32,
    /// One over the spread of the landform's fBm ([`Octaves::spread`]).
    pub(super) inv_spread: f32,
    pub(super) inv_wavelength: f32,
    pub(super) wavelength: f32,
    pub(super) share: f32,
    pub(super) size: f32,
    pools: f32,
    reach: f32,
}

impl Landform {
    /// `c` in metres and fractions.
    pub fn of(c: &LandformConfig) -> Self {
        let octaves = Octaves::from_permille(c.octaves, 2000, c.gain_permille);
        Self {
            kind: c.kind,
            amplitude: c.amplitude_cm as f32 / 100.0,
            amplitude_min: c.amplitude_min_cm.min(c.amplitude_cm) as f32 / 100.0,
            octaves,
            warp: c.warp_cm as f32 / 100.0,
            flatten: c.flatten_permille.min(1000) as f32 / 1000.0,
            inv_spread: 1.0 / octaves.spread(),
            inv_wavelength: 1.0 / c.wavelength_m.max(1) as f32,
            wavelength: c.wavelength_m.max(1) as f32,
            share: c.share_permille.min(1000) as f32 / 1000.0,
            size: c.size as f32,
            pools: c.pools_permille.min(1000) as f32 / 1000.0,
            reach: (c.reach_cm as f32 / 100.0).max(0.01),
        }
    }

    /// Whether it changes the ground.
    pub fn is_some(&self) -> bool {
        self.kind != LandformKind::None
    }
}

/// What a landform makes of a column: the height offset, whether the
/// column is a lava pool's surface, and how far it is levelled.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Shape {
    /// Metres added to the relief.
    pub offset: f32,
    /// The column is a pool of lava (its top voxel is lava).
    pub lava: bool,
    /// How much of the way to the land's smoothed level
    /// ([`Landforms::level`]) the relief is pulled (a playa's floor),
    /// `[0, 1]`.
    pub level: f32,
    /// The biomes' terrain detail factor, their `roughness_permille`
    /// blended ([`super::relief::Detail`]).
    pub rough: f32,
    /// How much of the terrain detail a landform's own flat floor keeps
    /// off, `[0, 1]` (a volcano's lava pool).
    pub calm: f32,
    /// An ice sheet's fill: how far the hollows fill up to the land's
    /// smoothed level ([`Landforms::level`]) plus the second value
    /// (metres), `[0, 1]`; what stands over it pokes through.
    pub fill: (f32, f32),
}

/// A region site's frame height (its climate) and continent ground (its
/// level).
fn site(relief: &Relief, x: f32, z: f32) -> (f32, f32) {
    let s = relief.sample_with(x, z, Hills::Frame);
    (s.height, s.base)
}

/// The landforms of a biome table for one seed: the biomes' own and the
/// region layer.
#[derive(Debug, Clone)]
pub struct Landforms {
    id: u32,
    table: std::sync::Arc<BiomeTable>,
    /// The relief they stand on (a karst tower's site reads its level).
    relief: Relief,
    seed: u32,
    sea: f32,
    regions: Option<Regions>,
}

impl Landforms {
    /// The landforms of `table` (whose biomes carry them, and its region
    /// layer) for world seed `seed` with the sea at `sea`; `None` when
    /// it has neither.
    pub fn new(
        table: std::sync::Arc<BiomeTable>,
        relief: Relief,
        seed: u64,
        sea: f32,
    ) -> Option<Self> {
        let regions = table.regions.as_ref().map(|r| r.with_seed(seed));
        (regions.is_some() || table.biomes.iter().any(|b| b.landform.is_some())).then(|| Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            table,
            relief,
            seed: feature_seed(seed, FEATURE).wrapping_add(FEATURE),
            sea,
            regions,
        })
    }

    /// The region layer, if the table has one.
    pub fn regions(&self) -> Option<&Regions> {
        self.regions.as_ref()
    }

    /// The relief's height at `(x, z)` with the region layer in place of
    /// its hills (the relief alone without a layer); the biomes' own
    /// landforms are not in it.
    pub fn relief_height(&self, relief: &Relief, x: f32, z: f32) -> f32 {
        self.relief_sample(relief, x, z).height
    }

    /// [`Landforms::relief_height`] with the rest of the relief's sample
    /// (its masks, for the terrain detail).
    pub fn relief_sample(&self, relief: &Relief, x: f32, z: f32) -> ReliefSample {
        let Some(r) = &self.regions else {
            return relief.sample(x, z);
        };
        let layer = |input: RegionInput| {
            let w = r.weights_at(&self.table, self.sea, &|sx, sz| site(relief, sx, sz), x, z);
            r.sample(&w, input, x, z)
        };
        relief.sample_with(x, z, Hills::Layer(&layer))
    }

    /// Its id: distinct per instance, for per-thread memos keyed by it.
    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    /// The land's smoothed level at `(x, z)` and its slope (rise over
    /// run): [`Landforms::relief_height`] on a 96 m lattice, interpolated
    /// bilinearly (what a playa's floor is levelled to: no terraces,
    /// hills or dunes). The lattice heights are memoised per thread (the
    /// cache never changes a result).
    pub fn level(&self, relief: &Relief, x: f32, z: f32) -> (f32, f32) {
        let (u, v) = (x / LEVEL_CELL, z / LEVEL_CELL);
        let (i, k) = (u.floor() as i32, v.floor() as i32);
        let (fu, fv) = (u - i as f32, v - k as f32);
        let corner = |i: i32, k: i32| {
            let key = ((self.id as u64) << 42)
                | (((i as u32 & 0x1F_FFFF) as u64) << 21)
                | (k as u32 & 0x1F_FFFF) as u64
                | 1 << 63;
            let slot = (hash2(0x1E7E, i, k) as usize ^ self.id as usize) & 1023;
            let hit = LEVELS.with(|c| {
                let e = c.borrow()[slot];
                (e.0 == key).then_some(e.1)
            });
            hit.unwrap_or_else(|| {
                let h = self.relief_height(relief, i as f32 * LEVEL_CELL, k as f32 * LEVEL_CELL);
                LEVELS.with(|c| c.borrow_mut()[slot] = (key, h));
                h
            })
        };
        let (c00, c10) = (corner(i, k), corner(i + 1, k));
        let (c01, c11) = (corner(i, k + 1), corner(i + 1, k + 1));
        let a = c00 + (c10 - c00) * fu;
        let b = c01 + (c11 - c01) * fu;
        let dx = ((c10 - c00) + ((c11 - c01) - (c10 - c00)) * fv) / LEVEL_CELL;
        let dz = (b - a) / LEVEL_CELL;
        (a + (b - a) * fv, (dx * dx + dz * dz).sqrt())
    }

    /// The region landform weights at `(x, z)` (`None` without a layer).
    pub fn region_weights(&self, relief: &Relief, x: f32, z: f32) -> Option<RegionWeights> {
        let r = self.regions.as_ref()?;
        Some(r.weights_at(&self.table, self.sea, &|sx, sz| site(relief, sx, sz), x, z))
    }

    /// The shape at `(x, z)` over relief height `h`: every biome's
    /// landform weighted by its share of the climate
    /// ([`BiomeTable::shares`], continuous where three biomes meet).
    pub fn at(&self, x: f32, z: f32, h: f32) -> Shape {
        self.with_climate(self.table.climate(x, z, h, self.sea), x, z, h)
    }

    /// [`Landforms::at`] where the climate is `c` (its scar and tepui
    /// influences left out: craters and tepuis stand on the ground the
    /// landforms make; the coastal column fields' read from `h`).
    pub fn with_climate(&self, c: Climate, x: f32, z: f32, h: f32) -> Shape {
        let (shares, len) = self.table.shares(&Climate {
            s: 0.0,
            p: 0.0,
            k: self.table.coast_columns.map_or(0.0, |cc| {
                cc.influence(x, z, h - self.sea, || {
                    (h - self.sea, self.relief.land(x, z))
                })
            }),
            ..c
        });
        let mut out = Shape::default();
        // A playa levels the other landforms too (no dunes on its floor):
        // theirs are scaled by what its weight leaves.
        let mut others = 0.0;
        for &(b, weight) in &shares[..len] {
            let biome = &self.table.biomes[b as usize];
            out.rough += weight * biome.roughness;
            let l = &biome.landform;
            if !l.is_some() {
                continue;
            }
            let s = self.shape(l, b, x, z, h, weight);
            if s.level > 0.0 {
                out.offset += s.offset;
                out.level += s.level;
            } else {
                others += s.offset;
            }
            out.lava |= s.lava;
            out.calm = out.calm.max(s.calm);
            out.fill.0 += s.fill.0;
            out.fill.1 += s.fill.0 * s.fill.1;
        }
        out.offset += others * (1.0 - out.level);
        if out.fill.0 > 0.0 {
            out.fill.1 /= out.fill.0;
        }
        out
    }

    /// One landform's shape at `(x, z)` (relief `h`), its biome `b`
    /// weighing `weight` in the blend.
    fn shape(&self, l: &Landform, b: u8, x: f32, z: f32, h: f32, weight: f32) -> Shape {
        let k = l.inv_wavelength;
        match l.kind {
            LandformKind::None
            | LandformKind::Plains
            | LandformKind::Rolling
            | LandformKind::Downs
            | LandformKind::Knolls
            | LandformKind::Foothills => Shape::default(),
            LandformKind::Dunes => {
                // Ridges across the wind (along z, bent by a slow warp),
                // sharp crests, long gentle backs, a second smaller set.
                let warp = 0.6
                    * fbm2(
                        self.seed ^ 0x51,
                        x * k * 0.25,
                        z * k * 0.25,
                        Octaves::new(2),
                    );
                let u = x * k + warp;
                let r1 = 1.0 - gradient2(self.seed ^ 0x52, u, z * k * 0.3).abs() * 2.2;
                let r2 = 1.0 - gradient2(self.seed ^ 0x53, 2.3 * u, z * k * 0.9).abs() * 2.2;
                let ridge = |r: f32| {
                    let r = r.clamp(0.0, 1.0);
                    r * r * (1.0 + l.share)
                };
                Shape {
                    offset: weight * l.amplitude * (0.75 * ridge(r1) + 0.3 * ridge(r2)),
                    lava: false,
                    level: 0.0,
                    rough: 0.0,
                    calm: 0.0,
                    fill: (0.0, 0.0),
                }
            }
            LandformKind::Mesas => Shape {
                offset: weight * l.amplitude * mesa_steps(self.seed, l, x * k, z * k),
                lava: false,
                level: 0.0,
                rough: 0.0,
                calm: 0.0,
                fill: (0.0, 0.0),
            },
            LandformKind::Volcano => {
                let mut s = self.cone(l, b, x, z);
                // Lava pools in hollows of the plains around.
                if l.pools > 0.0 && weight > 0.45 && h > self.sea + 1.0 {
                    let p = gradient2(self.seed ^ 0x71, x / 45.0, z / 45.0);
                    let lo = 0.35 - 0.7 * l.pools;
                    if p < -lo && s.offset < 1.0 {
                        // A hollow 1.2 m deep, its floor lava.
                        let d = smoothstep(-lo, -lo - 0.06, p);
                        s.offset -= 1.2 * d;
                        s.lava |= d > 0.99;
                        s.calm = s.calm.max(d);
                    }
                }
                s.offset *= if s.offset > 0.0 { 1.0 } else { weight };
                s
            }
            LandformKind::Karst => Shape {
                // The plain levelled by the biome's weight, a tower on it
                // in full.
                level: weight * l.flatten,
                rough: 0.0,
                calm: 0.0,
                ..self.tower(l, b, x, z)
            },
            LandformKind::Columns => self.columns(l, x, z, weight),
            LandformKind::Crevasses => self.crevasses(l, x, z, weight),
            LandformKind::Playa => {
                // The floor sunk by the biome's weight (its rim is the
                // blend band), buttes only well inside it.
                let buttes = if weight > 0.8 && l.share > 0.0 {
                    smoothstep(0.8, 0.95, weight) * mesa_steps(self.seed ^ 0x6A, l, x * k, z * k)
                } else {
                    0.0
                };
                Shape {
                    offset: -weight * l.reach + l.amplitude * buttes,
                    lava: false,
                    level: weight,
                    rough: 0.0,
                    calm: 0.0,
                    fill: (0.0, 0.0),
                }
            }
            LandformKind::Flats => {
                // Pull the ground to the target over the sea, flattening
                // hills, then cut the channels below the sea. The pull is
                // bounded (`reach`): unbounded, it grew with the height
                // while the biome's share changes with the height too
                // (the altitude lapse), so a cliff's top could be pulled
                // below its own foot, leaving a fin.
                let target = self.sea + l.size / 100.0;
                let above = h - target;
                let mut off = -weight * above.min(l.reach) * 0.9;
                let c = gradient2(self.seed ^ 0x81, x * k, z * k)
                    .abs()
                    .min(gradient2(self.seed ^ 0x82, x * k * 1.7 + 3.1, z * k * 1.7).abs());
                let width = 0.03 + 0.06 * l.share;
                if c < width {
                    // A bowl from the flats down to `amplitude` under the
                    // sea.
                    let t = 1.0 - c / width;
                    let depth = (l.amplitude + l.size / 100.0)
                        * (1.0 - smoothstep(l.reach, 2.0 * l.reach, above));
                    off -= weight * depth * (1.0 - (1.0 - t) * (1.0 - t));
                }
                Shape {
                    offset: off,
                    lava: false,
                    level: 0.0,
                    rough: 0.0,
                    calm: 0.0,
                    fill: (0.0, 0.0),
                }
            }
        }
    }
}

/// Mesa tablelands at `(u, v)` in wavelengths: `steps` sheer rises of the
/// field, in units of one step (0 to `size`).
pub(super) fn mesa_steps(seed: u32, l: &Landform, u: f32, v: f32) -> f32 {
    let n = fbm2(seed ^ 0x61, u, v, Octaves::new(3));
    let level = 0.35 - 0.7 * l.share;
    let steps = l.size.max(1.0);
    // Each step: a sheer rise over a short run of the field.
    let mut out = 0.0;
    for i in 0..steps as u32 {
        let at = level + 0.09 * i as f32;
        out += smoothstep(at, at + 0.012, n);
    }
    out
}

#[cfg(test)]
mod tests {

    /// The biomes' landforms never stand a one-column fin or slot where
    /// the relief under them has none. On seed 1's rolling region south
    /// of `100, 1000` (the hills frame), every quarter metre along x on a
    /// row every 2 m: no column of `Fields::height` differs from both its
    /// neighbours by more than 1 m while they agree within 0.5 m, unless
    /// the relief alone already does (crag and terrace risers, chasm
    /// tips). Before the fix the landforms made spikes of up to 30 m here
    /// (a riverlands pull switching on and off where three biomes meet,
    /// and pulling a cliff's top below its foot); after it the largest
    /// such step over 3.2 M samples of seeds 1-3 is 0.29 m, so 1 m has a
    /// margin both ways.
    #[test]
    fn biome_landforms_stand_no_fins() {
        let g = crate::testutil::world_pipeline(1);
        let f = &g.terrain().fields;
        let l = f.landforms.as_ref().expect("the test world has landforms");
        let spike = |a: f32, b: f32, c: f32, n: f32| {
            (a - c).abs() < 0.5 && (b - a).abs() > n && (b - c).abs() > n
        };
        let mut fins = Vec::new();
        for kz in 0..200 {
            let z = 700.0 + kz as f32 * 2.0;
            let x = |i: usize| -200.0 + i as f32 * 0.25;
            let h: Vec<f32> = (0..2400).map(|i| f.height(x(i), z)).collect();
            let r: Vec<f32> = (0..2400)
                .map(|i| l.relief_height(&f.relief, x(i), z))
                .collect();
            for i in 1..h.len() - 1 {
                if spike(h[i - 1], h[i], h[i + 1], 1.0) && !spike(r[i - 1], r[i], r[i + 1], 0.25) {
                    fins.push((x(i), z, h[i - 1], h[i], h[i + 1]));
                }
            }
        }
        assert!(
            fins.is_empty(),
            "{} fins: {:?}",
            fins.len(),
            &fins[..fins.len().min(8)]
        );
    }
}
