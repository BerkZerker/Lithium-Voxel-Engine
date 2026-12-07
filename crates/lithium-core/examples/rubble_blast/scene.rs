//! The scene: flat stone ground, and on it a block of 8x4x4-voxel masonry
//! bricks set one voxel apart in a weak filler that a blast clears whole,
//! so one explosive event frees every brick as its own piece.

use glam::{IVec3, UVec3};
use lithium_core::PackedChunk;
use lithium_core::World;
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::materials::MaterialRegistry;
use lithium_core::object::pack_dense;

/// Masonry brick size in voxels.
pub const BRICK_VOX: IVec3 = IVec3::new(8, 4, 4);
/// Level 0 window in chunks (4 m each): 64 m on every axis, centred on 0,
/// so thrown bricks stay inside it.
pub const WINDOW: UVec3 = UVec3::new(16, 16, 16);
/// Material ids of [`materials`].
pub const STONE: u8 = 1;
/// See [`STONE`].
pub const BRICK: u8 = 2;
/// See [`STONE`].
pub const FILLER: u8 = 3;

/// Stone ground and bricks too hard for the blast to break, and a filler
/// it clears entirely (it vanishes, so it leaves no remnants or
/// deposits behind).
pub fn materials() -> MaterialRegistry {
    MaterialRegistry::from_toml(
        r#"
[[material]]
name = "air"

[[material]]
name = "stone"
albedo = [0.42, 0.43, 0.46]
[material.physics]
drain = 1000.0
halo = 0.0625
density = 2600.0
debris = "rigid"
decay_per_m = 1.0

[[material]]
name = "brick"
albedo = [0.6, 0.25, 0.2]
[material.physics]
drain = 1000.0
halo = 0.0625
density = 1900.0
debris = "rigid"
decay_per_m = 1.0

[[material]]
name = "filler"
albedo = [0.8, 0.8, 0.7]
[material.physics]
drain = 0.01
halo = 0.0625
brittleness = 1.0
density = 300.0
debris = "vanish"
decay_per_m = 1.0
noise = 0.0
"#,
    )
    .expect("scene material table parses")
}

/// Most bricks in one block (one blast: the event cap is 1,024).
pub const BLOCK_BRICKS: usize = 1000;
/// Blocks per row, and the distance between block centres in voxels
/// (12 m).
const BLOCKS_PER_ROW: usize = 4;
const BLOCK_SPACING: i32 = 192;

/// One block of bricks in filler, freed by one blast.
#[derive(Debug, Clone, Copy)]
pub struct Block {
    /// Min corner of the block's voxel box.
    pub lo: IVec3,
    /// Bricks per axis.
    pub shape: IVec3,
    /// Bricks in it (the first in x, z, y order of `shape`).
    pub bricks: usize,
}

impl Block {
    /// The voxel box `[lo, hi)`: bricks at a pitch of the brick plus one,
    /// with a filler skin.
    pub fn hi(&self) -> IVec3 {
        self.lo + self.shape * (BRICK_VOX + 1) + 1
    }

    /// The blast's origin: a filler voxel at the block's centre.
    pub fn charge(&self) -> IVec3 {
        self.lo + (self.shape / 2) * (BRICK_VOX + 1)
    }

    /// Material of voxel `v` inside the box.
    fn voxel(&self, v: IVec3) -> u8 {
        let pitch = BRICK_VOX + 1;
        let d = v - self.lo - 1;
        let cell = d.div_euclid(pitch);
        let inside = d.rem_euclid(pitch).cmplt(BRICK_VOX).all()
            && cell.cmpge(IVec3::ZERO).all()
            && cell.cmplt(self.shape).all();
        let s = self.shape;
        let index = (cell.y * s.z * s.x + cell.z * s.x + cell.x) as usize;
        if inside && index < self.bricks {
            BRICK
        } else {
            FILLER
        }
    }
}

/// Bricks per axis for a block of `bricks`: about a cube.
fn block_shape(bricks: usize) -> IVec3 {
    let mut n = 1;
    while n * n * n < bricks {
        n += 1;
    }
    IVec3::new(n as i32, bricks.div_ceil(n * n) as i32, n as i32)
}

/// `bricks` split into blocks of at most [`BLOCK_BRICKS`], in rows of
/// four 12 m apart, centred on the origin, standing on y = 0.
pub fn blocks(bricks: usize) -> Vec<Block> {
    let n = bricks.div_ceil(BLOCK_BRICKS).max(1);
    let rows = n.div_ceil(BLOCKS_PER_ROW);
    let cols = n.min(BLOCKS_PER_ROW);
    (0..n)
        .map(|i| {
            let b = (bricks - i * BLOCK_BRICKS).min(BLOCK_BRICKS);
            let shape = block_shape(b);
            let size = shape * (BRICK_VOX + 1) + 1;
            let centre = IVec3::new(
                (2 * (i % BLOCKS_PER_ROW) as i32 - cols as i32 + 1) * BLOCK_SPACING / 2,
                0,
                (2 * (i / BLOCKS_PER_ROW) as i32 - rows as i32 + 1) * BLOCK_SPACING / 2,
            );
            Block {
                lo: centre - IVec3::new(size.x / 2, 0, size.z / 2),
                shape,
                bricks: b,
            }
        })
        .collect()
}

/// Material of global voxel `v`: ground below y = 0, then the blocks.
fn voxel(v: IVec3, blocks: &[Block]) -> u8 {
    if v.y < 0 {
        return STONE;
    }
    blocks
        .iter()
        .find(|b| v.cmpge(b.lo).all() && v.cmplt(b.hi()).all())
        .map_or(0, |b| b.voxel(v))
}

/// The world: one level 0 window, every chunk loaded, the blocks on the
/// ground.
pub fn build_world(blocks: &[Block]) -> World {
    let mut config = WorldConfig::from_levels(vec![LevelConfig {
        dims: WINDOW,
        max_trace_distance: f32::INFINITY,
    }]);
    config.brick_pool_capacity = 400_000;
    let mut w = World::new(config);
    w.materials = materials();
    w.wind = lithium_core::wind::WindField::new(lithium_core::wind::WindSettings::default().calm());
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let base = c * 64;
        let touches = |b: &Block| (base + 64).cmpgt(b.lo).all() && base.cmplt(b.hi()).all();
        let p = if base.y + 64 <= 0 {
            PackedChunk::uniform(STONE)
        } else if base.y >= 0 && !blocks.iter().any(touches) {
            PackedChunk::empty()
        } else {
            pack_dense(|v| voxel(base + v, blocks))
        };
        w.insert_packed(0, c, &p).expect("scene chunk fits");
    }
    w
}
