//! What the steps after the fill look up per material
//! (`destruction-math.md` §10-§13): support, debris class, density, chunk
//! sizes, the integer slope limits of the granular settle and the support
//! losses, built once per event from the material registry so the job
//! owns everything it reads (and every value is the same on every
//! machine: integer tables from `+ - * /` and series only).

use super::fixed::tan_deg;
use super::material::DebrisMode;
use crate::materials::MaterialRegistry;

/// Columns a granular voxel may look ahead for a lower neighbour (`J`,
/// `destruction-math.md` §12).
pub const SETTLE_REACH: usize = 8;

/// Per-material tables of the post-fill steps.
#[derive(Debug, Clone)]
pub struct PostTables {
    /// Holds things up (solid, not foliage, not liquid).
    pub supports: [bool; 256],
    /// Foliage: not air, not liquid, holds nothing (grass, leaves).
    pub foliage: [bool; 256],
    /// Standing foliage (grass blades, flowers, saplings: foliage without
    /// the `tree` flag): held up only by a supporting voxel directly
    /// below it, where hanging foliage (leaves) is held by any face it
    /// touches.
    pub stands: [bool; 256],
    /// A tree's wood (the `tree` flag on a supporting material): a
    /// component of it that only it holds falls as one object when cut
    /// (including generated trees).
    pub tree_wood: [bool; 256],
    /// Debris class.
    pub debris: [DebrisMode; 256],
    /// kg per cubic metre.
    pub density: [f32; 256],
    /// Rosin-Rammler `P80` (metres), spread `n`, share of broken volume.
    pub chunk: [(f32, f32, f32); 256],
    /// Allowed rise `A_j(ê)` of the settle, voxels: `[straight,
    /// diagonal][j - 1]`.
    pub rise: [[[u16; SETTLE_REACH]; 2]; 256],
    /// Joint material (mortar): falls as particles out of a loose
    /// component that holds pieces.
    pub mortar: [bool; 256],
    /// Fracture cell edge in voxels (0: none): loose natural
    /// voxels of the material split into these cells.
    pub fracture_cell: [u16; 256],
    /// Solid to objects (not air, does not flow; `MaterialRegistry::solid`).
    pub solid: [bool; 256],
    /// Foliage that detaches by its reach
    /// (`MaterialPhysics::foliage_reach` above 0): the burn-out settle
    /// leaves it to the foliage checks, which let it fall as leaves.
    pub detaches: [bool; 256],
}

impl PostTables {
    /// Build the tables from `materials`.
    pub fn new(materials: &MaterialRegistry) -> Self {
        let mut t = PostTables {
            supports: [false; 256],
            foliage: [false; 256],
            stands: [false; 256],
            tree_wood: [false; 256],
            debris: [DebrisMode::Vanish; 256],
            density: [0.0; 256],
            chunk: [(0.0, 1.0, 0.0); 256],
            rise: [[[1; SETTLE_REACH]; 2]; 256],
            mortar: [false; 256],
            fracture_cell: [0; 256],
            solid: [false; 256],
            detaches: [false; 256],
        };
        for id in 0..=255u8 {
            let i = id as usize;
            let p = materials.physics(id);
            if id == 0 {
                continue;
            }
            t.supports[i] = p.supports && p.transmits;
            t.foliage[i] = !p.supports && p.debris != DebrisMode::Inert;
            t.stands[i] =
                t.foliage[i] && materials.get(id).flags & crate::materials::FLAG_TREE == 0;
            t.tree_wood[i] =
                p.supports && materials.get(id).flags & crate::materials::FLAG_TREE != 0;
            t.debris[i] = p.debris;
            t.mortar[i] = p.mortar;
            t.solid[i] = materials.solid(id);
            t.detaches[i] = t.foliage[i] && p.foliage_reach > 0;
            t.fracture_cell[i] = super::fracture::cell_voxels(p.fracture_cell_m);
            t.density[i] = p.density.max(0.0);
            t.chunk[i] = (
                p.chunk.0.max(0.0),
                p.chunk.1.max(0.05),
                p.chunk_fraction.clamp(0.0, 1.0),
            );
            let tan = tan_deg((p.repose_deg as f64).clamp(0.0, 89.0));
            let cohesion = (16.0 * p.cohesion_m.max(0.0) as f64).floor() as i64;
            for (c, len) in [(0, 1.0), (1, std::f64::consts::SQRT_2)] {
                for j in 1..=SETTLE_REACH {
                    let a = (j as f64 * len * tan).floor() as i64 + cohesion;
                    t.rise[i][c][j - 1] = a.clamp(1, u16::MAX as i64) as u16;
                }
            }
        }
        t
    }

    /// Whether `m` is granular (sand, gravel, dirt, turf, snow).
    #[inline]
    pub fn granular(&self, m: u8) -> bool {
        m != 0 && self.debris[m as usize] == DebrisMode::Granular
    }
}
