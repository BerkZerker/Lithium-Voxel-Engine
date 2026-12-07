//! The world uniform the tracers read (`WorldUniform` in
//! `common.wgsl`): per level window, the level count, capacities
//! and material sets.

use super::GpuWorld;
use super::object_grid::ObjectGridInfo;
use bytemuck::{Pod, Zeroable};
use glam::DVec3;
use lithium_core::World;
use lithium_core::consts::MAX_LEVELS;
use lithium_core::coords::{chunk_size_m, voxels_per_m};

/// Per-level window description for the tracer: the level's *traced box*,
/// the window less level 0's simulation margin (`Level::trace_margin`; the
/// margin is loaded for the simulation only and its table entries are
/// `UNLOADED`), addressed in the window's toroidal table. Without a margin
/// the box is the window.
///
/// WGSL twin: `LevelInfo` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct LevelInfo {
    /// Traced box min corner chunk (absolute level chunk coords).
    pub origin_chunk: [i32; 3],
    /// Level of detail (voxel edge `2^lod / 16` m).
    pub lod: u32,
    /// Window size in chunks (the table's toroidal size).
    pub dims: [u32; 3],
    /// Offset of this level's table in `level_tables` (in `ChunkRef`s).
    pub table_offset: u32,
    /// Traced box min corner in metres relative to the render origin.
    pub base_rel_m: [f32; 3],
    /// Voxels per metre at this level.
    pub voxels_per_m: f32,
    /// Traced box size in metres (whole chunks: `level_traced_dims`).
    pub extent_m: [f32; 3],
    /// Trace distance in metres (infinity sent as [`INFINITE_DISTANCE`]).
    pub max_trace_distance: f32,
    /// `origin_chunk.rem_euclid(dims)`: the toroidal slot of the traced
    /// box's min corner, so the chunk DDA needs no integer division.
    pub origin_mod: [i32; 3],
    /// Top face (metres, relative to the render origin) of the highest
    /// window row holding a chunk that is not `EMPTY` (unloaded counts as
    /// solid) in the table the GPU has; the window's bottom if none. An
    /// upward ray above it can only meet empty chunks in this level, so
    /// the tracer ends the level's chunk DDA there (sky rays, §5).
    pub solid_top_m: f32,
}

const _: () = assert!(size_of::<LevelInfo>() == 80);

/// What "infinite" trace distance is sent as (kept finite for fast-math).
pub const INFINITE_DISTANCE: f32 = 1e30;

/// The `levels` uniform buffer contents.
///
/// WGSL twin: `WorldUniform` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct WorldUniform {
    /// Levels, finest first; entries past `level_count` are zero.
    pub levels: [LevelInfo; MAX_LEVELS],
    /// Number of valid levels.
    pub level_count: u32,
    /// Brick buffer capacity (entries).
    pub brick_capacity: u32,
    /// Chunk buffer capacity (entries).
    pub chunk_capacity: u32,
    /// Objects in the `objects` buffer (0: the tracers skip objects).
    pub object_count: u32,
    /// Translucent materials, bit `m` of word `m / 32` (the tracers read it
    /// instead of the palette, a uniform read).
    pub translucent: [u32; 8],
    /// GPU attribute layer of the liquids' display levels
    /// ([`lithium_core::water::WATER_LEVEL_LAYER`]), `ATTR_NONE` until the
    /// water simulation writes one: primary rays cut partial liquid
    /// voxels at their level.
    pub water_layer: u32,
    /// ReSTIR DI's light reach in level 0 chunks
    /// ([`crate::lights::LIGHT_REACH_CHUNKS`]): a bounce ray drops the
    /// emission of world emitters inside it, which the light list covers.
    pub light_reach: [u32; 3],
    /// Materials of the blade sway class, bit `m` of word `m / 32` (the
    /// foliage walks read it instead of the palette).
    pub sway_blade: [u32; 8],
    /// Materials of the tree sway class.
    pub sway_tree: [u32; 8],
    /// Materials of the flutter sway class (leaves, `FLAG_FLUTTER` without
    /// `FLAG_FLUTTER_B`), as `sway_blade`.
    pub sway_flutter: [u32; 8],
    /// Materials of the opposite flutter class (`FLAG_FLUTTER_B`).
    pub sway_flutter_b: [u32; 8],
    /// Where the object grid lies (zero dims without objects).
    pub object_grid: ObjectGridInfo,
    /// Where the mover grid lies: the object boxes widened by
    /// `OBJECT_GRID_PAD`, for the light pages' mover tests.
    pub mover_grid: ObjectGridInfo,
    /// The render origin minus the ray-query structures' origin, metres
    /// (`Accel`): added to a render-relative ray origin to get the
    /// structures' space; zero without them. Here rather than in a uniform
    /// of its own: one buffer binding fewer against Metal's budget.
    pub rq_offset: [f32; 3],
    /// Brick pool slots ever handed out (the CPU pool's high-water mark,
    /// `Pool::len`): the slots from it to `brick_capacity` hold no brick,
    /// so the sway's check skips them.
    pub brick_high: u32,
    /// GPU attribute layer of the wear's share of toughness
    /// ([`lithium_core::destruct::WEAR_LAYER`]), `ATTR_NONE` until
    /// anything is worn: the primary pass draws cracks from it.
    pub wear_layer: u32,
    /// Padding to 16 bytes.
    pub _pad: [u32; 3],
}

const _: () = assert!(size_of::<WorldUniform>() == 960);

impl GpuWorld {
    /// Write the per-level uniform (and the object count of the last
    /// [`GpuWorld::update_objects`]) for `render_origin`. `trace_distance`
    /// maps `(level, configured distance)` to the distance to use (per
    /// level overrides and LOD bias, see
    /// `RenderSettings::trace_distance`). Cheap (400 bytes); call every
    /// frame after [`GpuWorld::upload_dirty`].
    pub fn update_levels(
        &mut self,
        queue: &wgpu::Queue,
        world: &World,
        render_origin: DVec3,
        trace_distance: impl Fn(usize, f32) -> f32,
    ) {
        let mut u = WorldUniform::zeroed();
        for (i, l) in world.levels.iter().enumerate().take(MAX_LEVELS) {
            let chunk_m = chunk_size_m(l.lod) as f64;
            let origin = self.upload.table_origins[i];
            // The level as the tracers read it: its traced box (level 0's
            // simulation margin is loaded but not traced), whose corner is
            // the render origin's at level 0, so a margin changes no
            // render-relative number.
            let origin = origin + l.trace_margin_v();
            let base = origin.as_dvec3() * chunk_m - render_origin;
            let dist = trace_distance(i, l.max_trace_distance);
            let top_row = self.upload.table_tops[i].unwrap_or(origin.y);
            u.levels[i] = LevelInfo {
                origin_chunk: origin.to_array(),
                lod: l.lod as u32,
                dims: l.dims.to_array(),
                table_offset: self.upload.table_offsets[i],
                base_rel_m: base.as_vec3().to_array(),
                voxels_per_m: voxels_per_m(l.lod),
                extent_m: (l.trace_dims().as_dvec3() * chunk_m).as_vec3().to_array(),
                max_trace_distance: dist.min(INFINITE_DISTANCE),
                origin_mod: origin.rem_euclid(l.dims.as_ivec3()).to_array(),
                solid_top_m: (top_row as f64 * chunk_m - render_origin.y) as f32,
            };
        }
        u.level_count = world.levels.len().min(MAX_LEVELS) as u32;
        u.brick_capacity = self.slots.bricks;
        u.brick_high = world.bricks.len().min(self.slots.bricks);
        u.chunk_capacity = self.chunk_capacity;
        u.object_count = self.object_mirror.count;
        u.object_grid = self.object_mirror.grid.info;
        u.object_grid.base += self.chunk_capacity;
        u.mover_grid = self.object_mirror.grid.mover_info;
        u.mover_grid.base += self.chunk_capacity;
        u.translucent = self.upload.census.mask();
        [u.sway_blade, u.sway_tree, u.sway_flutter, u.sway_flutter_b] =
            self.upload.sway.class_masks();
        u.light_reach = self.light_reach.to_array();
        u.water_layer = world
            .water_levels
            .gpu_layer()
            .map_or(lithium_core::attr::ATTR_NONE, |l| l.0 as u32);
        u.wear_layer = world
            .wear_gpu_layer()
            .map_or(lithium_core::attr::ATTR_NONE, |l| l.0 as u32);
        u.rq_offset = self.uniform.rq_offset;
        self.write_uniform(queue, u);
    }

    /// Set the ray-query structures' offset (`WorldUniform::rq_offset`,
    /// written when it changes; `Accel`).
    pub fn set_rq_offset(&mut self, queue: &wgpu::Queue, offset: [f32; 3]) {
        let mut u = self.uniform;
        u.rq_offset = offset;
        self.write_uniform(queue, u);
    }

    fn write_uniform(&mut self, queue: &wgpu::Queue, u: WorldUniform) {
        if bytemuck::bytes_of(&u) != bytemuck::bytes_of(&self.uniform) {
            self.uniform = u;
            queue.write_buffer(&self.levels, 0, bytemuck::bytes_of(&u));
        }
    }
}
