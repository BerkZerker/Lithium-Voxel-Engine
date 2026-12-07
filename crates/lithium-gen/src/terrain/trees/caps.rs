//! Upper bounds of the plant grids' chances. Nineteen cells in twenty
//! hold no plant, and a cell's ground costs five height samples before
//! its chance is known. These bounds need only the cell's hash and two
//! cheap noises, so most empty cells are turned away first. A bound never
//! rejects a cell the full test keeps, so the world is the same.

use super::super::Terrain;
use super::super::biomes::BiomeTable;
use super::TreeSet;

/// Covers the rounding of a two-biome blend (an ulp or two over the
/// larger value) and of the stand lerp.
const SLACK: f32 = 1.001;

/// The largest per-biome plant densities, with [`SLACK`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct PlantCaps {
    trees: f32,
    stand_trees: f32,
    stand_share: f32,
    shrubs: f32,
}

impl PlantCaps {
    /// Caps that turn no cell away.
    #[cfg(test)]
    pub(crate) const OPEN: Self = Self {
        trees: f32::INFINITY,
        stand_trees: f32::INFINITY,
        stand_share: f32::INFINITY,
        shrubs: f32::INFINITY,
    };

    /// The caps of `biomes`, or those of the plain meadow without them
    /// ([`Terrain::tree_chance_at`], [`Terrain::shrubs_at`]).
    pub(crate) fn new(biomes: Option<&BiomeTable>) -> Self {
        let Some(t) = biomes else {
            return Self {
                trees: 0.45 * SLACK,
                stand_trees: 0.45 * SLACK,
                stand_share: 0.0,
                shrubs: 0.1 * SLACK,
            };
        };
        let max = |f: fn(&super::super::biomes::Biome) -> f32| {
            t.biomes.iter().map(f).fold(0.0f32, f32::max) * SLACK
        };
        Self {
            trees: max(|b| b.trees),
            stand_trees: max(|b| b.stand_trees),
            stand_share: max(|b| b.stand_share),
            shrubs: max(|b| b.shrubs),
        }
    }

    /// Whether the tree grid's cell at `(x, z)` with hash value `u`
    /// surely holds no tree ([`super::Tree::for_cell`]).
    pub(crate) fn no_tree(&self, t: &Terrain, set: &TreeSet, x: f32, z: f32, u: f32) -> bool {
        let floor = set.clearings.waterside.1;
        let stands = set.stand_cell > 0.0;
        let most = if stands {
            self.trees
        } else {
            self.trees.max(self.stand_trees)
        };
        if u >= most.max(floor) {
            return true;
        }
        let patch = t.fields.forest_patch(x, z);
        let open = self.trees * (0.3 + 0.7 * patch);
        let chance = if stands {
            open
        } else {
            open.max(self.stand_trees * (0.75 + 0.25 * patch)) * SLACK
        };
        u >= chance.max(floor) * set.open_ground(t, x, z)
    }

    /// Whether the closed stands' grid cell at `(x, z)` with hash value
    /// `u` surely holds no tree ([`super::Tree::stand_for_cell`]).
    pub(crate) fn no_stand_tree(&self, t: &Terrain, set: &TreeSet, x: f32, z: f32, u: f32) -> bool {
        if t.biomes.is_none() || self.stand_share <= 0.0 || u >= self.stand_trees {
            return true;
        }
        // The stand weight is under a half (no stand) wherever its
        // smoothstep's argument is below 0 for the largest share.
        if t.fields.stand_noise(x, z) + (self.stand_share - 0.5) * 0.9 < -1e-3 {
            return true;
        }
        let patch = t.fields.forest_patch(x, z);
        u >= self.stand_trees * (0.75 + 0.25 * patch) * set.open_ground(t, x, z)
    }

    /// Whether the shrub grid's cell at `(x, z)` with hash value `u`
    /// surely holds no shrub ([`super::Tree::shrub_for_cell`]).
    pub(crate) fn no_shrub(&self, t: &Terrain, x: f32, z: f32, u: f32) -> bool {
        u >= self.shrubs || u >= self.shrubs * (0.4 + 0.6 * t.fields.forest_patch(x, z))
    }
}
