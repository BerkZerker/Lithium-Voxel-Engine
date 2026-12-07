//! The `caves` stage (split out of `stages.rs`): the near-surface cave
//! field and the deep floors, sampled before the fast paths and carved
//! below the surface (inline by the strata fill when it runs).

use std::any::Any;

use glam::IVec3;
use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;
use lithium_core::materials::AIR;

use super::super::caves;
use super::super::config::{CaveConfig, StageConfig};
use super::super::deep_caves::DeepCaves;
use super::super::field::CaveParams;
use super::super::flora::top_voxel;
use super::Scratch;
use crate::builder::ChunkBuilder;
use crate::pipeline::{GeneratorStage, StageCx};
use crate::registry::GenError;

/// How deep under an entrance the levels past `max_lod` carve
/// (`surface_max_lod`), metres.
const ENTRANCE_DEPTH: f32 = 6.0;

/// `caves`: the cave field near the surface and the deep floors,
/// carved below the surface.
#[derive(Debug, Clone)]
pub struct Caves {
    /// Parameters.
    pub config: CaveConfig,
    /// The lava's material (0: none).
    pub lava: u8,
}

impl Caves {
    /// The stage of `config`, its lava resolved in `materials`.
    pub fn new(config: CaveConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        if config.layers.len() > super::super::deep_caves::MAX_LAYERS {
            return Err(GenError::Invalid {
                stage: "caves".into(),
                reason: format!("at most {} layers", super::super::deep_caves::MAX_LAYERS),
            });
        }
        let lava = if config.lava.is_empty() {
            0
        } else {
            materials
                .id_of(&config.lava)
                .ok_or_else(|| GenError::UnknownMaterial {
                    stage: "caves".into(),
                    material: config.lava.clone(),
                })?
        };
        Ok(Self { config, lava })
    }

    /// Whether the near-surface field reaches the box's heights.
    fn surface_band(&self, cx: &StageCx<'_>) -> bool {
        cx.lo.y < cx.h_max
            && cx.hi.y > cx.terrain.fields.cave.floor
            && cx.hi.y > cx.h_min - self.config.max_depth_cm as f32 / 100.0
    }

    /// Whether a deep floor's band reaches the box's heights.
    fn deep_band(&self, cx: &StageCx<'_>) -> bool {
        let d = &cx.terrain.deep;
        d.any()
            && cx.lo.y < cx.h_max - d.depth_min()
            && cx.hi.y > cx.h_min - d.depth_max()
            && cx.hi.y > cx.terrain.fields.cave.floor
    }
}

impl GeneratorStage for Caves {
    stage_common!("caves", Caves);

    fn materials(&self) -> Vec<(String, u8)> {
        if self.lava == 0 {
            Vec::new()
        } else {
            vec![(self.config.lava.clone(), self.lava)]
        }
    }

    fn bounds(&self, cx: &mut StageCx<'_>) {
        let max_depth = self.config.max_depth_cm as f32 / 100.0;
        cx.s.cave_max_depth = max_depth;
        if cx.lod <= self.config.max_lod {
            cx.carve_depth = max_depth;
            cx.carves = self.surface_band(cx) || self.deep_band(cx);
        } else if cx.lod <= self.config.surface_max_lod {
            // Only the entrances: the first metres under open columns.
            cx.carve_depth = max_depth.min(ENTRANCE_DEPTH);
            cx.s.caves_shallow = true;
            cx.carves = self.surface_band(cx);
        } else {
            cx.carve_depth = max_depth;
            cx.carves = false;
        }
    }

    /// Sample the cave fields before the fast paths: a box whose fields
    /// cannot reach a threshold carves nothing and may still be uniform
    /// (stone, or karst limestone where the whole box lies in a strong
    /// cave region); the strata fill reads the region for the karst.
    fn features(&self, cx: &mut StageCx<'_>) {
        if !cx.carves || cx.query {
            return;
        }
        cx.carves = false;
        if self.surface_band(cx)
            && let Some(sum) = cx.s.caves.build(&cx.terrain.fields, cx.base, cx.vs)
        {
            cx.s.cave_region = true;
            cx.s.surface_min = sum.min;
            cx.s.surface_region_max = sum.region_max;
            cx.s.surface_caves = sum.min < cx.terrain.fields.cave.threshold * sum.region_max;
            let karst = &cx.terrain.strata;
            let deep = cx.hi.y < cx.h_min - cx.below.max(2.0 * cx.vs);
            if !cx.s.surface_caves && deep && karst.karst != karst.rock {
                if sum.region_min > karst.karst_region {
                    cx.deep = Some(karst.karst);
                } else if sum.region_max > karst.karst_region {
                    cx.require_fill();
                }
            }
        }
        if self.deep_band(cx) && !cx.s.caves_shallow {
            let t = cx.terrain;
            let s = &mut *cx.s;
            if let Some(min) = s
                .caves
                .build_deep(&t.fields, &t.deep, &s.cols, cx.base, cx.vs)
            {
                s.deep_min = min;
                s.deep_caves = min < 1.0;
            }
        }
        cx.carves = cx.s.surface_caves || cx.s.deep_caves;
    }

    /// Two layers: `cave`, the share of each column's near-surface band
    /// (from the roof to `max_depth_cm`) the cave field carves, probed
    /// every half metre (or voxel, at coarse levels); and `cave_open`, 1
    /// where it carves within 1.5 m of the ground (an entrance), else 0.
    fn preview(&self, cx: &mut StageCx<'_>, out: &mut crate::preview::PreviewLayers) {
        let (want_share, want_open) = (out.wants("cave"), out.wants("cave_open"));
        if !want_share && !want_open {
            return;
        }
        let f = &cx.terrain.fields;
        let cp = &f.cave;
        let max_depth = self.config.max_depth_cm as f32 / 100.0;
        let step = cx.vs.max(0.5);
        let n = crate::preview::TILE;
        let (mut share, mut open) = (vec![0.0; n * n], vec![0.0; n * n]);
        for z in 0..n {
            for x in 0..n {
                let col = cx.columns().at(x as i32, z as i32);
                let (wx, wz) = (
                    ((cx.base.x + x as i32) as f32 + 0.5) * cx.vs,
                    ((cx.base.z + z as i32) as f32 + 0.5) * cx.vs,
                );
                let region = f.cave_region(wx, wz);
                if region <= 0.0 {
                    continue;
                }
                let mut cc = caves::CaveColumn::of(f, wx, wz, col.h, col.slope, f.sea_level);
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                        if let Some(w) = cx.s.water.top(nx, nz) {
                            let g = cx.columns().at(nx, nz).h;
                            if w > g {
                                cc.cap = cc.cap.min(g - cp.roof);
                            }
                        }
                    }
                }
                let (mut air, mut probes) = (0u32, 0u32);
                let mut d = 0.5 * step;
                while d < max_depth {
                    let y = col.h - d;
                    probes += 1;
                    if d > cc.roof && y > cp.floor {
                        let thr = cc.threshold(cp, y, d, max_depth) * region;
                        if thr > 0.0 && f.cave(wx, y, wz) < thr {
                            air += 1;
                            if d < 1.5 {
                                open[x + z * n] = 1.0;
                            }
                        }
                    }
                    d += step;
                }
                share[x + z * n] = air as f32 / probes.max(1) as f32;
            }
        }
        if want_share {
            out.layer("cave").copy_from_slice(&share);
        }
        if want_open {
            out.layer("cave_open").copy_from_slice(&open);
        }
    }

    /// Carve the fields out of whatever earlier stages filled (the
    /// `strata` stage carves inline and leaves nothing to do here).
    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        if cx.carves && !cx.s.carved {
            if cx.s.surface_caves {
                cx.s.ensure_cave_columns(&cx.terrain.fields, cx.base, cx.vs);
            }
            carve(
                &cx.terrain.fields.cave,
                &cx.terrain.deep,
                cx.base,
                cx.vs,
                cx.carve_depth,
                cx.s,
                out,
            );
        }
    }
}

/// [`Caves::fill`]'s loop (see [`fill_terrain`] for why it is a function).
fn carve(
    cp: &CaveParams,
    deep: &DeepCaves,
    base: IVec3,
    vs: f32,
    max_depth: f32,
    s: &Scratch,
    out: &mut ChunkBuilder,
) {
    let deep_from = deep.depth_min() - 1.0;
    let lava_level = deep.lava_level.unwrap_or(f32::NEG_INFINITY);
    for lz in 0..64 {
        for lx in 0..64 {
            let region = if s.surface_caves {
                s.caves.region(lx, lz)
            } else {
                0.0
            };
            if region <= 0.0 && !s.deep_caves {
                continue;
            }
            let col = s.cols.at(lx, lz);
            let top = top_voxel(col.h, vs) - base.y;
            let cc = if region > 0.0 {
                s.cave_cols[(lz * 64 + lx) as usize]
            } else {
                caves::CaveColumn {
                    roof: cp.roof,
                    fade_top: cp.fade,
                    cap: f32::NEG_INFINITY,
                }
            };
            let region = if s.caves_shallow && !cc.is_open(cp) {
                0.0
            } else {
                region
            };
            for ly in 0..(top + 1).clamp(0, 64) {
                let wy = ((base.y + ly) as f32 + 0.5) * vs;
                let depth = col.h - wy;
                if s.deep_caves && depth > deep_from && s.caves.sample_deep(lx, ly, lz) < 1.0 {
                    let m = if wy < lava_level { deep.lava } else { AIR };
                    out.set(lx as u32, ly as u32, lz as u32, m);
                    continue;
                }
                if region > 0.0 && depth > cc.roof && depth < max_depth && wy > cp.floor {
                    let thr = cc.threshold(cp, wy, depth, s.cave_max_depth) * region;
                    if thr > 0.0 && s.caves.sample(lx, ly, lz) < thr {
                        out.set(lx as u32, ly as u32, lz as u32, AIR);
                    }
                }
            }
        }
    }
}

// After the macro: `macro_rules!` is in scope only below its definition.
