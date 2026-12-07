//! The built-in stages of features other stages avoid or that stand on
//! the surface: sinkholes, water, flora, props and trees.

use std::any::Any;

use glam::{Vec2, Vec3Swizzles};
use lithium_core::hash::StableHasher;

use super::super::collapse::{self, CollapseConfig, PitMaterials};
use super::super::config::{FloraConfig, PropsConfig, StageConfig, TreesConfig};
use super::super::flora::{self, FLORA_MAX_HEIGHT_M, FloraMaterials};
use super::super::props::{PROP_ABOVE, PROP_BELOW, PropMaterials, PropsParams, props_in_column};
use super::super::raster::Raster;
use super::super::trees::{TreeSet, trees_in_column};
use super::super::water::{self, WaterConfig, WaterMaterials};
use super::super::{TREE_FOOT, Terrain};
use super::named;
use crate::builder::ChunkBuilder;
use crate::pipeline::{GeneratorStage, StageCx, SurfaceAt};
use crate::registry::GenError;
use lithium_core::MaterialRegistry;

/// Distance from a chunk's columns within which trees and props, sinkholes
/// and lakes must be found (they reach in from outside).
fn feature_pad(vs: f32, tree_reach: f32) -> f32 {
    tree_reach + TREE_FOOT + vs
}

/// `collapse`: collapsed caverns (sinkholes with rubble cones).
#[derive(Debug, Clone)]
pub struct Collapse {
    /// Parameters.
    pub config: CollapseConfig,
    /// The rubble's materials, resolved against the pack's.
    pub pits: PitMaterials,
    names: Vec<(String, u8)>,
}

impl Collapse {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: CollapseConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let pits = PitMaterials::resolve(&config, materials)?;
        let names = named(materials, [pits.rubble, pits.blocks]);
        Ok(Self {
            config,
            pits,
            names,
        })
    }
}

impl GeneratorStage for Collapse {
    stage_common!("collapse", Collapse);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn bounds(&self, cx: &mut StageCx<'_>) {
        let t = cx.terrain;
        let pad = feature_pad(cx.vs, cx.terrain.tree_extent_at(cx.lod).1);
        if let Some(floor) =
            cx.s.pits
                .find(&t.fields, &self.config, t.seed, cx.base.xz(), cx.vs, pad)
        {
            cx.h_min = cx.h_min.min(floor);
        }
    }

    fn columns(&self, cx: &mut StageCx<'_>) {
        let s = &mut *cx.s;
        s.pits.apply(&mut s.cols, cx.vs, self.pits);
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        cx.s.pits.paint(&cx.s.cols, cx.base, cx.vs, self.pits, out);
    }

    fn surface(&self, terrain: &Terrain, x: f32, z: f32, at: &mut SurfaceAt) {
        at.ground =
            collapse::surface_at(&terrain.fields, &self.config, terrain.seed, x, z, at.ground);
    }
}

/// `water`: seas, lakes and rivers.
#[derive(Debug, Clone)]
pub struct Water {
    /// Parameters.
    pub config: WaterConfig,
    /// The water and bed materials, resolved against the pack's.
    pub mats: WaterMaterials,
    names: Vec<(String, u8)>,
}

impl Water {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: WaterConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let mats = WaterMaterials::resolve(&config, materials)?;
        let names = named(materials, [mats.water, mats.bed]);
        Ok(Self {
            config,
            mats,
            names,
        })
    }
}

impl GeneratorStage for Water {
    stage_common!("water", Water);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn bounds(&self, cx: &mut StageCx<'_>) {
        let t = cx.terrain;
        let pad = feature_pad(cx.vs, cx.terrain.tree_extent_at(cx.lod).1);
        if let Some(bed) = cx.s.water.find_cached(
            &t.water_found,
            cx.stage,
            &t.fields,
            &t.water,
            &t.collapse,
            t.seed,
            &t.rivers,
            cx.base.xz(),
            cx.vs,
            pad,
        ) {
            cx.h_min = cx.h_min.min(bed);
        }
        // The highest water any column of the chunk can hold.
        let sea = t.water.sea_level_m();
        let mut water_max = cx.s.water.top_max.unwrap_or(f32::NEG_INFINITY);
        if t.water.sea && cx.h_min < sea {
            water_max = water_max.max(sea);
        }
        cx.top = cx.top.max(water_max);
    }

    fn columns(&self, cx: &mut StageCx<'_>) {
        let s = &mut *cx.s;
        s.water.apply(&mut s.cols, cx.vs, self.mats.bed);
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        cx.s.water
            .fill(&cx.s.cols, cx.base, cx.vs, self.mats.water, out);
        cx.s.water.freeze(cx.base, cx.vs, self.mats.water, out);
    }

    fn surface(&self, t: &Terrain, x: f32, z: f32, at: &mut SurfaceAt) {
        let h = at.ground;
        let mut lakes = Vec::new();
        let p = Vec2::new(x, z);
        water::lakes_in_box(&t.fields, &t.water, &t.collapse, t.seed, p, p, &mut lakes);
        let mut found = Vec::new();
        super::super::rivers::rivers_in_box(
            &t.fields,
            &t.water,
            &t.collapse,
            t.seed,
            &t.rivers,
            p,
            p,
            &mut found,
        );
        let near: Vec<water::NearRiver> = found
            .into_iter()
            .map(|river| {
                let segs = (0..river.samples.len().saturating_sub(1) as u32).collect();
                water::NearRiver { river, segs }
            })
            .collect();
        let sea = t.water.sea.then(|| t.water.sea_level_m());
        let (ground, water) = water::column(&lakes, &near, sea, x, z, h);
        at.ground = ground;
        at.water = water;
    }
}

/// `flora`: grass blades, flowers, pebbles, mushrooms.
#[derive(Debug, Clone)]
pub struct Flora {
    /// Parameters.
    pub config: FloraConfig,
    /// The meadow, pebble and mushroom materials, resolved against the
    /// pack's.
    pub mats: FloraMaterials,
    names: Vec<(String, u8)>,
}

impl Flora {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: FloraConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let mats = FloraMaterials::resolve(&config, materials)?;
        let names = named(materials, mats.ids());
        Ok(Self {
            config,
            mats,
            names,
        })
    }
}

impl GeneratorStage for Flora {
    stage_common!("flora", Flora);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn bounds(&self, cx: &mut StageCx<'_>) {
        cx.above = cx.above.max(FLORA_MAX_HEIGHT_M);
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        let vs = cx.vs;
        if cx.hi.y > cx.h_min - 1.0 && cx.lo.y < cx.h_max + FLORA_MAX_HEIGHT_M + vs {
            let t = cx.terrain;
            let fcx = flora::FloraCx {
                cols: &cx.s.cols,
                seed: t.seed,
                lod: cx.lod,
                base: cx.base,
                vs,
                biomes: t.biomes.as_deref(),
                soft: &t.flora_soft,
                coarse_hide: self.config.coarse_hide_permille as f32 / 1000.0,
                blade_lods: t.flora_lods,
                coarse_bare: self.config.coarse_bare_permille as f32 / 1000.0,
                mats: &self.mats,
                strata: &t.strata,
            };
            flora::place(&fcx, out);
        }
    }
}

/// `props`: boulders, fallen logs and rock speckles.
#[derive(Debug, Clone)]
pub struct Props {
    /// Parameters.
    pub config: PropsConfig,
    /// The parameters in metres.
    pub params: PropsParams,
    /// The log, moss and speckle materials, resolved against the pack's.
    pub mats: PropMaterials,
    names: Vec<(String, u8)>,
}

impl Props {
    /// The stage of `config`, its materials resolved in `materials`
    /// (refused if its reach does not hold its props).
    pub fn new(config: PropsConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let mats = PropMaterials::resolve(&config, materials)?;
        Ok(Self {
            params: PropsParams::resolve(&config)?,
            names: named(materials, [mats.log, mats.moss, mats.speckle]),
            mats,
            config,
        })
    }
}

impl GeneratorStage for Props {
    stage_common!("props", Props);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn features(&self, cx: &mut StageCx<'_>) {
        // A prop up to its reach away may stand up to about that much
        // higher or lower than this chunk's columns (boulders allow
        // slope 1.1).
        let vs = cx.vs;
        let reach = self.params.reach;
        if cx.hi.y > cx.h_min - PROP_BELOW - reach && cx.lo.y < cx.h_max + PROP_ABOVE + reach {
            let t = cx.terrain;
            let s = &mut *cx.s;
            props_in_column(
                t,
                cx.stage,
                &self.params,
                cx.lo - vs,
                cx.hi + vs,
                &mut s.props,
            );
            let pits = &s.pits.sites;
            s.props
                .retain(|q| !pits.iter().any(|p| p.blocks(q.at.x, q.at.z, reach)));
            let water = &s.water;
            s.props
                .retain(|q| !water.blocks(q.at.x, q.at.y, q.at.z, reach));
            let ruins = &s.structures;
            s.props
                .retain(|q| !ruins.iter().any(|r| r.blocks(q.at.x, q.at.z, reach)));
        }
        if !cx.s.props.is_empty() {
            cx.require_fill();
        }
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        let mut rs = Raster {
            out,
            base: cx.base,
            vs: cx.vs,
            seed: cx.terrain.seed,
        };
        for p in &cx.s.props {
            p.rasterize(&mut rs, &cx.s.cols, cx.lod, cx.terrain, self.mats);
        }
    }
}

/// `trees`: the species table's trees and shrubs ([`super::super::trees`]).
#[derive(Debug, Clone)]
pub struct Trees {
    /// Parameters.
    pub config: TreesConfig,
    /// The species resolved against the pack's materials (the pipeline's
    /// [`Terrain::trees`] adds the biome weights).
    pub set: TreeSet,
}

impl Trees {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: TreesConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let set = TreeSet::resolve(&config, materials)?;
        Ok(Self { config, set })
    }
}

impl GeneratorStage for Trees {
    stage_common!("trees", Trees);

    fn features(&self, cx: &mut StageCx<'_>) {
        // A tree up to its reach away may stand on higher or lower
        // ground than this chunk's columns; pad the box by a voxel for the
        // inflation of coarse levels.
        let vs = cx.vs;
        let (max_height, reach) = cx.terrain.tree_extent_at(cx.lod);
        if cx.hi.y > cx.h_min - reach - 1.0 && cx.lo.y < cx.h_max + max_height + reach {
            let t = cx.terrain;
            let s = &mut *cx.s;
            trees_in_column(t, cx.stage, cx.lod, cx.lo - vs, cx.hi + vs, &mut s.trees);
            let pits = &s.pits.sites;
            s.trees
                .retain(|t| !pits.iter().any(|p| p.blocks(t.base.x, t.base.z, TREE_FOOT)));
            let water = &s.water;
            s.trees
                .retain(|t| !water.blocks(t.base.x, t.base.y, t.base.z, TREE_FOOT));
            let ruins = &s.structures;
            s.trees.retain(|t| {
                !ruins
                    .iter()
                    .any(|r| r.blocks(t.base.x, t.base.z, TREE_FOOT))
            });
        }
        if !cx.s.trees.is_empty() {
            cx.require_fill();
        }
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        let Some(set) = cx.terrain.trees.as_deref() else {
            return;
        };
        let mut rs = Raster {
            out,
            base: cx.base,
            vs: cx.vs,
            seed: cx.terrain.seed,
        };
        for t in &cx.s.trees {
            t.rasterize(&mut rs, cx.lod, set);
        }
    }
}
