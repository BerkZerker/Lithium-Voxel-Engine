//! The tree species table:
//! `[[stage.species]]` in the `trees` stage of `generator.toml`. Every
//! species is content: its skeleton kind, its leaf style and shape, leaf
//! size and cluster size, leaf and wood materials, colour variation,
//! sizes and the biomes it grows in.

use std::collections::BTreeMap;

use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use crate::registry::GenError;

/// How a species' skeleton grows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TreeKind {
    /// A trunk forking into limbs, branches and twigs under a round crown.
    #[default]
    Broadleaf,
    /// A straight trunk with whorls of drooping branches, tapering crown.
    Conifer,
    /// A low bush of a few stems from the ground, on the shrub grid.
    Shrub,
    /// A leaning, curving trunk with a crown of arching fronds.
    Palm,
    /// An upright column with a few upturned arms, flowers on the tips
    /// (its wood is the cactus, its leaves the flowers).
    Cactus,
    /// A stem under a dome cap: the leaf materials are the cap and its
    /// spots, the wood the stem and the gills.
    Mushroom,
}

/// How a species' canopy is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeafStyle {
    /// Flat lobed leaf plates, one voxel thick, in clusters on the twigs.
    #[default]
    Leaves,
    /// Noise-eroded ellipsoids with holes in their shell (or a tiered
    /// cone for conifers).
    Bush,
}

/// The outline of a leaf plate (`leaves` style).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeafShape {
    /// Five pointed lobes from the stem (maple).
    Maple5,
    /// An oval with rounded wavy lobes along its sides (oak).
    #[default]
    Oak,
    /// A round leaf with a pointed tip.
    Round,
    /// A narrow lance (willow, birch).
    Long,
    /// A spray of one-voxel needles in rows along a rib (conifers).
    Needles,
    /// A round clump of single voxels with a dithered edge (the 2020
    /// "pom-pom" canopies).
    Clump,
    /// A long frond, a rib with leaflets to both sides (palms, ferns).
    Frond,
}

/// One size class of a species (`[[stage.species.size]]`): a sapling, a
/// young tree, a mature one, a veteran or an emergent. Each tree of a
/// species with classes draws its class from a hash of its own cell, so a
/// stand holds trees of every age; a species without classes grows
/// exactly as before.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SizeClassConfig {
    /// Its name.
    pub name: String,
    /// Weight among the species' classes in open woodland and anywhere
    /// outside the biomes' stands.
    pub weight: u32,
    /// Weight inside closed stands (absent: `weight`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_weight: Option<u32>,
    /// Smallest and largest height factor, per mille, on the height the
    /// species' own range gives the tree.
    pub height_permille: [u32; 2],
    /// Factor on the trunk radius, per mille.
    pub trunk_permille: u32,
    /// Factor on the crown radius, per mille; the main limbs grow in step
    /// with it.
    pub crown_permille: u32,
    /// Factor on the leaves of a cluster, per mille: a dense crown
    /// closes the canopy without more trees.
    pub leaf_permille: u32,
    /// Weight per biome name, in place of `weight` and `closed_weight`
    /// (a biome not listed keeps them).
    pub biomes: BTreeMap<String, u32>,
}

impl Default for SizeClassConfig {
    fn default() -> Self {
        Self {
            name: "mature".into(),
            weight: 1,
            closed_weight: None,
            height_permille: [1000, 1000],
            trunk_permille: 1000,
            crown_permille: 1000,
            leaf_permille: 1000,
            biomes: BTreeMap::new(),
        }
    }
}

/// One species (`[[stage.species]]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpeciesConfig {
    /// Its name.
    pub name: String,
    /// The skeleton.
    pub kind: TreeKind,
    /// The canopy style.
    pub leaf_style: LeafStyle,
    /// The leaf outline (`leaves` style).
    pub leaf_shape: LeafShape,
    /// Smallest and largest leaf, voxels across at level 0 (a clump's
    /// diameter).
    pub leaf_size_vox: [u32; 2],
    /// Fewest and most leaves in a cluster at a twig's end.
    pub cluster_size: [u32; 2],
    /// Leaf material variants (2-3: each leaf takes one, by its hash).
    pub leaf_materials: Vec<String>,
    /// Share of leaves taking a variant other than the first, per mille
    /// (0: one colour; 1000: the variants evenly; with the materials'
    /// per-voxel `variation`, a leaf's value and hue spread).
    pub colour_variation_permille: u32,
    /// Trunk and branch material.
    pub wood: String,
    /// Shortest and tallest tree, centimetres.
    pub height_cm: [u32; 2],
    /// Trunk radius at the base, centimetres (4-12 voxels wide trunks:
    /// 12-38 cm).
    pub trunk_radius_cm: [u32; 2],
    /// Crown radius, centimetres.
    pub crown_radius_cm: [u32; 2],
    /// Fewest and most main limbs (whorls for a conifer, stems for a
    /// shrub).
    pub branches: [u32; 2],
    /// Twigs per branch end (the leaf clusters sit on them).
    pub twigs: [u32; 2],
    /// Weight per biome name (a biome not listed: 0).
    pub biomes: BTreeMap<String, u32>,
    /// Vertical scale of a broadleaf crown, per mille (350: the flat
    /// top of an acacia; 1600: a columnar poplar).
    pub crown_squash_permille: u32,
    /// Share of a broadleaf's twigs that drop a hanging strand, per mille
    /// (jungle vines, a willow's curtains).
    pub vines_permille: u32,
    /// Shortest and longest strand, centimetres.
    pub vine_length_cm: [u32; 2],
    /// The strands' material (empty: the leaves').
    pub vine: String,
    /// No leaves: a dead tree's bare branches.
    pub bare: bool,
    /// Grows on the shrub grid (low plants of any kind: small mushrooms,
    /// ferns); shrubs always do.
    pub shrub_grid: bool,
    /// Size classes (`[[stage.species.size]]`); none: every tree draws
    /// its size from the ranges above.
    #[serde(rename = "size")]
    pub sizes: Vec<SizeClassConfig>,
    /// The ground over the sea where it grows, centimetres, faded over 10
    /// m at both ends (a tree line; the default: anywhere).
    pub altitude_cm: [i32; 2],
    /// How strongly it gathers in groves, per mille: inside a grove (a
    /// slow noise of its own, the trees stage's `grove_wavelength_m`) its
    /// weight is up to `1 + 6 x` this times higher.
    pub grove_permille: u32,
    /// The slope (rise over run, per mille) it grows on, faded over 0.05
    /// at both ends (the default: any).
    pub slope_permille: [u32; 2],
    /// The climate's moisture it grows in, per mille, faded over 0.05 at
    /// both ends (the default: any): willows in the wet end of a biome,
    /// pines in its dry end.
    pub moisture_permille: [i32; 2],
    /// Its weight in the trees stage's waterside strip (`waterside_m`
    /// from a lake's or a river's bank), added to its biome weight in
    /// any biome, in the units of `biomes` (0: none): a riparian strip
    /// of willows.
    pub waterside_weight: u32,
}

impl Default for SpeciesConfig {
    fn default() -> Self {
        Self {
            name: "oak".into(),
            kind: TreeKind::Broadleaf,
            leaf_style: LeafStyle::Leaves,
            leaf_shape: LeafShape::Oak,
            leaf_size_vox: [10, 20],
            cluster_size: [6, 9],
            leaf_materials: vec!["leaves".into()],
            colour_variation_permille: 600,
            wood: "wood".into(),
            height_cm: [750, 1150],
            trunk_radius_cm: [18, 32],
            crown_radius_cm: [360, 480],
            branches: [6, 8],
            twigs: [3, 5],
            biomes: BTreeMap::new(),
            crown_squash_permille: 1000,
            vines_permille: 0,
            vine_length_cm: [100, 300],
            vine: String::new(),
            bare: false,
            shrub_grid: false,
            sizes: Vec::new(),
            altitude_cm: [-100_000, 100_000],
            grove_permille: 0,
            slope_permille: [0, 100_000],
            moisture_permille: [-1000, 1000],
            waterside_weight: 0,
        }
    }
}

/// Most size classes a species holds.
pub const MAX_SIZE_CLASSES: usize = 8;

/// Most leaf materials a species holds.
pub const MAX_LEAF_MATERIALS: usize = 4;

/// A species resolved against a material table: ids and metres.
#[derive(Debug, Clone, PartialEq)]
pub struct Species {
    /// Its name.
    pub name: String,
    /// Skeleton kind.
    pub kind: TreeKind,
    /// Canopy style.
    pub style: LeafStyle,
    /// Leaf outline.
    pub shape: LeafShape,
    /// Leaf size range, metres across.
    pub leaf_size: (f32, f32),
    /// Leaves per cluster.
    pub cluster: (u32, u32),
    /// Leaf material ids.
    pub leaves: [u8; MAX_LEAF_MATERIALS],
    /// Leaf materials in use.
    pub leaf_count: usize,
    /// Share of leaves off the first material.
    pub variation: f32,
    /// Wood material id.
    pub wood: u8,
    /// Height range, metres.
    pub height: (f32, f32),
    /// Trunk radius range, metres.
    pub trunk: (f32, f32),
    /// Crown radius range, metres.
    pub crown: (f32, f32),
    /// Main limbs.
    pub branches: (u32, u32),
    /// Twigs per branch end.
    pub twigs: (u32, u32),
    /// Weight per biome of the table (by biome index).
    pub biome_weights: Vec<u32>,
    /// Vertical scale of a broadleaf crown.
    pub squash: f32,
    /// Share of twigs with a hanging strand.
    pub vines: f32,
    /// Strand length range, metres.
    pub vine_length: (f32, f32),
    /// Strand material (a leaf material by default).
    pub vine: u8,
    /// No leaves.
    pub bare: bool,
    /// Grows on the shrub grid.
    pub shrub_grid: bool,
    /// Size classes (none: the plain ranges).
    pub sizes: Vec<SizeClass>,
}

/// A [`SizeClassConfig`] resolved: factors and weights per biome of the
/// table.
#[derive(Debug, Clone, PartialEq)]
pub struct SizeClass {
    /// Height factor range.
    pub height: (f32, f32),
    /// Trunk radius factor.
    pub trunk: f32,
    /// Crown radius factor.
    pub crown: f32,
    /// Factor on the leaves of a cluster.
    pub leaf: f32,
    /// Weight outside and inside closed stands, per biome of the table.
    pub weights: Vec<(u32, u32)>,
}

impl Species {
    /// Resolve `c` against `materials`; `biomes` names the biome table's
    /// entries in order (none: every species weighs 1 everywhere).
    pub fn resolve(
        c: &SpeciesConfig,
        materials: &MaterialRegistry,
        biomes: &[String],
    ) -> Result<Self, GenError> {
        let id = |name: &str| {
            materials
                .id_of(name)
                .ok_or_else(|| GenError::UnknownMaterial {
                    stage: "trees".into(),
                    material: name.into(),
                })
        };
        let invalid = |reason: String| GenError::Invalid {
            stage: "trees".into(),
            reason: format!("species {:?}: {reason}", c.name),
        };
        if c.leaf_materials.is_empty() || c.leaf_materials.len() > MAX_LEAF_MATERIALS {
            return Err(invalid(format!("1 to {MAX_LEAF_MATERIALS} leaf materials")));
        }
        let ordered = |r: [u32; 2], what: &str| {
            if r[0] > r[1] {
                Err(invalid(format!("{what}: the first value is the smaller")))
            } else {
                Ok(())
            }
        };
        ordered(c.leaf_size_vox, "leaf_size_vox")?;
        ordered(c.cluster_size, "cluster_size")?;
        ordered(c.height_cm, "height_cm")?;
        ordered(c.trunk_radius_cm, "trunk_radius_cm")?;
        ordered(c.crown_radius_cm, "crown_radius_cm")?;
        ordered(c.branches, "branches")?;
        ordered(c.twigs, "twigs")?;
        ordered(c.vine_length_cm, "vine_length_cm")?;
        if c.height_cm[1] > 1600 || c.crown_radius_cm[1] > 500 {
            return Err(invalid(
                "at most 16 m tall and 5 m of crown radius (the trees' reach)".into(),
            ));
        }
        if c.sizes.len() > MAX_SIZE_CLASSES {
            return Err(invalid(format!("at most {MAX_SIZE_CLASSES} size classes")));
        }
        for z in &c.sizes {
            if z.height_permille[0] > z.height_permille[1] {
                return Err(invalid(format!(
                    "size {:?}: height_permille's first value is the smaller",
                    z.name
                )));
            }
            let ok = |v: u32| (50..=4000).contains(&v);
            if !z.height_permille.iter().all(|&v| ok(v))
                || !ok(z.trunk_permille)
                || !ok(z.crown_permille)
                || !ok(z.leaf_permille)
            {
                return Err(invalid(format!(
                    "size {:?}: factors from 50 to 4000 per mille",
                    z.name
                )));
            }
        }
        let mut leaves = [0u8; MAX_LEAF_MATERIALS];
        for (slot, m) in leaves.iter_mut().zip(&c.leaf_materials) {
            *slot = id(m)?;
        }
        let m = |v: u32| v as f32 / 100.0;
        let vox = 1.0 / 16.0;
        Ok(Self {
            name: c.name.clone(),
            kind: c.kind,
            style: c.leaf_style,
            shape: c.leaf_shape,
            leaf_size: (
                c.leaf_size_vox[0].max(1) as f32 * vox,
                c.leaf_size_vox[1].max(1) as f32 * vox,
            ),
            cluster: (c.cluster_size[0].max(1), c.cluster_size[1].max(1)),
            leaves,
            leaf_count: c.leaf_materials.len(),
            variation: c.colour_variation_permille.min(1000) as f32 / 1000.0,
            wood: id(&c.wood)?,
            height: (m(c.height_cm[0]), m(c.height_cm[1])),
            trunk: (m(c.trunk_radius_cm[0]), m(c.trunk_radius_cm[1])),
            crown: (m(c.crown_radius_cm[0]), m(c.crown_radius_cm[1])),
            branches: (c.branches[0].max(1), c.branches[1].max(1)),
            twigs: (c.twigs[0], c.twigs[1]),
            biome_weights: if biomes.is_empty() {
                vec![1]
            } else {
                biomes
                    .iter()
                    .map(|b| c.biomes.get(b).copied().unwrap_or(0))
                    .collect()
            },
            squash: c.crown_squash_permille.clamp(100, 3000) as f32 / 1000.0,
            vines: c.vines_permille.min(1000) as f32 / 1000.0,
            vine_length: (m(c.vine_length_cm[0]), m(c.vine_length_cm[1])),
            vine: if c.vine.is_empty() {
                leaves[0]
            } else {
                id(&c.vine)?
            },
            bare: c.bare,
            shrub_grid: c.shrub_grid || c.kind == TreeKind::Shrub,
            sizes: Self::resolve_sizes(&c.sizes, biomes),
        })
    }

    fn resolve_sizes(sizes: &[SizeClassConfig], biomes: &[String]) -> Vec<SizeClass> {
        let f = |v: u32| v as f32 / 1000.0;
        sizes
            .iter()
            .map(|z| SizeClass {
                height: (f(z.height_permille[0]), f(z.height_permille[1])),
                trunk: f(z.trunk_permille),
                crown: f(z.crown_permille),
                leaf: f(z.leaf_permille),
                weights: if biomes.is_empty() {
                    vec![(z.weight, z.closed_weight.unwrap_or(z.weight))]
                } else {
                    biomes
                        .iter()
                        .map(|b| match z.biomes.get(b) {
                            Some(&w) => (w, w),
                            None => (z.weight, z.closed_weight.unwrap_or(z.weight)),
                        })
                        .collect()
                },
            })
            .collect()
    }

    /// The same species with the size weights of the biomes `names`.
    pub(super) fn with_biomes(&mut self, c: &SpeciesConfig, names: &[String]) {
        self.sizes = Self::resolve_sizes(&c.sizes, names);
    }

    /// The size class of a tree whose hash is `h`, in the biome with
    /// index `biome` (`closed`: inside a closed stand): by the classes'
    /// weights. `None` without classes or where every weight is 0.
    pub fn size_class(&self, biome: usize, closed: bool, h: u32) -> Option<&SizeClass> {
        let w = |z: &SizeClass| {
            let &(open, shut) = z.weights.get(biome).or(z.weights.first())?;
            Some(if closed { shut } else { open })
        };
        let total: u32 = self.sizes.iter().filter_map(w).sum();
        if total == 0 {
            return None;
        }
        let mut acc = (crate::hash::unit(h) * total as f32) as u32;
        for z in &self.sizes {
            let n = w(z).unwrap_or(0);
            if acc < n {
                return Some(z);
            }
            acc -= n;
        }
        self.sizes.last()
    }

    /// The tallest a tree of the species grows and its widest crown
    /// radius, metres (the size classes' factors included).
    pub fn extent(&self) -> (f32, f32) {
        let (h, c) = self.sizes.iter().fold((1.0f32, 1.0f32), |(h, c), z| {
            (h.max(z.height.1), c.max(z.crown))
        });
        (self.height.1 * h, self.crown.1 * c)
    }

    /// The materials the species writes.
    pub fn materials(&self) -> impl Iterator<Item = u8> + '_ {
        self.leaves[..self.leaf_count]
            .iter()
            .copied()
            .chain([self.wood, self.vine])
    }

    /// The leaf material of a leaf whose hash is `h`.
    #[inline]
    pub fn leaf_material(&self, h: u32) -> u8 {
        let n = self.leaf_count;
        let u = crate::hash::unit(h);
        // Each variant other than the first takes `variation / n` of the
        // leaves (at 1 every variant takes the same share).
        let step = self.variation / n as f32;
        if n <= 1 || step <= 0.0 || u >= step * (n - 1) as f32 {
            return self.leaves[0];
        }
        self.leaves[(1 + (u / step) as usize).min(n - 1)]
    }
}
