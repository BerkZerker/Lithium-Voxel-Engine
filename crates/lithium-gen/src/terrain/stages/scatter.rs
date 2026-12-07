//! The `scatter` stage: upright columns of one material on a hashed grid.

use std::any::Any;

use glam::{IVec2, Vec2, Vec3Swizzles};
use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;

use super::super::config::{ScatterConfig, StageConfig};
use super::super::flora::top_voxel;
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, hash3, unit};
use crate::pipeline::{GeneratorStage, StageCx};
use crate::registry::GenError;

/// Placement salt of the `scatter` stage (plus its own `salt`).
pub(crate) const SCATTER_SALT: u32 = 0x3243_F6A8;

/// `scatter`: upright columns of one material on a hashed grid, each
/// reaching a fixed height above the ground under it (so it follows
/// slopes), any-rule inflated at coarse levels.
#[derive(Debug, Clone)]
pub struct Scatter {
    /// Parameters.
    pub config: ScatterConfig,
    material: u8,
}

/// One scatter column: centre (metres), radius, height above ground.
#[derive(Debug, Clone, Copy)]
struct Spire {
    c: Vec2,
    r: f32,
    h: f32,
}

impl Scatter {
    /// The stage for `config`, its material resolved in `materials`.
    pub fn new(config: ScatterConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let material =
            materials
                .id_of(&config.material)
                .ok_or_else(|| GenError::UnknownMaterial {
                    stage: "scatter".into(),
                    material: config.material.clone(),
                })?;
        if config.cell_cm == 0 || config.radius_max_cm < config.radius_min_cm {
            return Err(GenError::Invalid {
                stage: "scatter".into(),
                reason: "cell_cm must be above 0 and radius_max_cm at least radius_min_cm".into(),
            });
        }
        Ok(Self { config, material })
    }

    fn cell_m(&self) -> f32 {
        self.config.cell_cm as f32 / 100.0
    }

    /// The column of grid cell `(cx, cz)`, if it has one.
    fn spire(&self, seed: u32, cx: i32, cz: i32) -> Option<Spire> {
        let c = &self.config;
        let s = seed ^ SCATTER_SALT ^ c.salt;
        let h = hash2(s, cx, cz);
        if (unit(h) * 1000.0) as u32 >= c.chance_permille {
            return None;
        }
        let r = |k: i32| unit(hash3(s, cx, cz, k));
        let lerp = |a: u32, b: u32, t: f32| (a as f32 + (b as f32 - a as f32) * t) / 100.0;
        let cell = self.cell_m();
        let margin = c.radius_max_cm as f32 / 100.0;
        let span = (cell - 2.0 * margin).max(0.0);
        Some(Spire {
            c: Vec2::new(
                cx as f32 * cell + margin + r(1) * span,
                cz as f32 * cell + margin + r(2) * span,
            ),
            r: lerp(c.radius_min_cm, c.radius_max_cm, r(3)),
            h: lerp(c.height_min_cm, c.height_max_cm, r(4)),
        })
    }
}

impl GeneratorStage for Scatter {
    fn name(&self) -> &str {
        "scatter"
    }

    fn hash_params(&self, h: &mut StableHasher) {
        StageConfig::Scatter(self.config.clone()).hash_params(h);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn materials(&self) -> Vec<(String, u8)> {
        vec![(self.config.material.clone(), self.material)]
    }

    fn bounds(&self, cx: &mut StageCx<'_>) {
        cx.above = cx.above.max(self.config.height_max_cm as f32 / 100.0);
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        let (base, vs) = (cx.base, cx.vs);
        let reach = self.config.radius_max_cm as f32 / 100.0 + vs;
        let lo = cx.lo.xz() - reach;
        let hi = cx.hi.xz() + reach;
        let cell = self.cell_m();
        let c0 = (lo / cell).floor().as_ivec2();
        let c1 = (hi / cell).floor().as_ivec2();
        for gz in c0.y..=c1.y {
            for gx in c0.x..=c1.x {
                let Some(sp) = self.spire(cx.terrain.seed, gx, gz) else {
                    continue;
                };
                // Any-rule at coarse levels: a voxel is solid if the
                // column touches it.
                let r = sp.r + 0.5 * vs;
                let v0 = ((sp.c - r) / vs).floor().as_ivec2() - IVec2::new(base.x, base.z);
                let v1 = ((sp.c + r) / vs).floor().as_ivec2() - IVec2::new(base.x, base.z);
                for lz in v0.y.max(0)..=v1.y.min(63) {
                    for lx in v0.x.max(0)..=v1.x.min(63) {
                        let p = (Vec2::new((base.x + lx) as f32, (base.z + lz) as f32) + 0.5) * vs;
                        if p.distance_squared(sp.c) > r * r {
                            continue;
                        }
                        let ground = cx.s.cols.at(lx, lz).h;
                        let y0 = top_voxel(ground, vs) + 1 - base.y;
                        let y1 = ((ground + sp.h) / vs).ceil() as i32 - base.y;
                        for ly in y0.max(0)..y1.min(64) {
                            out.set(lx as u32, ly as u32, lz as u32, self.material);
                        }
                    }
                }
            }
        }
    }
}
