//! Trees and shrubs: species from the content pack's table
//! ([`species`]) on jittered placement grids, grown from a hash into a
//! skeleton and a canopy ([`build`]) of leaf plates and clumps
//! ([`leaves`]) or eroded ellipsoids.
//!
//! Each chunk evaluates every grid cell whose plant could reach it, so
//! canopies and branches crossing chunk borders agree; a grown tree is a
//! pure function of its cell, so the workers share them through a cache
//! (the pipeline's tree cache) instead of growing each tree once per chunk it
//! touches.

pub mod build;
mod cache;
mod caps;
mod fit;
pub mod leaves;
pub mod species;

pub use cache::trees_in_box;
pub(crate) use cache::{ColumnPlant, TreeCache, trees_in_column};
pub(crate) use caps::PlantCaps;

use glam::{Vec3, Vec4};
use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use super::Terrain;
use super::raster::{Blob, CanopyErosion, Cone, Limb, MAX_LEAF_SCALE, Raster};
use super::strata::slope_surface;
use crate::hash::{hash2, next, unit};
use crate::registry::GenError;
use build::Rng;
use leaves::{Leaf, LeafMask};
use species::{LeafShape, LeafStyle, Species, SpeciesConfig, TreeKind};

pub(crate) const TREE_SALT: u32 = 0x3C6E_F372;
pub(crate) const SHRUB_SALT: u32 = 0x9B05_688C;
pub(crate) const STAND_SALT: u32 = 0x5BE0_CD19;
pub(crate) const COARSE_STAND_SALT: u32 = 0xC105_9ED8;
/// Salts the hash of a tree's size class and its height within it.
const SIZE_SALT: u32 = 0x1F83_D9AB;

/// Max horizontal distance from the trunk any part of a tree's bounds
/// reaches (crown, a leaf beyond it, padding).
pub const TREE_REACH: f32 = 7.5;
/// Same for shrubs.
pub const SHRUB_REACH: f32 = 2.6;
/// Max height above the ground any part of a tree reaches.
pub const TREE_MAX_HEIGHT: f32 = 17.5;
/// Bounds padding (metres) around every part.
const PAD: f32 = 0.6;

/// Parameters of the `trees` stage: the species table and the placement
/// grids.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TreesConfig {
    /// Tree grid cell, centimetres (at most one tree per cell).
    pub tree_cell_cm: u32,
    /// Shrub grid cell, centimetres.
    pub shrub_cell_cm: u32,
    /// Tree grid cell inside the biomes' closed stands, centimetres (0:
    /// none, the stands thicken the tree grid's chance instead). Inside
    /// a stand the tree grid is empty and this finer grid grows the
    /// trees, so crowns can touch.
    pub stand_cell_cm: u32,
    /// Share of the ground in clearings, where the tree grids grow
    /// nothing, per mille, at most 200 (0: none).
    pub clearing_permille: u32,
    /// Wavelength of the clearings' noise, metres.
    pub clearing_wavelength_m: u32,
    /// Wavelength of the species' grove noises, metres.
    pub grove_wavelength_m: u32,
    /// Width of the waterside strip beyond a lake's or a river's bank,
    /// metres (0: none): where the species' `waterside_weight` counts.
    pub waterside_m: u32,
    /// The least tree chance of a tree cell in the waterside strip, per
    /// mille (a line of trees along a river through a meadow).
    pub waterside_chance_permille: u32,
    /// Flowers added to a clearing's blades, per mille of the blades
    /// (the clearing's middle; fading out to its edge).
    pub clearing_flowers_permille: u32,
    /// The coarsest levels' closed stands (0: off): levels of this lod
    /// and coarser grow the stands' trees from a grid twice
    /// `stand_cell_cm`, a quarter of the trees, each with twice the crown
    /// and branches. Left out of the pipeline's hash while 0.
    pub coarse_stands_from_lod: u32,
    /// Levels of this lod and coarser grow no shrubs (0: off). Left out
    /// of the pipeline's hash while 0.
    pub no_shrubs_from_lod: u32,
    /// The species (`[[stage.species]]`).
    pub species: Vec<SpeciesConfig>,
}

impl Default for TreesConfig {
    fn default() -> Self {
        Self {
            tree_cell_cm: 900,
            shrub_cell_cm: 450,
            stand_cell_cm: 0,
            clearing_permille: 0,
            clearing_wavelength_m: 120,
            grove_wavelength_m: 200,
            waterside_m: 0,
            waterside_chance_permille: 0,
            clearing_flowers_permille: 0,
            coarse_stands_from_lod: 0,
            no_shrubs_from_lod: 0,
            species: Vec::new(),
        }
    }
}

/// The `trees` stage's species resolved: materials, leaf outlines, grids
/// and the weights per biome of the pipeline's biome table.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeSet {
    /// The species, in the table's order.
    pub species: Vec<Species>,
    configs: Vec<SpeciesConfig>,
    masks: Vec<LeafMask>,
    trees: Vec<usize>,
    shrubs: Vec<usize>,
    /// Tree grid cell, metres.
    pub tree_cell: f32,
    /// Shrub grid cell, metres.
    pub shrub_cell: f32,
    /// Closed stands' tree grid cell, metres (0: none).
    pub stand_cell: f32,
    /// Tallest tree over its ground, metres (never under
    /// [`TREE_MAX_HEIGHT`]).
    pub max_height: f32,
    /// How far a tree's parts reach from its trunk, metres (never under
    /// [`TREE_REACH`]).
    pub reach: f32,
    /// The first lod of the coarse stands (`coarse_stands_from_lod`; 0:
    /// none).
    pub coarse_stands_from: u8,
    /// The first lod without shrubs (`no_shrubs_from_lod`; 0: none).
    pub no_shrubs_from: u8,
    fits: Vec<fit::Fit>,
    clearings: fit::Clearings,
}

impl TreeSet {
    /// Resolve `config` against `materials` (every species weighs 1 in
    /// every biome until [`TreeSet::with_biomes`]).
    pub fn resolve(config: &TreesConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        if config.species.is_empty() || config.species.len() > 64 {
            return Err(GenError::Invalid {
                stage: "trees".into(),
                reason: "1 to 64 species".into(),
            });
        }
        if !(300..=1500).contains(&config.tree_cell_cm)
            || !(200..=1500).contains(&config.shrub_cell_cm)
            || (config.stand_cell_cm != 0 && !(300..=1500).contains(&config.stand_cell_cm))
        {
            return Err(GenError::Invalid {
                stage: "trees".into(),
                reason: "tree_cell_cm in 300..=1500, shrub_cell_cm in 200..=1500, stand_cell_cm 0 or in 300..=1500".into(),
            });
        }
        if config.coarse_stands_from_lod > 7 || config.no_shrubs_from_lod > 7 {
            return Err(GenError::Invalid {
                stage: "trees".into(),
                reason: "coarse_stands_from_lod and no_shrubs_from_lod in 0..=7".into(),
            });
        }
        let species = config
            .species
            .iter()
            .map(|c| Species::resolve(c, materials, &[]))
            .collect::<Result<Vec<_>, _>>()?;
        let (max_height, reach) = Self::limits(&species);
        Ok(Self {
            max_height,
            reach,
            coarse_stands_from: config.coarse_stands_from_lod as u8,
            no_shrubs_from: config.no_shrubs_from_lod as u8,
            masks: species.iter().map(|s| LeafMask::of(s.shape)).collect(),
            trees: (0..species.len())
                .filter(|&i| !species[i].shrub_grid)
                .collect(),
            shrubs: (0..species.len())
                .filter(|&i| species[i].shrub_grid)
                .collect(),
            fits: config.species.iter().map(fit::Fit::of).collect(),
            clearings: fit::Clearings::of(config),
            species,
            configs: config.species.clone(),
            tree_cell: config.tree_cell_cm as f32 / 100.0,
            shrub_cell: config.shrub_cell_cm as f32 / 100.0,
            stand_cell: config.stand_cell_cm as f32 / 100.0,
        })
    }

    /// The height and reach bounds of `species`: the plain bounds, widened
    /// where size classes grow trees past the 16 m and 5 m crown of the
    /// plain ranges (the reach follows the crown one for one).
    fn limits(species: &[Species]) -> (f32, f32) {
        species
            .iter()
            .fold((TREE_MAX_HEIGHT, TREE_REACH), |(h, r), s| {
                if s.sizes.is_empty() {
                    return (h, r);
                }
                let (height, crown) = s.extent();
                (h.max(height + 1.5), r.max(crown + 2.5))
            })
    }

    /// The same set with each species' weights for the biomes `names`
    /// (the biome table's order).
    pub fn with_biomes(&self, names: &[String]) -> Self {
        let mut s = self.clone();
        for (sp, c) in s.species.iter_mut().zip(&s.configs) {
            sp.with_biomes(c, names);
            sp.biome_weights = if names.is_empty() {
                vec![1]
            } else {
                names
                    .iter()
                    .map(|b| c.biomes.get(b).copied().unwrap_or(0))
                    .collect()
            };
        }
        s
    }

    /// Whether the level of `lod` grows the coarse stands
    /// ([`TreesConfig::coarse_stands_from_lod`]).
    pub fn coarse_stands(&self, lod: u8) -> bool {
        self.coarse_stands_from > 0 && self.stand_cell > 0.0 && lod >= self.coarse_stands_from
    }

    /// Whether the level of `lod` grows shrubs
    /// ([`TreesConfig::no_shrubs_from_lod`]).
    pub fn shrubs(&self, lod: u8) -> bool {
        self.no_shrubs_from == 0 || lod < self.no_shrubs_from
    }

    /// The tallest plant over its ground and the farthest reach from its
    /// trunk at `lod`, metres: the coarse stands' doubled crowns reach
    /// twice as far, and stand that much higher at most.
    pub fn extent_at(&self, lod: u8) -> (f32, f32) {
        if self.coarse_stands(lod) {
            (self.max_height + self.reach, 2.0 * self.reach)
        } else {
            (self.max_height, self.reach)
        }
    }

    /// The materials the species write.
    pub fn materials(&self) -> Vec<u8> {
        let mut v: Vec<u8> = self.species.iter().flat_map(|s| s.materials()).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// A species (of the shrubs, or of the trees) for a plant at
    /// `(x, z)` with ground `y`: the biome there (dithered by `h`), then
    /// a draw by the species' weights for it, steered by the species
    /// noise so that neighbours tend to be of one species. `None` where
    /// no species grows.
    pub fn pick(&self, t: &Terrain, x: f32, z: f32, y: f32, h: u32, shrub: bool) -> Option<usize> {
        let site = fit::Site {
            x,
            z,
            y,
            slope: 0.0,
            waterside: false,
        };
        self.pick_in(t, &site, h, shrub).map(|(i, _)| i)
    }

    /// [`TreeSet::pick`] at `site` (its slope and the waterside strip
    /// read too) and the biome (an index of the table) it drew.
    fn pick_in(
        &self,
        t: &Terrain,
        site: &fit::Site,
        h: u32,
        shrub: bool,
    ) -> Option<(usize, usize)> {
        let (x, z, y) = (site.x, site.z, site.y);
        let biome = t.biomes.as_deref().map_or(0, |b| {
            b.at(&t.fields, x, z, y).pick(next(h ^ 0x51ED_270B)) as usize
        });
        let list = if shrub { &self.shrubs } else { &self.trees };
        // The biome's weights (and in the waterside strip the species'
        // waterside weights) times the species' fit there.
        let moisture = match t.biomes.as_deref() {
            Some(b) if self.reads_moisture() => b.climate(x, z, y, t.fields.sea_level).m,
            _ => 0.0,
        };
        let mut weights = [0.0f32; 64];
        let mut total = 0.0;
        for (k, &i) in list.iter().enumerate() {
            let w = &self.species[i].biome_weights;
            let mut w = w.get(biome).or(w.first()).copied().unwrap_or(0) as f32;
            if site.waterside {
                w += self.fits[i].waterside;
            }
            if w > 0.0 {
                weights[k] = w * self.fit(t, i, site, moisture);
                total += weights[k];
            }
        }
        if total <= 0.0 {
            return None;
        }
        // The stand noise is centred (most of it near 0.5), so it picks
        // the species through a fractional band: a stand keeps one
        // species, and every species of the list gets its share.
        let stand = 0.5 + 0.5 * t.fields.species(x, z);
        let v = 2.5 * stand + 0.25 * unit(next(h ^ 0x2545_F491));
        let u = (v - libm::floorf(v)).clamp(0.0, 0.9999);
        let mut acc = u * total;
        for (k, &i) in list.iter().enumerate() {
            acc -= weights[k];
            if acc < 0.0 && weights[k] > 0.0 {
                return Some((i, biome));
            }
        }
        list.iter()
            .zip(&weights)
            .rev()
            .find(|(_, w)| **w > 0.0)
            .map(|(&i, _)| (i, biome))
    }
}

/// One tree or shrub, fully determined by its grid cell.
#[derive(Debug, Clone, PartialEq)]
pub struct Tree {
    /// Grid cell (in the tree or the shrub grid, see `shrub`).
    pub cell: (i32, i32),
    /// On the shrub grid.
    pub shrub: bool,
    /// Index of its species in the stage's table.
    pub species: u8,
    /// Its species' skeleton kind.
    pub kind: TreeKind,
    /// Its canopy style.
    pub style: LeafStyle,
    /// Trunk base on the terrain surface (metres).
    pub base: Vec3,
    /// Trunk height (metres, 0 for shrubs).
    pub trunk_height: f32,
    /// Trunk radius at the base, above the root flare (metres).
    pub trunk_radius: f32,
    /// Trunk radius at the top (metres).
    pub top_radius: f32,
    /// Limbs and branches.
    pub limbs: Vec<Limb>,
    /// One-voxel twigs (start, end).
    pub twigs: Vec<(Vec3, Vec3)>,
    /// Leaf plates and clumps (`leaves` style).
    pub leaves: Vec<Leaf>,
    /// Leaf ellipsoids (`bush` style).
    pub blobs: Vec<Blob>,
    /// Spheres cut out of the bush crown (xyz centre, w radius).
    pub voids: Vec<Vec4>,
    /// Conifer canopy (`bush` style).
    pub cone: Option<Cone>,
    /// The bush style's leaf material.
    pub leaf_material: u8,
    /// Trunk and branch material.
    pub wood: u8,
    /// Seed of the bush style's edge erosion.
    pub noise: u32,
    /// Hanging strands (vines, a willow's curtains).
    pub vines: Vec<Vine>,
    /// Solid dome caps (giant mushrooms).
    pub domes: Vec<Dome>,
    lo: Vec3,
    hi: Vec3,
}

/// A strand hanging from `top`, `len` metres long.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vine {
    /// Where it hangs from, metres.
    pub top: Vec3,
    /// Its length, metres.
    pub len: f32,
    /// Material.
    pub material: u8,
}

/// A mushroom's cap: half an ellipsoid over `c` (radius `r`, height
/// `h`), spotted on top, gills underneath.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dome {
    /// Centre of its base, metres.
    pub c: Vec3,
    /// Radius, metres.
    pub r: f32,
    /// Height, metres.
    pub h: f32,
    /// The cap's material.
    pub cap: u8,
    /// The spots' material.
    pub spots: u8,
    /// The gills' material.
    pub gills: u8,
}

impl Tree {
    /// Grow the tree of `species` standing at `base` from hash `shape`
    /// from the species' plain ranges, size classes ignored (the
    /// islands' trees).
    pub fn grow_species(
        set: &TreeSet,
        species: usize,
        base: Vec3,
        shape: u32,
        cell: (i32, i32),
        shrub: bool,
    ) -> Tree {
        Self::grow_sized(set, species, None, base, shape, cell, shrub, 1.0)
    }

    /// [`Tree::grow_species`] for a tree at `site` (its biome's index and
    /// whether it is inside a closed stand), whose size class the
    /// biome's weights draw from a hash of `shape`. A species without
    /// classes grows from its plain ranges.
    #[allow(clippy::too_many_arguments)] // reason: the cell's draws and the coarse stands' crown
    pub fn grow_sized(
        set: &TreeSet,
        species: usize,
        site: Option<(usize, bool)>,
        base: Vec3,
        shape: u32,
        cell: (i32, i32),
        shrub: bool,
        crown: f32,
    ) -> Tree {
        let sp = &set.species[species.min(set.species.len() - 1)];
        let sized;
        let grown;
        let scale = |n: u32, f: f32| ((n as f32 * f).round() as u32).max(1);
        let class =
            site.and_then(|(biome, closed)| sp.size_class(biome, closed, next(shape ^ SIZE_SALT)));
        let sp = match class {
            Some(z) => {
                let u = unit(next(next(shape ^ SIZE_SALT)));
                let f = z.height.0 + (z.height.1 - z.height.0) * u;
                sized = Species {
                    height: (sp.height.0 * f, sp.height.1 * f),
                    trunk: (sp.trunk.0 * z.trunk, sp.trunk.1 * z.trunk),
                    crown: (sp.crown.0 * z.crown, sp.crown.1 * z.crown),
                    branches: (scale(sp.branches.0, z.crown), scale(sp.branches.1, z.crown)),
                    cluster: (scale(sp.cluster.0, z.leaf), scale(sp.cluster.1, z.leaf)),
                    ..sp.clone()
                };
                &sized
            }
            None => sp,
        };
        // The coarse stands' trees: the crown and its branches `crown`
        // times, as a size class would.
        let sp = if crown == 1.0 {
            sp
        } else {
            grown = Species {
                crown: (sp.crown.0 * crown, sp.crown.1 * crown),
                branches: (scale(sp.branches.0, crown), scale(sp.branches.1, crown)),
                ..sp.clone()
            };
            &grown
        };
        let mut rng = Rng(shape);
        let mut t = Tree {
            cell,
            shrub,
            species: species as u8,
            kind: sp.kind,
            style: sp.style,
            base,
            trunk_height: 0.0,
            trunk_radius: 0.0,
            top_radius: 0.0,
            limbs: Vec::new(),
            twigs: Vec::new(),
            leaves: Vec::new(),
            blobs: Vec::new(),
            voids: Vec::new(),
            cone: None,
            leaf_material: sp.leaf_material(next(shape ^ TREE_SALT)),
            wood: sp.wood,
            noise: next(shape ^ SHRUB_SALT),
            vines: Vec::new(),
            domes: Vec::new(),
            lo: base,
            hi: base,
        };
        t.grow(sp, &mut rng);
        t.bound();
        t
    }

    /// Compute the bounds from the parts.
    fn bound(&mut self) {
        let b = self.base;
        let mut lo = b - Vec3::new(1.0, 0.8, 1.0);
        let mut hi = b + Vec3::new(1.0, self.trunk_height + 0.3, 1.0);
        for l in &self.limbs {
            let r = l.ra.max(l.rb);
            lo = lo.min(l.a.min(l.b) - r);
            hi = hi.max(l.a.max(l.b) + r);
        }
        for (a, c) in &self.twigs {
            lo = lo.min(a.min(*c));
            hi = hi.max(a.max(*c));
        }
        for l in &self.leaves {
            let (a, c) = l.aabb(0.0);
            lo = lo.min(a);
            hi = hi.max(c);
        }
        for bl in &self.blobs {
            let e = bl.r * MAX_LEAF_SCALE;
            lo = lo.min(bl.c - e);
            hi = hi.max(bl.c + e);
        }
        if let Some(c) = &self.cone {
            let r = c.radius * MAX_LEAF_SCALE;
            lo = lo.min(Vec3::new(b.x - r, c.y0, b.z - r));
            hi = hi.max(Vec3::new(b.x + r, c.y1, b.z + r));
        }
        for v in &self.vines {
            lo = lo.min(v.top - Vec3::new(0.0, v.len, 0.0));
            hi = hi.max(v.top);
        }
        for d in &self.domes {
            lo = lo.min(d.c - Vec3::new(d.r, 0.2 * d.h, d.r));
            hi = hi.max(d.c + Vec3::new(d.r, d.h, d.r));
        }
        self.lo = lo - PAD;
        self.hi = hi + PAD;
    }

    /// Conservative world-space bounds (metres) at every level.
    pub fn aabb(&self) -> (Vec3, Vec3) {
        (self.lo, self.hi)
    }

    /// The tree in tree-grid cell `(cx, cz)`, if any.
    pub fn for_cell(t: &Terrain, set: &TreeSet, cx: i32, cz: i32) -> Option<Tree> {
        let cell = set.tree_cell;
        let h0 = hash2(t.seed ^ TREE_SALT, cx, cz);
        let h1 = next(h0);
        let h2 = next(h1);
        let x = (cx as f32 + 0.15 + 0.7 * unit(h0)) * cell;
        let z = (cz as f32 + 0.15 + 0.7 * unit(h1)) * cell;
        if t.plant_caps.no_tree(t, set, x, z, unit(h2)) {
            return None;
        }
        // The chance before the slope: the slope takes four more height
        // samples, and most cells fail the chance.
        let y = t.fields.height(x, z);
        let (open, closed, stand) = t.tree_chance_at(x, z, y);
        // With a stand grid the closed stands are its: this grid thins
        // out towards them.
        let chance = if set.stand_cell > 0.0 {
            open * (1.0 - stand)
        } else {
            open + (closed - open) * stand
        };
        let open = set.open_ground(t, x, z);
        let (strip, floor) = set.clearings.waterside;
        if unit(h2) >= chance.max(floor) * open {
            return None;
        }
        let (slope, surface) = slope_surface(&t.fields, &t.strata, x, z, y);
        if slope > 0.6 || !t.strata.is_soil(surface) {
            return None;
        }
        // The waterside strip: riparian species, and a floor under the
        // chance.
        let waterside = strip > 0.0 && t.near_water(x, z, strip);
        if !waterside && unit(h2) >= chance * open {
            return None;
        }
        let site = fit::Site {
            x,
            z,
            y,
            slope,
            waterside,
        };
        let (species, biome) = set.pick_in(t, &site, h2, false)?;
        Some(Self::grow_sized(
            set,
            species,
            Some((biome, stand > 0.5)),
            Vec3::new(x, y, z),
            next(h2),
            (cx, cz),
            false,
            1.0,
        ))
    }

    /// The tree in cell `(cx, cz)` of the closed stands' grid, if any:
    /// only inside a stand. Its trees sit nearer their cell's centre than
    /// the tree grid's (crowns that touch need an even spacing).
    pub fn stand_for_cell(t: &Terrain, set: &TreeSet, cx: i32, cz: i32) -> Option<Tree> {
        Self::stand_in_grid(t, set, cx, cz, false)
    }

    /// The tree in cell `(cx, cz)` of the closed stands' grid, or with
    /// `coarse` of the coarse stands' grid (twice the cell, twice the
    /// crown; [`TreesConfig::coarse_stands_from_lod`]).
    pub(crate) fn stand_in_grid(
        t: &Terrain,
        set: &TreeSet,
        cx: i32,
        cz: i32,
        coarse: bool,
    ) -> Option<Tree> {
        let (cell, salt, crown) = if coarse {
            (2.0 * set.stand_cell, COARSE_STAND_SALT, 2.0)
        } else {
            (set.stand_cell, STAND_SALT, 1.0)
        };
        let h0 = hash2(t.seed ^ salt, cx, cz);
        let h1 = next(h0);
        let h2 = next(h1);
        let x = (cx as f32 + 0.25 + 0.5 * unit(h0)) * cell;
        let z = (cz as f32 + 0.25 + 0.5 * unit(h1)) * cell;
        if t.plant_caps.no_stand_tree(t, set, x, z, unit(h2)) {
            return None;
        }
        let y = t.fields.height(x, z);
        let (_, closed, stand) = t.tree_chance_at(x, z, y);
        if stand <= 0.5 || unit(h2) >= closed * set.open_ground(t, x, z) {
            return None;
        }
        let (slope, surface) = slope_surface(&t.fields, &t.strata, x, z, y);
        if slope > 0.6 || !t.strata.is_soil(surface) {
            return None;
        }
        let strip = set.clearings.waterside.0;
        let site = fit::Site {
            x,
            z,
            y,
            slope,
            waterside: strip > 0.0 && t.near_water(x, z, strip),
        };
        let (species, biome) = set.pick_in(t, &site, h2, false)?;
        Some(Self::grow_sized(
            set,
            species,
            Some((biome, true)),
            Vec3::new(x, y, z),
            next(h2),
            (cx, cz),
            false,
            crown,
        ))
    }

    /// The shrub in shrub-grid cell `(cx, cz)`, if any.
    pub fn shrub_for_cell(t: &Terrain, set: &TreeSet, cx: i32, cz: i32) -> Option<Tree> {
        let cell = set.shrub_cell;
        let h0 = hash2(t.seed ^ SHRUB_SALT, cx, cz);
        let h1 = next(h0);
        let h2 = next(h1);
        let x = (cx as f32 + 0.15 + 0.7 * unit(h0)) * cell;
        let z = (cz as f32 + 0.15 + 0.7 * unit(h1)) * cell;
        if t.plant_caps.no_shrub(t, x, z, unit(h2)) {
            return None;
        }
        let y = t.fields.height(x, z);
        // Undergrowth in forests, a few bushes in the open.
        if unit(h2) >= t.shrubs_at(x, z, y) {
            return None;
        }
        let (slope, surface) = slope_surface(&t.fields, &t.strata, x, z, y);
        if slope > 0.8 || !t.strata.is_soil(surface) {
            return None;
        }
        let site = fit::Site {
            x,
            z,
            y,
            slope,
            waterside: false,
        };
        let (species, biome) = set.pick_in(t, &site, h2, true)?;
        Some(Self::grow_sized(
            set,
            species,
            Some((biome, false)),
            Vec3::new(x, y, z),
            next(h2),
            (cx, cz),
            true,
            1.0,
        ))
    }

    /// Rasterise into the chunk `rs` at `lod` (`set` holds the leaf
    /// outlines). Leaves fill only air; wood overwrites. Coarser levels
    /// grow the leaves and inflate thin wood so they stay visible
    /// (any-rule in spirit), drop the twigs and the canopy holes.
    pub fn rasterize(&self, rs: &mut Raster<'_>, lod: u8, set: &TreeSet) {
        let chunk_lo = rs.base.as_vec3() * rs.vs;
        let chunk_hi = chunk_lo + 64.0 * rs.vs;
        if self.hi.cmplt(chunk_lo).any() || self.lo.cmpgt(chunk_hi).any() {
            return;
        }
        let wood_inflate = if lod > 0 { 0.5 * rs.vs } else { 0.0 };
        match self.style {
            LeafStyle::Bush => {
                let style = CanopyErosion::for_lod(lod, rs.vs);
                let voids: &[Vec4] = if lod <= 1 { &self.voids } else { &[] };
                if let Some(c) = &self.cone {
                    rs.cone(
                        self.base.x,
                        self.base.z,
                        c,
                        self.leaf_material,
                        self.noise,
                        &style,
                    );
                }
                for b in &self.blobs {
                    rs.blob(b, self.leaf_material, self.noise, &style, voids);
                }
            }
            LeafStyle::Leaves => {
                let mask = &set.masks[(self.species as usize).min(set.masks.len() - 1)];
                let clump = set.species[self.species as usize].shape == LeafShape::Clump;
                let inflate = match lod {
                    0 => 0.0,
                    1 => 0.25 * rs.vs,
                    _ => 0.5 * rs.vs,
                };
                for l in &self.leaves {
                    let (a, b) = l.aabb(inflate + rs.vs);
                    if b.cmplt(chunk_lo).any() || a.cmpgt(chunk_hi).any() {
                        continue;
                    }
                    if clump {
                        rs.clump(l, inflate, lod <= 1);
                    } else {
                        rs.plate(l, mask, inflate);
                    }
                }
            }
        }
        if self.trunk_height > 0.0 {
            rs.trunk(
                self.base,
                self.trunk_height,
                self.trunk_radius,
                self.top_radius,
                self.wood,
                wood_inflate,
            );
        }
        for l in &self.limbs {
            if l.ra.max(l.rb) + wood_inflate < 0.5 * rs.vs {
                rs.line(l.a, l.b, self.wood);
            } else {
                rs.limb(l, self.wood, wood_inflate);
            }
        }
        if lod <= 1 {
            for &(a, b) in &self.twigs {
                rs.line(a, b, self.wood);
            }
            for v in &self.vines {
                rs.strand(v.top, v.len, v.material);
            }
        }
        for d in &self.domes {
            rs.dome(d);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_respect_reach_and_height_and_every_species_grows() {
        let g = crate::testutil::world_pipeline(7);
        let t = g.terrain();
        let set = t.trees.as_deref().expect("a trees stage");
        let mut seen = vec![0usize; set.species.len()];
        // The shrub grid's cells are half the size: twice the range
        // covers the same ground.
        for cz in -320..320 {
            for cx in -320..320 {
                let tree = (cx % 2 == 0 && cz % 2 == 0)
                    .then(|| Tree::for_cell(t, set, cx / 2, cz / 2))
                    .flatten();
                let plants = [tree, Tree::shrub_for_cell(t, set, cx, cz)];
                for tree in plants.into_iter().flatten() {
                    seen[tree.species as usize] += 1;
                    let (lo, hi) = tree.aabb();
                    let reach = if tree.shrub { SHRUB_REACH } else { TREE_REACH };
                    let b = tree.base;
                    assert!(
                        lo.x >= b.x - reach && hi.x <= b.x + reach,
                        "{:?}",
                        tree.cell
                    );
                    assert!(
                        lo.z >= b.z - reach && hi.z <= b.z + reach,
                        "{:?} {} shrub {} {} {}",
                        tree.cell,
                        set.species[tree.species as usize].name,
                        tree.shrub,
                        lo.z - b.z,
                        hi.z - b.z
                    );
                    assert!(hi.y <= b.y + TREE_MAX_HEIGHT, "{:?}", tree.cell);
                }
            }
        }
        assert!(seen.iter().all(|&n| n > 2), "every species grows: {seen:?}");
    }
}
