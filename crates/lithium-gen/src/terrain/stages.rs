//! The built-in [`GeneratorStage`]s (see [`super::StageConfig`] for their
//! parameters and the default order). Each is a thin struct over its
//! parameters; the work lives in the feature modules (`columns`, `caves`,
//! `collapse`, `flora`, `props`, `trees`, `water`), and what stages share
//! (the noise fields, sinkholes and water that other features avoid) is
//! the pipeline's [`Terrain`].

use std::any::Any;
use std::sync::Arc;

use glam::{IVec3, Vec3Swizzles};
use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;

use super::caves::{self, CaveGrid};
use super::collapse::PitGrid;
use super::columns::ColumnGrid;
use super::config::StageConfig;
use super::deep_caves::DeepCaves;
use super::field::Fields;
use super::flora::top_voxel;
use super::props::Prop;
use super::relief::ReliefConfig;
use super::strata::{StrataConfig, StrataParams};
use super::trees::Tree;
use super::water::WaterGrid;
use super::{MAX_SUBSURFACE_M, Terrain};
use crate::builder::ChunkBuilder;
use crate::pipeline::{GeneratorStage, StageCx, SurfaceAt};
use crate::registry::GenError;

pub use biomes::Biomes;
pub use cave_stage::Caves;
pub use features::{Collapse, Flora, Props, Trees, Water};
pub use landmarks::{Formations, Islands};
pub(crate) use scatter::SCATTER_SALT;
pub use scatter::Scatter;
pub use structures::Structures;
pub use underground::{Grotto, Ores};

/// The built-in stage kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinKind {
    /// `relief`.
    Relief,
    /// `strata`.
    Strata,
    /// `biomes`.
    Biomes,
    /// `caves`.
    Caves,
    /// `ores`.
    Ores,
    /// `grotto`.
    Grotto,
    /// `formations`.
    Formations,
    /// `islands`.
    Islands,
    /// `collapse`.
    Collapse,
    /// `flora`.
    Flora,
    /// `props`.
    Props,
    /// `trees`.
    Trees,
    /// `water`.
    Water,
    /// `structures`.
    Structures,
}

impl BuiltinKind {
    /// The kind's name.
    pub fn name(self) -> &'static str {
        match self {
            BuiltinKind::Relief => "relief",
            BuiltinKind::Strata => "strata",
            BuiltinKind::Biomes => "biomes",
            BuiltinKind::Caves => "caves",
            BuiltinKind::Ores => "ores",
            BuiltinKind::Grotto => "grotto",
            BuiltinKind::Formations => "formations",
            BuiltinKind::Islands => "islands",
            BuiltinKind::Collapse => "collapse",
            BuiltinKind::Flora => "flora",
            BuiltinKind::Props => "props",
            BuiltinKind::Trees => "trees",
            BuiltinKind::Water => "water",
            BuiltinKind::Structures => "structures",
        }
    }
}

/// A set of [`BuiltinKind`]s.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct KindSet(u16);

impl KindSet {
    pub(crate) fn insert(&mut self, k: BuiltinKind) {
        self.0 |= 1 << k as u16;
    }

    pub(crate) fn contains(&self, k: BuiltinKind) -> bool {
        self.0 & (1 << k as u16) != 0
    }
}

/// The built-in kind of a stage, if it is one (`scatter` may repeat, so
/// it has none).
pub(crate) fn kind_of(s: &dyn Any) -> Option<BuiltinKind> {
    Some(if s.is::<Relief>() {
        BuiltinKind::Relief
    } else if s.is::<Strata>() {
        BuiltinKind::Strata
    } else if s.is::<Biomes>() {
        BuiltinKind::Biomes
    } else if s.is::<Caves>() {
        BuiltinKind::Caves
    } else if s.is::<Ores>() {
        BuiltinKind::Ores
    } else if s.is::<Grotto>() {
        BuiltinKind::Grotto
    } else if s.is::<Formations>() {
        BuiltinKind::Formations
    } else if s.is::<Islands>() {
        BuiltinKind::Islands
    } else if s.is::<Collapse>() {
        BuiltinKind::Collapse
    } else if s.is::<Flora>() {
        BuiltinKind::Flora
    } else if s.is::<Props>() {
        BuiltinKind::Props
    } else if s.is::<Trees>() {
        BuiltinKind::Trees
    } else if s.is::<Water>() {
        BuiltinKind::Water
    } else if s.is::<Structures>() {
        BuiltinKind::Structures
    } else {
        return None;
    })
}

/// Per-thread scratch of a pipeline, kept inside the [`ChunkBuilder`].
#[derive(Default)]
pub(crate) struct Scratch {
    pub(crate) cols: ColumnGrid,
    pub(crate) caves: CaveGrid,
    pub(crate) pits: PitGrid,
    pub(crate) water: WaterGrid,
    pub(crate) trees: Vec<Arc<Tree>>,
    pub(crate) props: Vec<Prop>,
    /// The structures whose ground or parts may reach the box (the
    /// `structures` stage's bounds; trees and props avoid them).
    pub(crate) structures: Vec<Arc<super::structures::place::Structure>>,
    /// The biomes stage's climate at the column grid's points.
    pub(crate) climate: Vec<[f32; 10]>,
    /// The strata fill carved the caves inline this box.
    pub(crate) carved: bool,
    /// The cave grid holds this box's region (karst; caves only if
    /// `StageCx::carves`).
    pub(crate) cave_region: bool,
    /// The near-surface cave field can carve in this box.
    pub(crate) surface_caves: bool,
    /// The cave grid holds the deep floors' value and it carves here.
    pub(crate) deep_caves: bool,
    /// The cave grid's cell ranges are built for this box.
    pub(crate) cave_ranges: bool,
    /// Least deep value over the cave grid ([`super::deep_caves::SOLID`]
    /// when it was not sampled): the ore shell and the grotto read it.
    pub(crate) deep_min: f32,
    /// Least near-surface field value and greatest region weight over
    /// the cave grid (infinite and 0 when it was not sampled).
    pub(crate) surface_min: f32,
    pub(crate) surface_region_max: f32,
    /// The near-surface caves' columns (roof, fade, water cap), built
    /// once a box by the first stage that carves or lines a cave
    /// ([`Scratch::ensure_cave_columns`]).
    pub(crate) cave_cols: Vec<caves::CaveColumn>,
    pub(crate) cave_cols_ready: bool,
    /// The box is at a level past the caves' `max_lod` that carves only
    /// their entrances (`surface_max_lod`).
    pub(crate) caves_shallow: bool,
    /// Deepest a near-surface cave reaches below the ground, metres (the
    /// fade's end; `StageCx::carve_depth` is the band carved this box).
    pub(crate) cave_max_depth: f32,
    /// [`StageCx::scratch`] slots, by stage index.
    pub(crate) stages: Vec<Option<Box<dyn Any + Send>>>,
}

impl Scratch {
    /// Forget the last chunk's features (a stage that is not in the
    /// pipeline leaves them empty).
    pub(crate) fn reset(&mut self) {
        self.pits.clear();
        self.water.clear();
        self.trees.clear();
        self.props.clear();
        self.structures.clear();
        self.carved = false;
        self.cave_region = false;
        self.surface_caves = false;
        self.deep_caves = false;
        self.cave_ranges = false;
        self.deep_min = super::deep_caves::SOLID;
        self.surface_min = f32::INFINITY;
        self.surface_region_max = 0.0;
        self.cave_cols_ready = false;
        self.caves_shallow = false;
        self.cave_max_depth = 0.0;
    }

    /// Build the box's [`caves::CaveColumn`]s if no stage did yet (after
    /// the columns phase: they read the water's surfaces).
    pub(crate) fn ensure_cave_columns(&mut self, fields: &Fields, base: IVec3, vs: f32) {
        if !self.cave_cols_ready {
            caves::cave_columns(
                fields,
                &self.cols,
                &self.water,
                base,
                vs,
                &mut self.cave_cols,
            );
            self.cave_cols_ready = true;
        }
    }
}

/// `(name, id)` of the materials `ids` a stage resolved its names to,
/// named as `materials` (the table the stage was built against) names
/// them ([`GeneratorStage::materials`]).
pub(super) fn named(
    materials: &MaterialRegistry,
    ids: impl IntoIterator<Item = u8>,
) -> Vec<(String, u8)> {
    let mut v: Vec<(String, u8)> = ids
        .into_iter()
        .filter(|&id| id != 0)
        .map(|id| (materials.name(id).unwrap_or("?").to_owned(), id))
        .collect();
    v.sort_unstable_by_key(|(_, id)| *id);
    v.dedup();
    v
}

/// Build the stage `config` describes.
pub(crate) fn build(
    config: &StageConfig,
    materials: &MaterialRegistry,
) -> Result<Arc<dyn GeneratorStage>, GenError> {
    Ok(match config {
        StageConfig::Relief(c) => {
            c.check().map_err(|reason| GenError::Invalid {
                stage: "relief".into(),
                reason,
            })?;
            Arc::new(Relief { config: **c })
        }
        StageConfig::Strata(c) => Arc::new(Strata::new(c.clone(), materials)?),
        StageConfig::Biomes(c) => Arc::new(Biomes::new(c.clone(), materials)?),
        StageConfig::Caves(c) => Arc::new(Caves::new(c.clone(), materials)?),
        StageConfig::Ores(c) => Arc::new(Ores::new(c.clone(), materials)?),
        StageConfig::Grotto(c) => Arc::new(Grotto::new(c.clone(), materials)?),
        StageConfig::Formations(c) => Arc::new(Formations::new(c.clone(), materials)?),
        StageConfig::Islands(c) => Arc::new(Islands::new(c.clone(), materials)?),
        StageConfig::Collapse(c) => Arc::new(Collapse::new(c.clone(), materials)?),
        StageConfig::Flora(c) => Arc::new(Flora::new(c.clone(), materials)?),
        StageConfig::Props(c) => Arc::new(Props::new(c.clone(), materials)?),
        StageConfig::Trees(c) => Arc::new(Trees::new(c.clone(), materials)?),
        StageConfig::Water(c) => Arc::new(Water::new(c.clone(), materials)?),
        StageConfig::Scatter(c) => Arc::new(Scatter::new(c.clone(), materials)?),
        StageConfig::Structures(c) => Arc::new(Structures::new(c.clone(), materials)?),
    })
}

/// Widen the box's bounds by the columns' sampled heights.
fn take_heights(cx: &mut StageCx<'_>) {
    cx.h_min = cx.h_min.min(cx.s.cols.h_min);
    cx.h_max = cx.h_max.max(cx.s.cols.h_max);
    cx.top = cx.top.max(cx.h_max);
}

macro_rules! stage_common {
    ($name:literal, $config:ident) => {
        fn name(&self) -> &str {
            $name
        }

        fn hash_params(&self, h: &mut StableHasher) {
            StageConfig::$config(self.config.clone().into()).hash_params(h);
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    };
}

/// `relief`: the ground height (continents, mountains, valleys,
/// plateaus, terraces; [`super::relief`]).
#[derive(Debug, Clone)]
pub struct Relief {
    /// Parameters.
    pub config: ReliefConfig,
}

impl GeneratorStage for Relief {
    stage_common!("relief", Relief);

    fn bounds(&self, cx: &mut StageCx<'_>) {
        let t = cx.terrain;
        cx.s.cols
            .build_heights_cached(&t.fields, &t.heights, cx.lod, cx.base.xz(), cx.vs);
        take_heights(cx);
    }

    fn surface(&self, terrain: &Terrain, x: f32, z: f32, at: &mut SurfaceAt) {
        at.ground = terrain.fields.height(x, z);
    }
}

/// `strata`: surface materials by height and slope over stone, rock
/// bands on cliffs, karst in cave regions ([`super::strata`]).
#[derive(Debug, Clone)]
pub struct Strata {
    /// Parameters.
    pub config: StrataConfig,
    /// The parameters resolved against the pack's materials.
    pub params: StrataParams,
    names: Vec<(String, u8)>,
}

impl Strata {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: StrataConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let params = StrataParams::resolve(&config, materials)?;
        let names = named(materials, params.materials());
        Ok(Self {
            config,
            params,
            names,
        })
    }
}

/// Deepest drop from a cliff column to its neighbours (about slope x
/// voxel) the bands cover, metres: a steeper face, or a coarse level's
/// wide columns, shows plain rock at the foot of a column's band.
const MAX_FACE_DROP_M: f32 = 1.5;

impl GeneratorStage for Strata {
    stage_common!("strata", Strata);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn bounds(&self, cx: &mut StageCx<'_>) {
        cx.deep = Some(self.params.rock);
        cx.below = cx
            .below
            .max(MAX_SUBSURFACE_M.max(self.params.cliff_depth + 0.5 + MAX_FACE_DROP_M));
    }

    fn columns(&self, cx: &mut StageCx<'_>) {
        let flora = cx.lod <= cx.terrain.flora_lods;
        cx.s.cols
            .build_columns(&cx.terrain.fields, &self.params, cx.vs, flora);
    }

    /// Terrain voxels. The boundary between the subsurface layer and
    /// stone is snapped down to a brick boundary (multiple of 8 voxels),
    /// so the bricks below the surface stay uniform instead of each column
    /// adding a mixed dirt/stone brick. The layer is therefore `sub_depth`
    /// to `sub_depth + 8 voxels` thick, which is invisible from above.
    ///
    /// When the caves stage carves this box, the fill leaves its voxels
    /// out in the same pass (one pass over the cave field instead of a
    /// fill and a carve; the caves stage then has nothing left to do).
    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        cx.s.carved = cx.carves;
        if cx.carves && cx.s.surface_caves {
            cx.s.ensure_cave_columns(&cx.terrain.fields, cx.base, cx.vs);
        }
        let t = FillCx {
            base: cx.base,
            vs: cx.vs,
            caves: cx.carves,
            cave_depth: cx.carve_depth,
            params: &self.params,
            fields: &cx.terrain.fields,
            deep: &cx.terrain.deep,
            biomes: cx.terrain.biomes.as_deref(),
        };
        fill_terrain(&t, cx.s, out);
    }
}

/// What [`fill_terrain`] needs besides the scratch.
struct FillCx<'a> {
    base: IVec3,
    vs: f32,
    caves: bool,
    cave_depth: f32,
    params: &'a StrataParams,
    fields: &'a Fields,
    deep: &'a DeepCaves,
    biomes: Option<&'a super::biomes::BiomeTable>,
}

/// [`Strata::fill`]'s loop, a function of its own so the compiler knows
/// the scratch and the builder do not alias (the loads of the cave grid
/// leave the inner loop).
fn fill_terrain(t: &FillCx<'_>, s: &Scratch, out: &mut ChunkBuilder) {
    let (base, vs, p) = (t.base, t.vs, t.params);
    for lz in 0..64 {
        for lx in 0..64 {
            let col = s.cols.at(lx, lz);
            let st = &col.strata;
            let top_g = top_voxel(col.h, vs);
            let top = top_g - base.y;
            if top < 0 {
                continue;
            }
            let sub_vox = (st.sub_depth / vs).ceil() as i32;
            let stone_below = ((top_g - sub_vox) >> 3) << 3; // global y
            let region = if s.cave_region {
                s.caves.region(lx, lz)
            } else {
                0.0
            };
            // Karst: limestone rock under the soil in strong cave regions
            // (every box of the cave band samples the region). It starts
            // right under the soil, not at the cave roof, so it adds no
            // layer of mixed stone-and-limestone bricks.
            let karst = region > p.karst_region;
            let carve = if t.caves && s.surface_caves {
                region
            } else {
                0.0
            };
            let deep_from = t.deep.depth_min() - 1.0;
            let lava_level = t.deep.lava_level.unwrap_or(f32::NEG_INFINITY);
            let cp = &t.fields.cave;
            let cc = if carve > 0.0 {
                s.cave_cols[(lz * 64 + lx) as usize]
            } else {
                caves::CaveColumn {
                    roof: cp.roof,
                    fade_top: cp.fade,
                    cap: f32::NEG_INFINITY,
                }
            };
            // Past the caves' level only their entrances are carved.
            let carve = if s.caves_shallow && !cc.is_open(cp) {
                0.0
            } else {
                carve
            };
            let bands: &[u8] = t
                .biomes
                .and_then(|b| b.biomes.get(col.biome as usize))
                .map_or(&[], |b| &b.bands);
            // Bands cover what the face shows of this column (its drop to
            // the neighbours, about slope x voxel) plus `cliff_depth`
            // behind it; deeper rock is plain, so the cliff's inside packs
            // into uniform bricks.
            let band_depth = st.sub_depth + (col.slope * vs).min(MAX_FACE_DROP_M);
            let warp = if st.banded {
                let (x, z) = (
                    ((base.x + lx) as f32 + 0.5) * vs,
                    ((base.z + lz) as f32 + 0.5) * vs,
                );
                p.warp_at(t.fields, x, z)
            } else {
                0.0
            };
            for ly in 0..(top + 1).min(64) {
                let wy = ((base.y + ly) as f32 + 0.5) * vs;
                let depth = col.h - wy;
                if carve > 0.0 && depth > cc.roof && depth < t.cave_depth && wy > cp.floor {
                    let thr = cc.threshold(cp, wy, depth, s.cave_max_depth) * carve;
                    if thr > 0.0 && s.caves.sample(lx, ly, lz) < thr {
                        continue;
                    }
                }
                if s.deep_caves && depth > deep_from && s.caves.sample_deep(lx, ly, lz) < 1.0 {
                    if wy < lava_level {
                        out.set(lx as u32, ly as u32, lz as u32, t.deep.lava);
                    }
                    continue;
                }
                let deep = if karst { p.karst } else { p.rock };
                let m = if st.banded {
                    if depth < band_depth {
                        p.band_of(bands, wy, warp)
                    } else {
                        deep
                    }
                } else if ly == top {
                    st.surface
                } else if sub_vox > 0 && base.y + ly >= stone_below {
                    st.sub
                } else {
                    deep
                };
                out.set(lx as u32, ly as u32, lz as u32, m);
            }
        }
    }
}

mod biomes;
mod cave_stage;
mod features;
mod landmarks;
mod scatter;
mod structures;
mod underground;
