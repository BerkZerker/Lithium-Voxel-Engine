//! Moving water on the GPU (water.md "Drawing columns and streams"): the
//! height pages of its surface and the fall pages of its falling water
//! (pieces of the streams' arcs, `water_falls.wgsl`), which the
//! primary pass walks (`water_moving.wgsl`), and the still-water
//! wave state, in group 2 of the primary pass (bindings 7 and 8). The store
//! is sized once for [`MovingWater`]'s limits. The data is presentation
//! only: the simulation builds it after each new water state
//! ([`lithium_core::water::MovingWater`]), the renderer uploads it when its
//! generation moved.

use glam::{DVec2, IVec2, IVec3, UVec3, Vec4};
use lithium_core::water::{
    FALL_PAGE_WORDS, HEIGHT_PAGE_WORDS, MOVING_MAX_CHUNKS, MOVING_MAX_FALLS, MOVING_MAX_HEIGHTS,
    MOVING_MAX_TABLES, MovingWater,
};
use wgpu::util::DeviceExt;

pub(crate) mod bind;
mod columns;
#[cfg(test)]
mod falls_walk;
#[cfg(test)]
mod moving_walk;
mod ocean;
#[cfg(test)]
mod walk;
mod wave_map;
mod waves;
pub use columns::*;
pub use ocean::*;
pub use wave_map::*;
pub use waves::{WAVE_TIME_WRAP_S, wave_clock};

/// [`WaterUniform::flags`]: the pages hold moving water (WGSL
/// `WATER_FLAG_VOXELS`).
pub const WATER_FLAG_VOXELS: u32 = 1;
/// [`WaterUniform::flags`]: wind waves on still water (WGSL
/// `WATER_FLAG_WAVES`).
pub const WATER_FLAG_WAVES: u32 = 2;
/// [`WaterUniform::flags`]: ripple rings on still water (WGSL
/// `WATER_FLAG_RINGS`).
pub const WATER_FLAG_RINGS: u32 = 4;
/// [`WaterUniform::flags`]: the camera is in moving water (WGSL
/// `WATER_FLAG_UNDER`), which the world's voxels do not hold: the primary
/// pass draws the view from under water.
pub const WATER_FLAG_UNDER: u32 = 8;
/// Ripple rings kept (WGSL `WaterUniform::ripples`).
pub const MAX_RIPPLES: usize = 64;
/// A ripple ring's height at strength 1, voxels (WGSL `RING_VOXELS`).
pub const RING_VOXELS: f32 = 1.5;
/// [`WaterUniform::flags`]: white ripple rings (WGSL `WATER_FLAG_WHITE`).
pub const WATER_FLAG_WHITE: u32 = 8;
/// Falling water is streaked: bands of white and clear water riding
/// down the fall (WGSL `WATER_FLAG_FALL_STREAKS`).
pub const WATER_FLAG_FALL_STREAKS: u32 = 32;
/// White rings kept (WGSL `WaterUniform::white`).
pub const MAX_WHITE_RINGS: usize = 32;

/// The water uniform. WGSL twin: `WaterUniform` in
/// `water_surface.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WaterUniform {
    /// Global level 0 chunk of the grid's first cell.
    pub origin: IVec3,
    /// Index in the grid buffer of the first brick table (the grid's
    /// cells).
    pub table_base: u32,
    /// Grid size in chunks.
    pub dims: UVec3,
    /// `WATER_FLAG_*` bits.
    pub flags: u32,
    /// Levels with a wave map drawn ([`WAVE_LEVELS`] at most; 0: no
    /// waves).
    pub wave_levels: u32,
    /// Per level three bits, the ocean cascades tall enough to show in
    /// its voxels ([`wave_bands`]).
    pub wave_bands: u32,
    /// The most a column stands over or under its surface, level 0
    /// voxels (the walk's band).
    pub wave_reach: f32,
    /// Wave time, seconds.
    pub wave_time: f32,
    /// Live ripple rings.
    pub ripple_count: u32,
    /// River flow scroll speed, voxels per second.
    pub flow_speed: f32,
    /// The flowing liquid's material id (moving water voxels).
    pub liquid: u32,
    /// How long a streak of a fall takes to pass a point, seconds.
    pub fall_streak_s: f32,
    /// The level 0 column (x, z) wave and ring positions are measured
    /// from (the frame's particle anchor).
    pub wave_origin: IVec2,
    /// The share of a tick gone since the moving water's last snapshot
    /// (0 to 1): the surface is drawn that far from its heights a tick
    /// before to its heights now.
    pub tick_blend: f32,
    /// How much surf the sea throws onto beaches and rocks (`look.toml`
    /// `[water.waves] surf`; 0 none).
    pub surf: f32,
    /// Ripple rings: x, z (level 0 voxels from `wave_origin`), start time
    /// (s, on the wrapped wave clock), strength.
    pub ripples: [Vec4; MAX_RIPPLES],
    /// White rings' look: speed (voxels/s), width (voxels), life (s),
    /// whiteness.
    pub white_look: Vec4,
    /// Live white rings.
    pub white_count: u32,
    /// The gravity falling water flies under, voxels a second squared
    /// (down; [`MovingWater::fall_gravity`]).
    pub fall_gravity: f32,
    /// Metres of water the world holds over the camera where it stands
    /// in the air of a wave's trough (`lithium_core::sea::Sea::
    /// trough_over`), 0 elsewhere: the primary pass looks through that
    /// water as through air.
    pub over_m: f32,
    /// A fall's clearest streak's foam (0..1).
    pub fall_clear: f32,
    /// White rings: x, z (level 0 voxels from `wave_origin`), start time
    /// (s, on the wrapped wave clock), strength.
    pub white: [Vec4; MAX_WHITE_RINGS],
    /// The part of the grid the primary ray walks, level 0 voxels from the
    /// grid's corner, `[box_lo, box_hi)`: the box of the bricks with a
    /// page, else the whole grid.
    pub box_lo: IVec3,
    /// Padding.
    pub _pad3: u32,
    /// See [`WaterUniform::box_lo`].
    pub box_hi: IVec3,
    /// Padding.
    pub _pad4: u32,
    /// The camera, metres from the render origin (w unused): which
    /// level's ring a column is drawn in.
    pub wave_cam: Vec4,
    /// Shoaling and whitecaps: the crest cap per voxel of depth, the
    /// depth of full height (level 0 voxels), the Jacobian under which a
    /// crest whitens, and how white.
    pub wave_look: Vec4,
    /// Per ocean cascade its tile side, level 0 columns (w unused).
    pub ocean_cols: glam::IVec4,
    /// Per ocean cascade the mip level 0 samples it at (w unused).
    pub ocean_mip: Vec4,
}

const _: () = assert!(std::mem::size_of::<WaterUniform>() == 1744);

impl Default for WaterUniform {
    fn default() -> Self {
        bytemuck::Zeroable::zeroed()
    }
}

/// The look of the water's white rings and ambient voxel waves
/// (`docs/systems/water.md`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterSurfaceLook {
    /// White rings drawn at all.
    pub white_rings: bool,
    /// A ring's speed, voxels a second.
    pub ring_speed: f32,
    /// A ring's width, voxels.
    pub ring_width: f32,
    /// A ring's life, seconds.
    pub ring_life_s: f32,
    /// A new ring's whiteness at strength 1 (fades to 0 over its life).
    pub ring_white: f32,
    /// Falling water is streaked: bands of white and clear water riding
    /// down the fall with its water, giving vertical falls visible motion.
    pub fall_streaks: bool,
    /// How long a streak takes to pass a point, seconds (so a streak is
    /// longer where the water falls faster).
    pub fall_streak_s: f32,
    /// The clearest streak's foam (0: clear water, 1: all white).
    pub fall_clear: f32,
}

impl Default for WaterSurfaceLook {
    fn default() -> Self {
        Self {
            white_rings: true,
            ring_speed: 6.0,
            ring_width: 1.0,
            ring_life_s: 1.6,
            ring_white: 0.85,
            fall_streaks: true,
            fall_streak_s: 0.35,
            fall_clear: 0.3,
        }
    }
}

/// The white rings the renderer keeps: each new ring event of the water's
/// starts one at the presentation time it is first drawn; the oldest go
/// past [`MAX_WHITE_RINGS`].
#[derive(Debug, Default)]
pub struct WhiteRings {
    /// Centre (x, z, global level 0 voxels), start (presentation s) and
    /// strength.
    rings: std::collections::VecDeque<(DVec2, f64, f32)>,
}

impl WhiteRings {
    /// Take this frame's ring events (`fresh`: new this frame) at
    /// presentation time `time`, forget the rings past their life, and
    /// write the rest and `look` into `u` measured from `origin` and the
    /// wave clock's `base`.
    #[allow(clippy::too_many_arguments)] // one frame's inputs
    pub fn present(
        &mut self,
        u: &mut WaterUniform,
        events: &[lithium_core::particle::SprayEvent],
        fresh: bool,
        time: f64,
        origin: IVec2,
        base: f64,
        look: &WaterSurfaceLook,
    ) {
        use lithium_core::particle::SprayKind;
        if fresh && look.white_rings {
            for e in events.iter().filter(|e| e.kind == SprayKind::Ripple) {
                if self.rings.len() == MAX_WHITE_RINGS {
                    self.rings.pop_front();
                }
                self.rings
                    .push_back((DVec2::new(e.pos.x, e.pos.z), time, e.amount));
            }
        }
        let life = look.ring_life_s as f64;
        while self.rings.front().is_some_and(|r| time - r.1 > life) {
            self.rings.pop_front();
        }
        u.flags &= !(WATER_FLAG_WHITE | WATER_FLAG_FALL_STREAKS);
        if look.fall_streaks {
            u.flags |= WATER_FLAG_FALL_STREAKS;
        }
        u.fall_streak_s = look.fall_streak_s.max(0.01);
        u.fall_clear = look.fall_clear.clamp(0.0, 1.0);
        u.white_count = self.rings.len() as u32;
        if !self.rings.is_empty() {
            u.flags |= WATER_FLAG_WHITE;
        }
        u.white_look = Vec4::new(
            look.ring_speed,
            look.ring_width,
            look.ring_life_s,
            look.ring_white,
        );
        let o = origin.as_dvec2();
        for (slot, r) in u.white.iter_mut().zip(&self.rings) {
            let c = (r.0 - o).as_vec2();
            *slot = Vec4::new(c.x, c.y, (r.1 - base) as f32, r.2);
        }
    }
}

/// The moving water's buffers and the uniform (see the module docs).
#[derive(Debug)]
pub struct WaterGpu {
    /// The uniform.
    pub uniform: wgpu::Buffer,
    /// The moving water in one buffer of `u32` words (one binding in every
    /// pass that walks it: Metal's 29 buffers a stage): the grid's cells
    /// and brick tables (index + 1), from [`STORE_HEIGHTS_AT`] the
    /// surface's height pages, from [`STORE_FALLS_AT`] the fall pages.
    pub store: wgpu::Buffer,
    /// The CPU copy of the uniform.
    pub u: WaterUniform,
    /// What the uniform buffer holds.
    sent: WaterUniform,
    /// The [`MovingWater::generation`] the grid and pages hold.
    sent_gen: Option<u64>,
    /// The presentation time that generation was first drawn at, and the
    /// last frame's (seconds).
    fresh_at: f64,
    last_time: Option<f64>,
    /// Bytes uploaded by the last [`WaterGpu::upload`].
    pub uploaded: u64,
    /// How far the camera is under moving water's surface, metres (0:
    /// not in it), as of the last [`WaterGpu::upload`]: the under-water
    /// veil's depth there ([`camera_depth`] reads the world's voxels).
    pub under_m: f32,
    /// The white rings.
    pub white: WhiteRings,
    /// The white rings' and voxel waves' look.
    pub look: WaterSurfaceLook,
}

/// Words of [`WaterGpu::store`] before its height pages: the most grid
/// cells and brick tables (WGSL: `WATER_HEIGHTS_AT`, water_surface.wgsl).
pub const STORE_HEIGHTS_AT: usize =
    MOVING_MAX_CHUNKS + MOVING_MAX_TABLES * lithium_core::consts::BRICK_VOXELS;
/// Words of [`WaterGpu::store`] before its fall pages (WGSL:
/// `WATER_FALLS_AT`).
pub const STORE_FALLS_AT: usize = STORE_HEIGHTS_AT + MOVING_MAX_HEIGHTS * HEIGHT_PAGE_WORDS;
/// Words of [`WaterGpu::store`] (23 MiB).
const STORE_WORDS: usize = STORE_FALLS_AT + MOVING_MAX_FALLS * FALL_PAGE_WORDS;

fn storage(device: &wgpu::Device, label: &str, bytes: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl WaterGpu {
    /// Empty buffers.
    pub fn new(device: &wgpu::Device) -> Self {
        let u = WaterUniform::default();
        Self {
            uniform: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("water uniform"),
                contents: bytemuck::bytes_of(&u),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            }),
            store: storage(device, "moving water", 4 * STORE_WORDS as u64),
            u,
            sent: u,
            sent_gen: None,
            fresh_at: 0.0,
            last_time: None,
            uploaded: 0,
            under_m: 0.0,
            white: WhiteRings::default(),
            look: WaterSurfaceLook::default(),
        }
    }

    /// Whether the pages hold moving water (the pipelines that walk them
    /// are worth binding).
    pub fn active(&self) -> bool {
        self.u.flags & WATER_FLAG_VOXELS != 0
    }

    /// Upload this frame's moving water (only when its generation moved
    /// since the last upload: the app keeps the pages between new water
    /// states) and the uniform's wave fields already set in
    /// [`WaterGpu::u`]. `time` is the presentation time (seconds) and
    /// `tick_s` a simulation tick's length: the surface moves from its
    /// heights a tick before to its heights now over the tick after a new
    /// snapshot is first drawn (at once while the clock holds still, as
    /// offscreen).
    pub fn upload(
        &mut self,
        queue: &wgpu::Queue,
        d: &MovingWater,
        time: f64,
        tick_s: f64,
        camera: glam::DVec3,
    ) {
        let grid_bytes = (d.grid.len() * 4) as u64;
        let page_bytes = ((d.heights.len() + d.falls.len()) * 4) as u64;
        let fits = d.cells() <= MOVING_MAX_CHUNKS
            && d.grid.len() <= STORE_HEIGHTS_AT
            && d.height_count() <= MOVING_MAX_HEIGHTS
            && d.fall_count() <= MOVING_MAX_FALLS;
        debug_assert!(fits, "the layout keeps MovingWater's limits");
        let active = fits && !d.heights.is_empty();
        let fresh = self.sent_gen != Some(d.generation);
        self.sent_gen = Some(d.generation);
        if active && fresh {
            let at = |words: usize| 4 * words as u64;
            queue.write_buffer(&self.store, 0, bytemuck::cast_slice(&d.grid));
            queue.write_buffer(
                &self.store,
                at(STORE_HEIGHTS_AT),
                bytemuck::cast_slice(&d.heights),
            );
            queue.write_buffer(
                &self.store,
                at(STORE_FALLS_AT),
                bytemuck::cast_slice(&d.falls),
            );
        }
        if fresh {
            self.fresh_at = time;
        }
        let held = self.last_time.is_none_or(|t| t == time);
        self.last_time = Some(time);
        self.u.tick_blend = match active && !held && tick_s > 0.0 {
            true => ((time - self.fresh_at) / tick_s).clamp(0.0, 1.0) as f32,
            false => 1.0,
        };
        self.u.fall_gravity = d.fall_gravity;
        self.u.origin = d.origin;
        self.u.dims = if active { d.dims } else { UVec3::ZERO };
        let corner = d.origin * 64;
        (self.u.box_lo, self.u.box_hi) = match d.bounds {
            Some((lo, hi)) if active => (lo - corner, hi - corner),
            _ => (IVec3::ZERO, self.u.dims.as_ivec3() * 64),
        };
        self.u.table_base = d.cells() as u32;
        self.u.flags =
            (self.u.flags & !WATER_FLAG_VOXELS) | if active { WATER_FLAG_VOXELS } else { 0 };
        self.under_m = match active {
            true => d.depth(camera).unwrap_or(0.0),
            false => 0.0,
        };
        self.u.flags = (self.u.flags & !WATER_FLAG_UNDER)
            | if self.under_m > 0.0 {
                WATER_FLAG_UNDER
            } else {
                0
            };
        self.uploaded = if active && fresh {
            grid_bytes + page_bytes
        } else {
            0
        };
        if bytemuck::bytes_of(&self.u) != bytemuck::bytes_of(&self.sent) {
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&self.u));
            self.sent = self.u;
            self.uploaded += std::mem::size_of::<WaterUniform>() as u64;
        }
    }
}

/// Most level 0 voxels [`camera_depth`] climbs (64 m).
const DEPTH_SCAN_VOXELS: i32 = 1024;

/// Depth of `position` (metres) below the top of the translucent medium
/// holding it, 0 outside one: what the under-water veil fades its light
/// with (`shade.wgsl` `water_veil`). A column scan of level 0 voxels up to
/// 1,024 voxels (64 m); once a frame.
pub fn camera_depth(world: &lithium_core::World, position: glam::DVec3) -> f32 {
    let s = f64::from(lithium_core::coords::voxels_per_m(0));
    let v = (position * s).floor().as_ivec3();
    let m = world.get_voxel(0, v);
    if m == 0 || !world.materials.is_translucent(m) {
        return 0.0;
    }
    let mut top = v.y + 1;
    while top - v.y < DEPTH_SCAN_VOXELS && world.get_voxel(0, IVec3::new(v.x, top, v.z)) == m {
        top += 1;
    }
    (f64::from(top) / s - position.y).max(0.0) as f32
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shader_s_store_offsets_are_the_buffer_s() {
        let wgsl = include_str!("../shaders/water_surface.wgsl");
        for (name, at) in [
            ("WATER_HEIGHTS_AT", super::STORE_HEIGHTS_AT),
            ("WATER_FALLS_AT", super::STORE_FALLS_AT),
        ] {
            let line = format!("const {name}: u32 = {at}u;");
            assert!(wgsl.contains(&line), "water_surface.wgsl lacks `{line}`");
        }
    }

    use super::*;
    use lithium_core::particle::{SprayEvent, SprayKind};

    fn ring(x: f64, z: f64) -> SprayEvent {
        SprayEvent {
            kind: SprayKind::Ripple,
            pos: glam::DVec3::new(x, 4.0, z),
            amount: 0.5,
            ..Default::default()
        }
    }

    #[test]
    fn white_rings_start_once_and_end_after_their_life() {
        let look = WaterSurfaceLook::default();
        let mut w = WhiteRings::default();
        let mut u = WaterUniform::default();
        let events = [ring(10.0, 20.0), SprayEvent::default()];
        let o = IVec2::new(8, 16);
        w.present(&mut u, &events, true, 100.0, o, 0.0, &look);
        assert_eq!(u.white_count, 1);
        assert_eq!(u.white[0], Vec4::new(2.0, 4.0, 100.0, 0.5));
        assert_ne!(u.flags & WATER_FLAG_WHITE, 0);
        // Not fresh: no new ring.
        w.present(&mut u, &events, false, 100.5, o, 0.0, &look);
        assert_eq!(u.white_count, 1);
        let end = 100.0 + look.ring_life_s as f64 + 0.01;
        w.present(&mut u, &events, false, end, o, 0.0, &look);
        assert_eq!(u.white_count, 0);
        assert_eq!(u.flags & WATER_FLAG_WHITE, 0);
        for i in 0..40 {
            w.present(&mut u, &[ring(i as f64, 0.0)], true, 200.0, o, 0.0, &look);
        }
        assert_eq!(u.white_count as usize, MAX_WHITE_RINGS);
    }
}
