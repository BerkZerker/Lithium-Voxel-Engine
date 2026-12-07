//! World configuration: level windows and pool capacities (§4.4, §4.5).

use glam::UVec3;
use thiserror::Error;

use crate::consts::MAX_LEVELS;
use crate::coords::chunk_size_m;
use crate::raycast::MAX_CHUNK_STEPS;

/// Largest `dims.x + dims.y + dims.z` of a level window. A straight line
/// crosses at most `dims.x + dims.y + dims.z - 2` chunks of a window, and
/// both tracers stop a level's chunk walk after [`MAX_CHUNK_STEPS`]
/// (`common.wgsl` mirrors it), so a larger window could skip geometry.
pub const MAX_WINDOW_DIM_SUM: u32 = MAX_CHUNK_STEPS + 2;

/// Why a [`WorldConfig`] cannot build a world.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum ConfigError {
    /// Not `1..=MAX_LEVELS` levels.
    #[error("{0} levels; 1..={MAX_LEVELS} are supported")]
    LevelCount(usize),
    /// A window with a zero dimension.
    #[error("level {level} window {dims} has a zero dimension")]
    EmptyWindow {
        /// Level index.
        level: usize,
        /// Its window size in chunks.
        dims: UVec3,
    },
    /// A window the chunk walk cannot cross (see [`MAX_WINDOW_DIM_SUM`]).
    #[error(
        "level {level} window {dims}: dims.x + dims.y + dims.z must be at most {MAX_WINDOW_DIM_SUM} (MAX_CHUNK_STEPS + 2)"
    )]
    WindowTooLarge {
        /// Level index.
        level: usize,
        /// Its window size in chunks.
        dims: UVec3,
    },
    /// A pool larger than a pool reference can index
    /// ([`crate::BrickRef::MAX_POOL_INDEX`]).
    #[error("pool capacity {0} is over 2^31 entries")]
    PoolTooLarge(u32),
    /// A simulation margin past [`MAX_SIM_MARGIN`].
    #[error("simulation margin of {0} chunks; at most {MAX_SIM_MARGIN} are supported")]
    SimMarginTooLarge(u32),
}

/// Largest [`WorldConfig::sim_margin`], chunks: level 0's window stays
/// at most 96 chunks wide (a 32-wide traced cube plus the margin on both
/// sides), inside the 128-bit rows of the chunk distance field and the
/// world limit's margin ([`crate::consts::WORLD_LIMIT_MARGIN_VOXELS`]).
pub const MAX_SIM_MARGIN: u32 = 32;

/// Default simulation reach in metres.
pub const DEFAULT_SIM_REACH_M: u32 = 96;

/// Level 0 chunks the simulation runs past the camera's chunk in every
/// horizontal direction for a window of `dims` with `margin` chunks of
/// simulation margin: the window's nearest face less the one chunk of
/// moving water's parking ring (`lithium-sim` `state::window`).
pub fn sim_reach_chunks(dims: UVec3, margin: u32) -> u32 {
    (dims.x.min(dims.z).saturating_sub(1) / 2 + margin).saturating_sub(1)
}

/// The smallest simulation margin whose reach ([`sim_reach_chunks`],
/// times the level 0 chunk's 4 m) is at least `reach_m` for a traced
/// level 0 cube of `dims`, at most [`MAX_SIM_MARGIN`].
pub fn sim_margin_for(dims: UVec3, reach_m: f32) -> u32 {
    let want = (reach_m.max(0.0) / chunk_size_m(0)).ceil() as u32;
    want.saturating_sub(sim_reach_chunks(dims, 0))
        .min(MAX_SIM_MARGIN)
}

/// Per-level window configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelConfig {
    /// Window size in chunks.
    pub dims: UVec3,
    /// Metres; rays beyond this distance switch to the next level.
    pub max_trace_distance: f32,
}

/// Everything needed to construct a [`crate::World`].
///
/// Two kinds of fields. **Machine fields** decide what a machine keeps
/// resident and draws, and may differ between machines in one session:
/// `levels` (window sizes and trace distances), the pool capacities,
/// `edited_store_cap_bytes` and `attribute_page_capacity`. The app fills
/// them from its per-machine settings and quality presets (`lithium-app`
/// `settings::MachineSettings`); core never reads those settings.
/// **Session fields** change what the world does and must be equal for
/// every participant: `fracture_seed`. The simulation and physics run in
/// level 0's loaded window, so a smaller window simulates less; the
/// built-in presets keep level 0's `dims` at the default.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldConfig {
    /// Levels from finest (lod 0) to coarsest. At most [`MAX_LEVELS`].
    pub levels: Vec<LevelConfig>,
    /// The brick pool's size in bricks (576 bytes each): fixed while the
    /// world runs. The GPU mirror allocates the same slots once
    /// (`GpuWorld`), so it must fit one storage binding with the mirror's
    /// receiving bricks. A game sizes it for the densest view of its
    /// windows ([`WorldConfig::worst_brick_pool`]). Streaming stops short
    /// of it by the reserve.
    pub brick_pool_capacity: u32,
    /// Share of the brick pool, per mille, that streaming leaves free for
    /// edits and simulation writes
    /// ([`WorldConfig::streaming_brick_limit`]): a full window stops
    /// streaming before an edit, fire or water ever finds the pool full.
    pub brick_reserve_permille: u32,
    /// Maximum live chunks (2112 bytes each).
    pub chunk_pool_capacity: u32,
    /// Soft cap on the memory of edited chunks kept outside their window
    /// ([`crate::EditedChunks::stored_bytes`]); over it, new brush edits
    /// fail with [`crate::WorldError::EditedStoreFull`]. `None`: no cap.
    pub edited_store_cap_bytes: Option<usize>,
    /// Attribute pages the GPU mirror holds (each one level 0 brick's
    /// values for every attribute layer, [`crate::attr::ATTR_PAGE_WORDS`]
    /// words): [`crate::World::set_attribute`] fails past it.
    pub attribute_page_capacity: u32,
    /// **Session field.** Seed of the Voronoi fracture cells of brittle
    /// rock (`destruction-math.md` §3a): the app folds the
    /// generator seed into it ([`WorldConfig::fracture_seed_of`]), so a
    /// world's rock cracks along the same cells in every event, on every
    /// peer and in a replay.
    pub fracture_seed: u32,
    /// Level 0 chunks kept loaded past the traced cube on each horizontal
    /// face, for the simulation only: level 0's window is
    /// `levels[0].dims` plus twice this along x and z, the tracers read
    /// only the cube ([`crate::Level::trace_margin`]), and the rules,
    /// water and physics run in the whole window. A machine field like
    /// the windows, but it changes what the world does (how far water
    /// moves), so a recording keeps level 0's window and a replay needs
    /// the same. 0 (the default here; the app asks for
    /// [`DEFAULT_SIM_REACH_M`]): the window is the cube.
    pub sim_margin: u32,
}

/// Default [`WorldConfig::edited_store_cap_bytes`]: 1 GiB of stored
/// deltas (a grown oak about 260 KB, one snow layer over the 128 m
/// distance about 32 MB).
pub const DEFAULT_EDITED_STORE_CAP_BYTES: usize = 1 << 30;

/// Default [`WorldConfig::attribute_page_capacity`]: 4096 pages, 32 MiB of
/// GPU memory with the four layers a page holds.
pub const DEFAULT_ATTRIBUTE_PAGE_CAPACITY: u32 = 4096;

/// Default brick pool size: what the default six levels with the default
/// simulation distance hold at worst ([`WorldConfig::worst_brick_pool`]
/// gives 2.44M), 1.44 GB. The app sizes the pool from its windows; this
/// is for worlds built without it (tests, tools), which reserve the
/// address space and use memory only for the bricks they hold.
pub const DEFAULT_BRICK_POOL_CAPACITY: u32 = 2_500_000;

/// Pool chunks a window's chunk column may hold
/// ([`WorldConfig::chunk_capacity_for`]). Only mixed chunks take a pool
/// entry (empty and uniform chunks live in the table slot), and the
/// surface is two-dimensional: `gen-stats` measured at most 2.5 mixed
/// chunks per column (31-wide cubes, mountains, unit b). A cube window
/// sized one per slot would hold 31 per column, about 120 MB more GPU
/// memory at four levels for nothing; 16 keeps a margin of six over the
/// measured worst. A full pool leaves the farthest chunks unloaded
/// (`ChunkPoolFull`), it never corrupts the world.
pub const CHUNK_ROWS_PER_COLUMN: u32 = 16;

/// Default [`WorldConfig::brick_reserve_permille`]: 4 % of the pool.
pub const DEFAULT_BRICK_RESERVE_PERMILLE: u32 = 40;

/// The most mixed bricks a level window holds per brick column (its
/// `dims.x * dims.z * 64` columns of 8 bricks a chunk), in tenths: level
/// 0, levels 1 to 4, coarser levels. A fixed pool is sized for the worst
/// worst case, so these reflect the densest measured views rather than
/// typical ones: closed jungle at 96 m simulation distance reached
/// 1.76M, 1.88M and 1.97M bricks across five, six and seven levels
/// (adding 1.9 and 1.6 per column for levels 6 and 7), and peak flight
/// reached 2.23M at six levels. A typical view holds about half as many
/// (3.2, 2.3, 1.8 and 1.7 per column at the start camera).
pub const WORST_BRICKS_PER_COLUMN_TENTHS: [u64; 3] = [70, 42, 24];

/// Default side of every level window in chunks (unit b): an odd side
/// centres the camera chunk exactly, and 31 hands over at 15 chunks (60 m
/// x 2^L) and keeps the bricks at the spawn within 3 % of the old 32-wide
/// flat box.
pub const DEFAULT_WINDOW: u32 = 31;

impl LevelConfig {
    /// The level table of `n` levels (`1..=MAX_LEVELS`) of cubes `window`
    /// chunks a side, keeping LOD transitions and render distance
    /// independent of view axis. Every level but the coarsest hands over at
    /// the Euclidean distance of the sphere inscribed in its window, the
    /// same in every direction; the coarsest traces to its window's faces,
    /// so the view reaches as
    /// far up and down as sideways.
    pub fn cubes(n: usize, window: u32) -> Vec<Self> {
        let n = n.clamp(1, MAX_LEVELS);
        (0..n)
            .map(|i| {
                let coarsest = i + 1 == n;
                let dims = UVec3::splat(window);
                Self {
                    dims,
                    max_trace_distance: if coarsest {
                        f32::INFINITY
                    } else {
                        Self::inscribed_distance(dims, i as u8)
                    },
                }
            })
            .collect()
    }

    /// The largest trace distance whose sphere around the camera stays
    /// inside the window wherever the camera is in its centre chunk:
    /// `(min(dims.x, dims.z) - 1) / 2` chunks (integer division),
    /// horizontally (a cube's sphere also fits vertically). The camera
    /// chunk sits at index `d / 2`, so the window reaches at least
    /// `d / 2` chunks below the camera and more than `d - d / 2 - 1`
    /// above it: 15 chunks for both 31 and 32. Beyond it the window edge, not the
    /// distance, ends the level, so the transition is box-shaped and
    /// jumps by a chunk whenever the window recentres.
    pub fn inscribed_distance(dims: UVec3, lod: u8) -> f32 {
        let half = dims.x.min(dims.z).saturating_sub(1) / 2;
        half as f32 * chunk_size_m(lod)
    }
}

impl LevelConfig {
    /// The most mixed bricks this window (level `level`) holds: its
    /// brick columns times [`WORST_BRICKS_PER_COLUMN_TENTHS`].
    pub fn worst_bricks(&self, level: usize) -> u64 {
        let columns = self.dims.x as u64 * self.dims.z as u64 * 64;
        let tenths = WORST_BRICKS_PER_COLUMN_TENTHS[match level {
            0 => 0,
            1..=4 => 1,
            _ => 2,
        }];
        (columns * tenths).div_ceil(10)
    }
}

impl Default for WorldConfig {
    fn default() -> Self {
        Self::with_level_count(6)
    }
}

impl WorldConfig {
    /// Check the config can build a world: `1..=MAX_LEVELS` levels,
    /// every window non-empty and within [`MAX_WINDOW_DIM_SUM`], and every
    /// pool at most [`crate::BrickRef::MAX_POOL_INDEX`] entries.
    /// [`crate::World::new`] panics on a config that fails this, so check
    /// configs built from user input first.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let pools = [self.brick_pool_capacity, self.chunk_pool_capacity];
        if let Some(&capacity) = pools
            .iter()
            .find(|&&c| c > crate::refs::BrickRef::MAX_POOL_INDEX)
        {
            return Err(ConfigError::PoolTooLarge(capacity));
        }
        if !(1..=MAX_LEVELS).contains(&self.levels.len()) {
            return Err(ConfigError::LevelCount(self.levels.len()));
        }
        for (level, l) in self.levels.iter().enumerate() {
            let dims = l.dims;
            if dims.min_element() == 0 {
                return Err(ConfigError::EmptyWindow { level, dims });
            }
            if dims.element_sum() > MAX_WINDOW_DIM_SUM {
                return Err(ConfigError::WindowTooLarge { level, dims });
            }
        }
        if self.sim_margin > MAX_SIM_MARGIN {
            return Err(ConfigError::SimMarginTooLarge(self.sim_margin));
        }
        Ok(())
    }

    /// The window of level `i` as the world holds it: the traced window
    /// `levels[i].dims`, for level 0 widened by [`WorldConfig::sim_margin`]
    /// on each horizontal face.
    pub fn window_dims(&self, i: usize) -> UVec3 {
        let d = self.levels[i].dims;
        if i == 0 {
            d + UVec3::new(2 * self.sim_margin, 0, 2 * self.sim_margin)
        } else {
            d
        }
    }

    /// This config with `margin` chunks of simulation margin
    /// ([`WorldConfig::sim_margin`]) and its chunk pool sized for the
    /// wider window.
    pub fn with_sim_margin(mut self, margin: u32) -> Self {
        self.sim_margin = margin;
        self.chunk_pool_capacity = Self::chunk_capacity_with(&self.levels, margin);
        self
    }

    /// A config with the given levels, default brick capacity and a chunk
    /// capacity sized from the windows.
    pub fn from_levels(levels: Vec<LevelConfig>) -> Self {
        let chunk_pool_capacity = Self::chunk_capacity_for(&levels);
        Self {
            levels,
            brick_pool_capacity: DEFAULT_BRICK_POOL_CAPACITY,
            brick_reserve_permille: DEFAULT_BRICK_RESERVE_PERMILLE,
            chunk_pool_capacity,
            edited_store_cap_bytes: Some(DEFAULT_EDITED_STORE_CAP_BYTES),
            attribute_page_capacity: DEFAULT_ATTRIBUTE_PAGE_CAPACITY,
            fracture_seed: 0,
            sim_margin: 0,
        }
    }

    /// The fracture seed of a world generated from `seed` (its two
    /// halves folded together).
    pub fn fracture_seed_of(seed: u64) -> u32 {
        (seed ^ seed >> 32) as u32
    }

    /// The default config with `n` levels (`1..=MAX_LEVELS`): cubes of
    /// the default side ([`LevelConfig::cubes`], [`DEFAULT_WINDOW`]).
    pub fn with_level_count(n: usize) -> Self {
        Self::from_levels(LevelConfig::cubes(n, DEFAULT_WINDOW))
    }

    /// The most mixed bricks the level windows hold together
    /// ([`LevelConfig::worst_bricks`]), level 0's simulation margin
    /// included.
    pub fn worst_window_bricks(&self) -> u64 {
        self.levels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                LevelConfig {
                    dims: self.window_dims(i),
                    ..*l
                }
                .worst_bricks(i)
            })
            .sum()
    }

    /// The brick pool these windows need: the most bricks they hold plus
    /// the edit and simulation reserve on top, so streaming's limit
    /// ([`WorldConfig::streaming_brick_limit`]) is the windows' worst.
    pub fn worst_brick_pool(&self) -> u32 {
        let keep = 1000 - self.brick_reserve_permille.min(500) as u64;
        (self.worst_window_bricks() * 1000)
            .div_ceil(keep)
            .min(u32::MAX as u64) as u32
    }

    /// Live bricks streaming may fill the pool to: the capacity less the
    /// reserve for edits and simulation writes.
    pub fn streaming_brick_limit(&self) -> u32 {
        let reserve =
            self.brick_pool_capacity as u64 * self.brick_reserve_permille.min(500) as u64 / 1000;
        self.brick_pool_capacity - reserve as u32
    }

    /// Chunk pool capacity: one chunk per table slot across all levels (a
    /// slot holds at most one chunk), at most [`CHUNK_ROWS_PER_COLUMN`]
    /// per chunk column of a window, plus 1/16 slack for in-flight inserts,
    /// plus a fixed 64 so that small windows (tests, tools), where 1/16 is
    /// a handful, still have room for the chunks an edit materialises
    /// before it collapses them, plus one brick table per dynamic object
    /// (`object::MAX_OBJECTS`).
    pub fn chunk_capacity_for(levels: &[LevelConfig]) -> u32 {
        Self::chunk_capacity_with(levels, 0)
    }

    /// [`WorldConfig::chunk_capacity_for`] with level 0 widened by a
    /// simulation margin of `margin` chunks.
    pub fn chunk_capacity_with(levels: &[LevelConfig], margin: u32) -> u32 {
        let slots: u32 = levels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let m = if i == 0 { 2 * margin } else { 0 };
                (l.dims.x + m) * (l.dims.z + m) * l.dims.y.min(CHUNK_ROWS_PER_COLUMN)
            })
            .sum();
        slots
            + slots / 16
            + 64
            + crate::object::MAX_OBJECTS as u32
            + crate::object::MAX_OBJECT_PARTS as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows the chunk walk cannot cross are rejected.
    #[test]
    fn oversized_windows_are_rejected() {
        assert_eq!(WorldConfig::default().validate(), Ok(()));
        let with = |dims: UVec3| {
            WorldConfig::from_levels(vec![LevelConfig {
                dims,
                max_trace_distance: f32::INFINITY,
            }])
            .validate()
        };
        assert_eq!(with(UVec3::new(48, 2, 48)), Ok(()));
        assert_eq!(
            with(UVec3::new(48, 3, 48)),
            Err(ConfigError::WindowTooLarge {
                level: 0,
                dims: UVec3::new(48, 3, 48)
            })
        );
        assert!(matches!(
            with(UVec3::new(4, 0, 4)),
            Err(ConfigError::EmptyWindow { .. })
        ));
        assert_eq!(
            WorldConfig::from_levels(Vec::new()).validate(),
            Err(ConfigError::LevelCount(0))
        );
    }

    /// The pool the windows are expected to need follows them (fewer
    /// levels need less), and streaming stops short of the reserve.
    #[test]
    fn the_worst_pool_follows_the_windows() {
        let at = |n: usize| {
            let levels = LevelConfig::cubes(n, DEFAULT_WINDOW);
            let margin = sim_margin_for(levels[0].dims, DEFAULT_SIM_REACH_M as f32);
            WorldConfig::from_levels(levels).with_sim_margin(margin)
        };
        // The densest views measured (the constant's docs) fit under the
        // streaming limit of a pool of the worst size, the six-level
        // flight with 5 % to spare.
        let pools: Vec<u64> = [5, 6, 7]
            .iter()
            .map(|&n| at(n).worst_window_bricks())
            .collect();
        assert!(pools[0] > 1_759_262 * 119 / 100, "{pools:?}");
        assert!(pools[1] > 2_230_000 * 105 / 100, "{pools:?}");
        assert!(pools[2] > 1_971_511 * 119 / 100, "{pools:?}");
        // Every level count's pool and a quarter of receiving bricks fit
        // one storage binding of 2,047 MB (3,726,449 bricks).
        let most = at(crate::consts::MAX_LEVELS).worst_brick_pool() as u64;
        assert!(most * 5 / 4 <= 3_726_449, "{most}");
        assert!(at(3).worst_brick_pool() < at(6).worst_brick_pool());
        let c = WorldConfig::default();
        assert_eq!(c.streaming_brick_limit(), 2_400_000);
        let none = WorldConfig {
            brick_reserve_permille: 0,
            ..WorldConfig::default()
        };
        assert_eq!(none.streaming_brick_limit(), none.brick_pool_capacity);
        assert_eq!(none.worst_brick_pool() as u64, none.worst_window_bricks());
    }

    #[test]
    fn defaults_match_architecture() {
        let c = WorldConfig::default();
        assert_eq!(c.levels.len(), 6);
        assert_eq!(c.brick_pool_capacity, DEFAULT_BRICK_POOL_CAPACITY);
        assert!(c.chunk_pool_capacity >= 6 * 31 * 31 * CHUNK_ROWS_PER_COLUMN);
        assert!(c.levels.iter().all(|l| l.dims == UVec3::splat(31)));
        assert!(c.levels[5].max_trace_distance.is_infinite());
        let c2 = WorldConfig::with_level_count(2);
        assert_eq!(c2.levels.len(), 2);
        assert_eq!(c2.levels[0].max_trace_distance, 60.0);
        assert!(c2.levels[1].max_trace_distance.is_infinite());
        assert_eq!(c, WorldConfig::with_level_count(6));
        for (i, l) in c.levels.iter().take(5).enumerate() {
            assert_eq!(
                l.max_trace_distance,
                LevelConfig::inscribed_distance(l.dims, i as u8)
            );
        }
        let c6 = WorldConfig::with_level_count(9);
        assert_eq!(c6.levels.len(), MAX_LEVELS);
        assert!(c6.levels[3].max_trace_distance.is_finite());
    }

    /// Unit b: cube distances double per level, the default side passes
    /// the chunk-walk limit at every level count, and odd and even sides
    /// hand over at the same sphere.
    #[test]
    fn cube_levels() {
        let c = LevelConfig::cubes(6, DEFAULT_WINDOW);
        assert!(c.iter().all(|l| l.dims == UVec3::splat(31)));
        let d: Vec<f32> = c.iter().map(|l| l.max_trace_distance).collect();
        assert_eq!(d, [60.0, 120.0, 240.0, 480.0, 960.0, f32::INFINITY]);
        for n in 1..=MAX_LEVELS {
            let w = WorldConfig::from_levels(LevelConfig::cubes(n, DEFAULT_WINDOW));
            assert_eq!(w.validate(), Ok(()));
        }
        // Odd and even sides hand over at the same sphere.
        for d in [31, 32] {
            assert_eq!(LevelConfig::inscribed_distance(UVec3::splat(d), 0), 60.0);
        }
        assert_eq!(
            WorldConfig::from_levels(LevelConfig::cubes(1, 33)).validate(),
            Err(ConfigError::WindowTooLarge {
                level: 0,
                dims: UVec3::splat(33)
            })
        );
    }
}
