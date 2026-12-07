//! What grows where (simulation.md §13): the [`GrowthSource`] the grass
//! rules ask for blades and the water asks for river flows and whether
//! porous ground soaks, and [`TerrainGrowth`], the default, built on the terrain
//! generator so regrowth looks like generated meadow. A game with other
//! flora implements its own.

use std::cell::RefCell;
use std::sync::Arc;

use glam::IVec3;

use lithium_gen::{ColumnScratch, GeneratorPipeline};

/// What grows where. Implementations must be pure functions of their
/// arguments (and their own fixed configuration, such as a world seed):
/// every machine grows the same voxels.
pub trait GrowthSource: Send + Sync + std::fmt::Debug {
    /// The blade growing on level 0 column `(x, z)`, as `(offset, material)`
    /// pairs, the offset relative to the voxel above the ground voxel.
    fn blade(&self, x: i32, z: i32, emit: &mut dyn FnMut(IVec3, u8));
    /// The surface flow of the rivers in the level 0 chunk column
    /// `(cx, cz)`: `(top water voxel, flow in m/s along x and z)`
    /// (presentation: the shader scrolls river surfaces along it; none by
    /// default).
    fn river_flows(&self, cx: i32, cz: i32, emit: &mut dyn FnMut(IVec3, glam::Vec2)) {
        let _ = (cx, cz, emit);
    }
    /// Whether porous ground soaks up the water lying on it (`false`,
    /// the default: no ground soaks).
    fn soaks(&self) -> bool {
        false
    }
}

thread_local! {
    static COLUMNS: RefCell<ColumnScratch> = RefCell::new(ColumnScratch::default());
}

/// The terrain generator's flora: its blade hash for regrowth, its river
/// flows and, in a world with water, porous ground that soaks.
#[derive(Debug, Clone)]
pub struct TerrainGrowth {
    generator: Arc<GeneratorPipeline>,
}

impl TerrainGrowth {
    /// Growth from `generator`.
    pub fn new(generator: Arc<GeneratorPipeline>) -> Self {
        Self { generator }
    }
}

impl GrowthSource for TerrainGrowth {
    fn blade(&self, x: i32, z: i32, emit: &mut dyn FnMut(IVec3, u8)) {
        let blade = COLUMNS.with(|c| self.generator.blade_at(x, z, &mut c.borrow_mut()));
        if let Some(b) = blade {
            b.voxels(emit);
        }
    }

    fn river_flows(&self, cx: i32, cz: i32, emit: &mut dyn FnMut(IVec3, glam::Vec2)) {
        self.generator.river_flows(cx, cz, emit);
    }

    fn soaks(&self) -> bool {
        self.generator.water().any()
    }
}
