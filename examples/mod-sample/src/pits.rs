//! The clay pits generator stage: a game's Rust stage in the pipeline.

use std::any::Any;

use glam::{IVec2, Vec2};
use lithium_core::hash::{StableHasher, hash2, hash3, unit};
use lithium_gen::prelude::*;

/// Grid cell of the pits, metres (one candidate per cell).
const CELL_M: f32 = 24.0;
/// Placement salt (distinct from the engine's).
const SALT: u32 = 0xC1A7_0001;

/// One clay pit: a disc of wet clay at the surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pit {
    /// Centre, metres (x, z).
    pub centre: Vec2,
    /// Radius, metres.
    pub radius: f32,
}

/// Discs of wet clay in grass, on a hashed grid: the surface and the half
/// metre below it become clay (a change to the columns, so the default
/// `strata` stage writes the voxels and the `flora` stage grows no grass
/// on them). Insert it after `strata`.
#[derive(Debug, Clone)]
pub struct ClayPits {
    /// Wet clay's material id.
    pub material: u8,
    /// The material's name (the content pack is checked against it).
    pub name: String,
    /// Chance a cell holds a pit, per mille (part of the stage's hash).
    pub chance_permille: u32,
}

impl ClayPits {
    /// The pit of grid cell `cell`, if it has one, for world seed `seed`.
    pub fn pit(&self, seed: u64, cell: IVec2) -> Option<Pit> {
        let s = seed as u32 ^ (seed >> 32) as u32 ^ SALT;
        if (unit(hash2(s, cell.x, cell.y)) * 1000.0) as u32 >= self.chance_permille {
            return None;
        }
        let r = |k: i32| unit(hash3(s, cell.x, cell.y, k));
        Some(Pit {
            centre: (cell.as_vec2() + Vec2::new(0.25 + 0.5 * r(1), 0.25 + 0.5 * r(2))) * CELL_M,
            radius: 2.0 + 2.0 * r(3),
        })
    }

    /// The pits whose discs reach into `[lo, hi]` (metres, x and z).
    pub fn pits_in(&self, seed: u64, lo: Vec2, hi: Vec2, out: &mut Vec<Pit>) {
        out.clear();
        let c0 = ((lo - 4.0) / CELL_M).floor().as_ivec2();
        let c1 = ((hi + 4.0) / CELL_M).floor().as_ivec2();
        for z in c0.y..=c1.y {
            for x in c0.x..=c1.x {
                out.extend(self.pit(seed, IVec2::new(x, z)));
            }
        }
    }
}

impl GeneratorStage for ClayPits {
    fn name(&self) -> &str {
        "mod_clay_pits"
    }

    fn hash_params(&self, h: &mut StableHasher) {
        h.write_bytes(self.name.as_bytes());
        h.write_u32(self.chance_permille);
    }

    fn materials(&self) -> Vec<(String, u8)> {
        vec![(self.name.clone(), self.material)]
    }

    /// Change the surface of the columns inside a pit (after `strata`
    /// built them). Columns are in metres, so every level agrees and the
    /// pits stay visible from afar.
    fn columns(&self, cx: &mut StageCx<'_>) {
        let vs = cx.vs;
        let lo = (cx.base.xz().as_vec2() - MARGIN as f32) * vs;
        let hi = lo + (64 + 2 * MARGIN) as f32 * vs;
        let seed = cx.terrain.world_seed;
        let pits = cx.scratch::<Vec<Pit>>();
        self.pits_in(seed, lo, hi, pits);
        if pits.is_empty() {
            return;
        }
        let pits = std::mem::take(pits);
        // The strata stage's soil, whatever the pack calls it.
        let strata = cx.terrain.strata;
        let grid = cx.columns_mut();
        let origin = grid.origin;
        for lz in -MARGIN..64 + MARGIN {
            for lx in -MARGIN..64 + MARGIN {
                let g = origin + IVec2::new(lx + MARGIN, lz + MARGIN);
                let p = (g.as_vec2() + 0.5) * vs;
                if pits
                    .iter()
                    .any(|pit| p.distance_squared(pit.centre) < pit.radius * pit.radius)
                {
                    let col = grid.at_mut(lx, lz);
                    if strata.is_soil(col.strata.surface) {
                        col.strata = Strata::layered(self.material, self.material, 0.5);
                        // Nothing grows on the clay.
                        col.grass = 0.0;
                    }
                }
            }
        }
        *cx.scratch::<Vec<Pit>>() = pits;
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

use glam::Vec3Swizzles as _;
