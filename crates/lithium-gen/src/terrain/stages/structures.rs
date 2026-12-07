//! The `structures` stage (generation.md §16): ruins on placement sets,
//! after the water so their footprints are fitted to the final ground
//! (river valleys and lake beds included) and refused where it is wet.

use std::any::Any;
use std::sync::Arc;

use glam::{Vec3, Vec3Swizzles};
use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;

use super::super::box_cache::box_key;
use super::super::config::StageConfig;
use super::super::structures::raster::{self, FillCx, FillScratch};
use super::super::structures::{Layouts, StructureSet, StructuresConfig, builtin_layouts};
use super::super::{TREE_FOOT, Terrain};
use super::named;
use crate::builder::ChunkBuilder;
use crate::pipeline::{GeneratorStage, StageCx, SurfaceAt};
use crate::registry::GenError;

/// `structures`: ruined structures ([`super::super::structures`]).
#[derive(Debug, Clone)]
pub struct Structures {
    /// Parameters.
    pub config: StructuresConfig,
    /// The sets resolved against the layouts and the pack's materials.
    pub set: Arc<StructureSet>,
    names: Vec<(String, u8)>,
}

impl Structures {
    /// The stage of `config` with the built-in layouts, its materials
    /// resolved in `materials`.
    pub fn new(config: StructuresConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        Self::with_layouts(config, &builtin_layouts(), materials)
    }

    /// The stage of `config` with `layouts` (the built-in ones and a
    /// game's, [`crate::GeneratorRegistry::register_layout`]).
    pub fn with_layouts(
        config: StructuresConfig,
        layouts: &Layouts,
        materials: &MaterialRegistry,
    ) -> Result<Self, GenError> {
        let set = Arc::new(StructureSet::new(&config, layouts, materials)?);
        let names = named(materials, set.material_ids());
        Ok(Self { config, set, names })
    }
}

impl GeneratorStage for Structures {
    stage_common!("structures", Structures);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn bounds(&self, cx: &mut StageCx<'_>) {
        // Gathered on the ground plane, padded by a tree's reach: the
        // trees and props stages leave out every trunk in a structure's
        // ground, and a crown reaching in from outside must go in every
        // chunk it reaches.
        let t = cx.terrain;
        let pad = t.tree_extent_at(cx.lod).1 + TREE_FOOT + cx.vs;
        let lo = Vec3::new(cx.lo.x, f32::NEG_INFINITY, cx.lo.z);
        let hi = Vec3::new(cx.hi.x, f32::INFINITY, cx.hi.z);
        let mut found = std::mem::take(&mut cx.s.structures);
        let key = box_key(lo.xz(), hi.xz(), pad, cx.stage);
        if let Some(f) = t.structures_found.get(&key) {
            found.clone_from(&f);
        } else {
            self.set.structures_in_box(t, lo, hi, pad, &mut found);
            t.structures_found.put(key, found.clone());
        }
        for s in &found {
            if s.meets(lo, hi, cx.vs) {
                if s.edit_range.0.is_finite() {
                    cx.h_min = cx.h_min.min(s.edit_range.0);
                    cx.h_max = cx.h_max.max(s.edit_range.1);
                }
                cx.top = cx.top.max(s.hi.y);
            }
        }
        cx.s.structures = found;
    }

    fn features(&self, cx: &mut StageCx<'_>) {
        let (lo, hi, vs) = (cx.lo, cx.hi, cx.vs);
        if cx.s.structures.iter().any(|s| s.meets(lo, hi, vs)) {
            cx.require_fill();
        }
    }

    fn columns(&self, cx: &mut StageCx<'_>) {
        let s = &mut *cx.s;
        raster::edit_columns(&s.structures, &mut s.cols, cx.vs);
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        if cx.query || cx.s.structures.is_empty() {
            return;
        }
        let mut scratch = std::mem::take(cx.scratch::<FillScratch>());
        let f = FillCx {
            set: &self.set,
            cols: &cx.s.cols,
            base: cx.base,
            vs: cx.vs,
        };
        raster::fill(&f, &cx.s.structures, &mut scratch, out);
        *cx.scratch::<FillScratch>() = scratch;
    }

    fn surface(&self, terrain: &Terrain, x: f32, z: f32, at: &mut SurfaceAt) {
        at.ground = raster::edit_point(&self.set, terrain, x, z, at.ground);
    }
}
