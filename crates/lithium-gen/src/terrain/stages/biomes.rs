//! The `biomes` stage ([`super::super::biomes`]): it holds the biome
//! table every other stage reads through [`Terrain::biomes`], and in the
//! columns phase gives each column its biome, its ground and its flora
//! parameters.

use std::any::Any;

use glam::IVec2;
use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;

use super::super::Terrain;
use super::super::biomes::{BiomeTable, BiomesConfig, Climate, column_biome};
use super::super::columns::MARGIN;
use super::super::field::{feature_seed, smoothstep};
use super::super::surface_rules::{self, RuleInput};
use crate::hash::value2;

/// Generator feature number of the biomes' ground patch noise.
const PATCH_FEATURE: u32 = 27;
use super::super::config::StageConfig;
use crate::pipeline::{GeneratorStage, StageCx};
use crate::registry::GenError;

/// `biomes`: the climate picks a biome per column; ground, grass,
/// flowers, understorey and tree density follow it.
#[derive(Debug, Clone)]
pub struct Biomes {
    /// Parameters.
    pub config: BiomesConfig,
    /// The table resolved against the pack's materials (for seed 0; the
    /// pipeline's [`Terrain::biomes`] holds it for the world's seed).
    pub table: BiomeTable,
}

impl Biomes {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: BiomesConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let table = BiomeTable::resolve(&config, 0, materials)?;
        Ok(Self { config, table })
    }
}

impl GeneratorStage for Biomes {
    stage_common!("biomes", Biomes);

    fn columns(&self, cx: &mut StageCx<'_>) {
        let t: &Terrain = cx.terrain;
        let Some(table) = t.biomes.as_deref() else {
            return;
        };
        let (vs, sea, seed) = (cx.vs, t.fields.sea_level, t.seed);
        let landforms = t.fields.landforms.as_deref();
        let s = &mut *cx.s;
        s.climate.clear();
        for i in 0..s.cols.grid_len() {
            let (x, z, h) = s.cols.grid_point(i, vs);
            let c = table.climate(x, z, h, sea);
            // Lava pools of the landforms, interpolated as a weight.
            let lava = landforms.map_or(0.0, |l| l.with_climate(c, x, z, h).lava as u32 as f32);
            let scar = t.fields.scar_influence(x, z);
            // A crater's blast field has no lava pools of the land under it.
            let lava = if scar > t.fields.scars.dry { 0.0 } else { lava };
            let fold = if table.uses_fold {
                t.fields.relief.fold(x, z)
            } else {
                0.0
            };
            let top = if table.top.is_some() {
                t.fields.tepui_influence(x, z)
            } else {
                0.0
            };
            // A clearing's share of the point (no forest floor, flowers),
            // when the trees' clearings have flowers.
            let clearing = t
                .trees
                .as_deref()
                .filter(|set| set.clearing_flowers() > 0.0)
                .map_or(0.0, |set| 1.0 - set.open_ground(t, x, z));
            let coast = table.coast_columns.map_or(0.0, |cc| {
                cc.influence(x, z, h - sea, || {
                    let r = t.fields.relief_sample(x, z);
                    (r.height - sea, r.land)
                })
            });
            s.climate
                .push([c.t, c.m, c.w, lava, c.e, scar, fold, top, clearing, coast]);
        }
        let origin = s.cols.origin;
        let patch_seed = feature_seed(t.world_seed, PATCH_FEATURE).wrapping_add(PATCH_FEATURE);
        for lz in -MARGIN..64 + MARGIN {
            for lx in -MARGIN..64 + MARGIN {
                let [t_, m, w, lava, e, scar, fold, top, clearing, coast] =
                    s.cols.interp_grid(&s.climate, lx, lz);
                let mix = table.mix(&Climate {
                    t: t_,
                    m,
                    w,
                    e,
                    s: scar,
                    p: top,
                    k: coast,
                });
                let g = origin + IVec2::new(lx + MARGIN, lz + MARGIN);
                let col = s.cols.at_mut(lx, lz);
                col.biome = column_biome(seed, &mix, g);
                let b = &table.biomes[col.biome as usize];
                if t.strata.is_soil(col.strata.surface) && !col.strata.banded {
                    col.strata.surface = b.ground;
                    col.strata.sub = b.soil;
                    col.grass *= mix.blend(table, |b| b.grass);
                    // The second ground in patches, bare of blades.
                    if b.patch.0 != 0 {
                        let (x, z) = ((g.x as f32 + 0.5) * vs, (g.y as f32 + 0.5) * vs);
                        let p = 0.8 * value2(patch_seed, x / 7.0, z / 7.0)
                            + 0.2 * value2(patch_seed ^ 0x2F, x / 1.5, z / 1.5);
                        let edge = b.patch.1 * 0.9;
                        if p < edge {
                            col.strata.surface = b.patch.0;
                            col.grass = 0.0;
                        } else if b.patch.2 > 0.0 {
                            // Blades thin out towards a patch: a fringe,
                            // not the cut edge of a mat.
                            col.grass *= smoothstep(edge, edge + b.patch.2, p);
                        }
                    }
                } else if t.strata.is_subsoil(col.strata.surface)
                    && !col.strata.banded
                    && b.slope_ground != 0
                {
                    col.strata.surface = b.slope_ground;
                    col.strata.sub = b.soil;
                }
                if !b.rules.is_empty() {
                    let (x, z) = ((g.x as f32 + 0.5) * vs, (g.y as f32 + 0.5) * vs);
                    let input = RuleInput {
                        h: col.h,
                        slope: col.slope,
                        altitude: col.h - sea,
                        scar,
                        erosion: e,
                        fold,
                        x,
                        z,
                    };
                    let water = &s.water;
                    let mut near_water = |r: f32| water.near(x, col.h, z, r);
                    if let Some(r) =
                        surface_rules::first(&b.rules, &input, table.rule_seed, &mut near_water)
                    {
                        if r.surface != 0 {
                            col.strata.surface = r.surface;
                            col.strata.banded = false;
                        }
                        if r.under != 0 {
                            col.strata.sub = r.under;
                        }
                        if r.depth > 0.0 {
                            col.strata.sub_depth = col.strata.sub_depth.max(r.depth);
                        }
                        col.grass *= r.grass;
                    }
                }
                if lava > 0.5 && table.lava != 0 {
                    col.strata.surface = table.lava;
                    col.grass = 0.0;
                }
                let f = &mut col.flora;
                f.dry = mix.blend(table, |b| b.dry);
                f.height = (
                    mix.blend(table, |b| b.height.0),
                    mix.blend(table, |b| b.height.1),
                );
                f.flowers = mix.blend(table, |b| b.flowers);
                f.understorey = mix.blend(table, |b| b.understorey);
                // `build_columns` left the forest at half the local
                // patchiness: scale it by the biome's tree density.
                f.forest = (2.0 * f.forest * mix.blend(table, |b| b.trees)).min(1.0);
                // A clearing: flowers, and no forest floor.
                if clearing > 0.0 {
                    let more = t.trees.as_deref().map_or(0.0, |s| s.clearing_flowers());
                    f.flowers = (f.flowers + more * clearing).min(1.0);
                    f.forest *= 1.0 - clearing;
                }
                let share = mix.blend(table, |b| b.stand_share);
                f.stand = if share > 0.0 {
                    let (x, z) = ((g.x as f32 + 0.5) * vs, (g.y as f32 + 0.5) * vs);
                    t.fields.stand(x, z, share)
                } else {
                    0.0
                };
                f.mushrooms = mix.blend(table, |b| b.mushrooms);
                let shore = mix.blend(table, |b| b.reed_shore);
                // Densest at the waterline, thinning to none `shore` over it.
                f.reeds = if col.h < sea + shore && col.h > sea - 0.4 && !col.strata.banded {
                    mix.blend(table, |b| b.reeds) * (1.0 - (col.h - sea).max(0.0) / shore.max(0.01))
                } else {
                    0.0
                };
            }
        }
    }
}
