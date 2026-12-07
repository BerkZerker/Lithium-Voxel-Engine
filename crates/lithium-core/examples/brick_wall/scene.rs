//! The brick-wall benchmark scene: a level 0 voxel terrain (flat ground,
//! a flight of voxel steps, a trough, a slope and two side ledges) and a
//! running-bond wall of 8x4x4-voxel masonry bricks with 1-voxel joints,
//! blasted outward with seeded velocities.

use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_core::PackedChunk;
use lithium_core::World;
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::materials::MaterialRegistry;
use lithium_core::object::pack_dense;

/// Level 0 voxels per metre.
pub const VPM: f64 = 16.0;
/// Masonry brick size in voxels (8x4x4).
pub const BRICK_VOX: IVec3 = IVec3::new(8, 4, 4);
/// Masonry brick half extents in metres.
pub const BRICK_HALF: Vec3 = Vec3::new(0.25, 0.125, 0.125);
/// Friction and restitution of every contact (the physics defaults).
pub const FRICTION: f32 = 0.6;
/// See [`FRICTION`].
pub const RESTITUTION: f32 = 0.2;
/// Fixed step.
pub const DT: f32 = 1.0 / 120.0;
/// Level 0 window in chunks (4 m each): 64 x 32 x 64 m, centred on 0.
pub const WINDOW: UVec3 = UVec3::new(16, 8, 16);
/// Material ids of [`materials`].
pub const STONE: u8 = 1;
/// See [`STONE`].
pub const BRICK: u8 = 2;
/// Wall's back face (metres, z).
const WALL_Z: f64 = -8.0;

/// Terrain top (voxel row index of the first air voxel) at voxel column
/// `(x, z)`: everything below is stone.
pub fn ground_height(x: i32, z: i32) -> i32 {
    let zm = z as f64 / VPM;
    let xm = x as f64 / VPM;
    let mut h = if zm < -6.0 {
        0
    } else if zm < 0.0 {
        -4 * (1 + ((zm + 6.0) / 1.5).floor() as i32)
    } else if zm < 6.0 {
        -16
    } else if zm < 14.0 {
        -16 + ((zm - 6.0) * 8.0).floor() as i32
    } else {
        48
    };
    if xm > 12.0 {
        h += 8;
    } else if xm < -12.0 {
        h -= 4;
    }
    h
}

/// The bench's material table: air, stone (terrain) and brick.
pub fn materials() -> MaterialRegistry {
    MaterialRegistry::from_toml(
        r#"
[[material]]
name = "air"

[[material]]
name = "stone"
albedo = [0.42, 0.43, 0.46]
[material.physics]
density = 2600.0

[[material]]
name = "brick"
albedo = [0.6, 0.25, 0.2]
[material.physics]
density = 1900.0
"#,
    )
    .expect("bench material table parses")
}

/// The terrain world: one level 0 window, every chunk loaded, room for
/// thousands of objects (the `bench-objects` feature raises the cap).
pub fn build_world() -> World {
    let mut config = WorldConfig::from_levels(vec![LevelConfig {
        dims: WINDOW,
        max_trace_distance: f32::INFINITY,
    }]);
    config.brick_pool_capacity = 400_000;
    config.chunk_pool_capacity += lithium_core::object::MAX_OBJECTS as u32;
    let mut w = World::new(config);
    w.materials = materials();
    w.wind = lithium_core::wind::WindField::new(lithium_core::wind::WindSettings::default().calm());
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let base = c * 64;
        let (mut lo, mut hi) = (i32::MAX, i32::MIN);
        for z in 0..64 {
            for x in 0..64 {
                let h = ground_height(base.x + x, base.z + z);
                lo = lo.min(h);
                hi = hi.max(h);
            }
        }
        let p = if base.y + 64 <= lo {
            PackedChunk::uniform(STONE)
        } else if base.y >= hi {
            PackedChunk::empty()
        } else {
            pack_dense(|v| {
                let g = base + v;
                if g.y < ground_height(g.x, g.z) {
                    STONE
                } else {
                    0
                }
            })
        };
        w.insert_packed(0, c, &p).expect("bench terrain chunk fits");
    }
    w
}

/// One masonry brick's initial state.
#[derive(Debug, Clone, Copy)]
pub struct BrickInit {
    /// Centre (metres).
    pub position: DVec3,
    /// Linear velocity (m/s).
    pub velocity: Vec3,
    /// Angular velocity (rad/s).
    pub angular_velocity: Vec3,
}

/// Wall shape for a brick count: length in bricks, courses, wythes.
pub fn wall_shape(bricks: usize) -> (usize, usize, usize) {
    match bricks {
        250 => (25, 10, 1),
        1000 => (40, 25, 1),
        4000 => (40, 25, 4),
        n => {
            let len = 40.min(n);
            (len, n.div_ceil(len), 1)
        }
    }
}

/// SplitMix64: the seeded stream of the blast.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [-1, 1).
    fn signed(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
}

/// The blasted wall: `bricks` bricks in running bond with 1-voxel joints
/// on flat ground at z = -8 m, each pushed away from a charge 3 m behind
/// the wall (speed falling with distance, seeded jitter and spin).
pub fn wall(bricks: usize, seed: u64) -> Vec<BrickInit> {
    let (len, courses, wythes) = wall_shape(bricks);
    let pitch = (BRICK_VOX + 1).as_dvec3() / VPM;
    let half = BRICK_HALF.as_dvec3();
    let charge = DVec3::new(0.0, 2.5, WALL_Z - 3.0);
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(bricks);
    'all: for c in 0..courses {
        for w in 0..wythes {
            for i in 0..len {
                if out.len() == bricks {
                    break 'all;
                }
                let bond = if c % 2 == 1 { pitch.x / 2.0 } else { 0.0 };
                let position = DVec3::new(
                    (i as f64 - len as f64 / 2.0) * pitch.x + bond + half.x,
                    1.0 / VPM + c as f64 * pitch.y + half.y,
                    WALL_Z + w as f64 * pitch.z + half.z,
                );
                let d = (position - charge).as_vec3();
                let dist2 = d.length_squared();
                let speed = 14.0 / (1.0 + dist2 / 9.0) * (1.0 + 0.2 * rng.signed());
                let jitter = Vec3::new(rng.signed(), rng.signed(), rng.signed()) * 0.3;
                let mut velocity = (d.normalize() + jitter).normalize() * speed;
                velocity.y = velocity.y.min(6.0);
                let angular_velocity = Vec3::new(rng.signed(), rng.signed(), rng.signed()) * 4.0;
                out.push(BrickInit {
                    position,
                    velocity,
                    angular_velocity,
                });
            }
        }
    }
    out
}

/// Whether a brick centre has fallen through the terrain (more than
/// 0.15 m below the ground surface under it) or left the window.
pub fn fell_through(p: DVec3) -> bool {
    let half = WINDOW.as_dvec3() * 2.0;
    if p.x.abs() >= half.x || p.z.abs() >= half.z {
        return true;
    }
    let v = (p * VPM).floor().as_ivec3();
    let top = ground_height(v.x, v.z) as f64 / VPM;
    p.y < top - 0.15
}
