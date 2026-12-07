//! The voxel cloud volume (three-dimensional; `docs/systems/sky.md`):
//! cumulus columns of cubic cells of `sky.toml` `cell_m` metres from about
//! 120 m up, drawn from the integer cloud field of `lithium_core::clouds`
//! (`cloud_field.wgsl` is its WGSL twin).
//!
//! Two timed passes:
//!
//! - "clouds", after the sky tables: it evaluates the field for the
//!   columns of the [`WINDOW_CELLS`]-square window around the camera that
//!   are new (the strips a window moving by whole blocks uncovers; all of
//!   it when the field or the settings change), a 128-bit cell mask each
//!   at its toroidal slot (`cloud_cells_update`), then the highest top of
//!   each block of [`BLOCK_CELLS`]-square columns (`cloud_tops_update`),
//!   and fills the cloud shadow map for the same columns, or all of them
//!   when the key light has turned (`cloud_shadow_update`): one texel per
//!   column with the cells' transmittance along the key light, which
//!   `sun_light` and the froxel fog read (`cloud_shadow` in `sky.wgsl`:
//!   ground shadows, god rays through the gaps).
//! - "cloud_view", after the fog: per pixel, a walk through the window
//!   (blocks, columns, cells) from the camera to the G-buffer depth
//!   (`cloud_view.wgsl`): sharp cubes shaded as a volume (the key light
//!   marched through the cells, sky light dimmed by the cloud above),
//!   fog-like inside, with the air and the froxel fog in front;
//!   `shade.wgsl` composites it over the scene.
//!
//! **Levels**: the window is level 0 of a clipmap of up to
//! [`MAX_CLOUD_LEVELS`] windows of the same [`WINDOW_CELLS`] columns,
//! level `k`'s cells `2^k` times the field's (each a majority of the
//! field's cells under it), scaling with render distance to reach past
//! the world's coarsest level ([`cloud_levels_for`]). The view, the
//! shadow map and the flat lookup read the finest level that reaches a
//! point. With the world inside level 0 (four levels or fewer) there is
//! one level.
//!
//! Sky readers that cannot walk the cells (bounce rays that escape,
//! reflections) look the column up where the ray crosses the layer's
//! base (`cloud_flat` in `sky.wgsl`). Off (`RenderSettings::clouds`),
//! nothing is dispatched and frames are byte-identical to frames without
//! clouds.

use crate::gbuffer::{self, GBuffer};
use crate::passes::build_compute_entry;
use crate::passes::sky::{SKY_FLAG_CLOUDS, SkyFrameUniform, SkyPass};
use crate::settings::RenderSettings;
use crate::shader::{ShaderError, ShaderLoader};
use lithium_core::clouds::CloudField;

mod uniform;
mod view;

pub use uniform::{
    CloudFrame, CloudInputs, CloudLevel, CloudLevels, cloud_frame, cloud_levels_for, field_of,
    level_far_m, refresh_rects, view_reach_m,
};

/// The window and shadow map shader.
pub const SHADER: &str = "clouds.wgsl";
/// The per-pixel view shader.
pub const VIEW_SHADER: &str = "cloud_view.wgsl";
/// The override that builds the view's resolve for a moving camera: a still
/// camera's resolve compiles without the depth tests and the fallback walk.
/// WGSL twin: `CLOUD_MOVING`.
pub const MOVING_CONSTANT: (&str, f64) = ("CLOUD_MOVING", 1.0);
/// Most cloud levels (level 5's cells are 64 m: 32 km windows). WGSL
/// twin: `CLOUD_LEVELS`.
pub const MAX_CLOUD_LEVELS: usize = 6;
/// Columns per edge of each level's window around the camera (and
/// texels per edge of its shadow map): 2 km at level 0's default 2 m
/// cells. A power of two
/// (the toroidal slots). WGSL twin: `CloudFrame::window`.
pub const WINDOW_CELLS: u32 = 1024;
/// Columns per edge of a block of the block tops; the window's origin is
/// a multiple of it. WGSL twin: `CloudFrame::block`.
pub const BLOCK_CELLS: u32 = 8;
/// Blocks per superblock edge (the walks' coarser skip). WGSL twin:
/// `CLOUD_SUPER` in `cloud_window.wgsl`.
pub const SUPER_BLOCKS: u32 = 8;
/// Blocks per window edge.
const BLOCKS: u64 = (WINDOW_CELLS / BLOCK_CELLS) as u64;
/// Bytes of a level's window: 16 per column (128 cell bits), then a byte
/// per block and per superblock (its highest top). 16 MiB.
pub const WINDOW_BYTES: u64 = WINDOW_CELLS as u64 * WINDOW_CELLS as u64 * 16
    + BLOCKS * BLOCKS
    + (BLOCKS / SUPER_BLOCKS as u64).pow(2);
/// A turn of the key light (radians) that refreshes the shadow map: 0.05
/// degrees moves a cloud's shadow by 0.1 m at 120 m (the sun turns that
/// far in a fifth of a second at the default day).
const SHADOW_REFRESH_ANGLE: f32 = 0.05 * std::f32::consts::PI / 180.0;
/// Bands of rows a turn of the key light refills the shadow map in, one
/// a frame (a whole-window walk at once would be a spike every few
/// frames of a moving sun).
const SHADOW_BANDS: u32 = 8;
/// Simulation ticks per second (the drift is per tick).
pub(crate) const TICKS_PER_SECOND: f64 =
    lithium_core::clock::STEPS_PER_SECOND as f64 / lithium_core::clock::STEPS_PER_TICK as f64;

/// The pipelines (absent if the GPU's compiler refused them).
struct Pipelines {
    cells: wgpu::ComputePipeline,
    tops: wgpu::ComputePipeline,
    tops2: wgpu::ComputePipeline,
    shadow: wgpu::ComputePipeline,
    shadow_all: wgpu::ComputePipeline,
    walk: wgpu::ComputePipeline,
    resolve: wgpu::ComputePipeline,
    /// The resolve for a camera that moved ([`MOVING_CONSTANT`]).
    resolve_moving: wgpu::ComputePipeline,
}

/// The cloud passes and their per-frame state.
pub struct CloudPass {
    pipelines: Option<Pipelines>,
    layout: wgpu::BindGroupLayout,
    group: wgpu::BindGroup,
    view: view::CloudView,
    /// Levels the buffers hold (the window and shadow map, one per level).
    allocated: u32,
    /// The window origins (per level), the levels kept up to date (the
    /// first n) and the field the cells were last evaluated for.
    cells_for: Option<([[i32; 2]; MAX_CLOUD_LEVELS], u32, CloudField)>,
    /// This frame draws clouds (set by [`CloudPass::prepare`]).
    active: bool,
    /// The camera moved since last frame ([`CloudInputs::moved`]): the
    /// view resolves with [`Pipelines::resolve_moving`].
    moved: bool,
    /// This frame evaluates columns (`CloudFrame::refresh`).
    refresh_cells: bool,
    /// Workgroups of the refresh dispatches (x, y; z is the two
    /// rectangles).
    refresh_groups: [u32; 2],
    /// Levels drawn this frame.
    levels: u32,
    /// Workgroups of a whole-window shadow refill.
    window_groups: u32,
    /// Per level, bands of rows of its shadow map still to refill after
    /// the key light turned (one a frame, [`SHADOW_BANDS`] in all).
    shadow_bands_left: [u32; MAX_CLOUD_LEVELS],
    /// Per level, the key light and settings its shadow map was last
    /// filled for.
    shadow_for: [Option<(glam::Vec3, lithium_core::sky::CloudSettings)>; MAX_CLOUD_LEVELS],
    /// This frame refills the shadow map.
    refresh_shadow: bool,
}

impl std::fmt::Debug for CloudPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudPass")
            .field("built", &self.pipelines.is_some())
            .field("cells_for", &self.cells_for)
            .finish_non_exhaustive()
    }
}

const C: wgpu::ShaderStages = wgpu::ShaderStages::COMPUTE;

fn buffer(binding: u32, ty: wgpu::BufferBindingType, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: C,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

impl CloudPass {
    fn create_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sky: &SkyPass,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("clouds"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: sky.sky_frame_buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: sky.cloud_cells().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(sky.cloud_shadow()),
                },
            ],
        })
    }

    /// The bind groups and the pipelines. A pipeline the GPU's compiler
    /// refuses (Metal's service on some kernels) leaves the clouds off
    /// with a warning; a shader error is returned.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        sky: &SkyPass,
        frame: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("clouds"),
            entries: &[
                buffer(
                    0,
                    wgpu::BufferBindingType::Uniform,
                    size_of::<SkyFrameUniform>() as u64,
                ),
                buffer(1, wgpu::BufferBindingType::Storage { read_only: false }, 16),
                gbuffer::storage_write_entry(2, crate::passes::sky::CLOUD_SHADOW_FORMAT),
            ],
        });
        let group = Self::create_group(device, &layout, sky);
        let mut pass = Self {
            pipelines: None,
            layout,
            group,
            view: view::CloudView::new(device, g),
            allocated: sky.cloud_levels(),
            cells_for: None,
            active: false,
            moved: false,
            refresh_cells: false,
            refresh_groups: [0; 2],
            levels: 1,
            window_groups: WINDOW_CELLS / 8,
            shadow_bands_left: [0; MAX_CLOUD_LEVELS],
            shadow_for: [None; MAX_CLOUD_LEVELS],
            refresh_shadow: false,
        };
        pass.rebuild(device, loader, frame, sky.read_layout())?;
        Ok(pass)
    }

    /// Room in `sky` for the levels `settings`' clouds need over a world
    /// drawn `view_m` around the camera (`CloudSettings::reach`): grown
    /// when they need more and bound again, the old levels kept and the
    /// added ones to fill.
    pub fn ensure_levels(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sky: &mut SkyPass,
        settings: &RenderSettings,
        view_m: f32,
    ) {
        let c = &settings.sky.clouds;
        let need = cloud_levels_for(view_m * c.reach, c.cell_m.max(0.5), MAX_CLOUD_LEVELS as u32);
        if !settings.clouds || !sky.grow_cloud_levels(device, queue, need) {
            return;
        }
        log::info!("clouds: room for {} levels", sky.cloud_levels());
        self.group = Self::create_group(device, &self.layout, sky);
        self.allocated = sky.cloud_levels();
    }

    /// New G-buffer textures.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        self.view.resize(device, g);
    }

    /// Recompile; a driver failure leaves the clouds off with a warning,
    /// a shader error keeps the old pipelines.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        let build = || -> Result<Pipelines, ShaderError> {
            let field = [Some(&self.layout), Some(frame)];
            let walk = [None, Some(frame), Some(&self.view.walk_layout), Some(sky)];
            let resolve = [
                None,
                Some(frame),
                Some(&self.view.resolve_layout),
                Some(sky),
            ];
            Ok(Pipelines {
                cells: build_compute_entry(
                    device,
                    loader,
                    SHADER,
                    "cloud_cells_update",
                    &field,
                    &[],
                )?,
                tops: build_compute_entry(
                    device,
                    loader,
                    SHADER,
                    "cloud_tops_update",
                    &field,
                    &[],
                )?,
                tops2: build_compute_entry(
                    device,
                    loader,
                    SHADER,
                    "cloud_tops2_update",
                    &field,
                    &[],
                )?,
                shadow: build_compute_entry(
                    device,
                    loader,
                    SHADER,
                    "cloud_shadow_update",
                    &field,
                    &[],
                )?,
                shadow_all: build_compute_entry(
                    device,
                    loader,
                    SHADER,
                    "cloud_shadow_all",
                    &field,
                    &[],
                )?,
                walk: build_compute_entry(device, loader, VIEW_SHADER, "cloud_walk", &walk, &[])?,
                resolve: build_compute_entry(
                    device,
                    loader,
                    VIEW_SHADER,
                    "cloud_resolve",
                    &resolve,
                    &[],
                )?,
                resolve_moving: build_compute_entry(
                    device,
                    loader,
                    VIEW_SHADER,
                    "cloud_resolve",
                    &resolve,
                    &[MOVING_CONSTANT],
                )?,
            })
        };
        match build() {
            Ok(p) => {
                self.pipelines = Some(p);
                // A changed shader may change the field.
                self.cells_for = None;
                self.shadow_for = [None; MAX_CLOUD_LEVELS];
                self.view.reset();
                Ok(())
            }
            Err(e @ ShaderError::Driver { .. }) => {
                log::warn!(
                    "clouds: the GPU could not build the cloud pipelines ({e}); clouds are off"
                );
                self.pipelines = None;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Whether the GPU built the cloud pipelines.
    pub fn available(&self) -> bool {
        self.pipelines.is_some()
    }

    /// Set up this frame's clouds: place the layer in the sky readers'
    /// uniform and decide which columns are evaluated and whether the
    /// shadow map is refilled. Returns whether the clouds are drawn.
    pub fn prepare(
        &mut self,
        settings: &RenderSettings,
        input: &CloudInputs,
        sky: &mut SkyFrameUniform,
    ) -> bool {
        let was_active = self.active;
        self.active = settings.clouds && self.pipelines.is_some();
        self.moved = input.moved;
        if !self.active {
            return false;
        }
        if !was_active {
            self.view.reset();
        }
        let c = &settings.sky.clouds;
        self.levels = cloud_levels_for(input.view_m * c.reach, c.cell_m.max(0.5), self.allocated);
        let (mut frame, mut lv) = cloud_frame(settings, input, self.levels);
        let field = field_of(settings);
        let levels = self.levels;
        // A level added to the view (one more world level) is filled
        // whole; the others keep their columns.
        let previous = self.cells_for.filter(|(_, _, f)| *f == field);
        let mut origins = [[0; 2]; MAX_CLOUD_LEVELS];
        for (k, o) in origins.iter_mut().enumerate().take(levels as usize) {
            *o = lv.level[k].origin;
            let kept = previous
                .filter(|(_, n, _)| (k as u32) < *n)
                .map(|(p, _, _)| p[k]);
            let rects = refresh_rects(*o, kept);
            lv.refresh[2 * k] = rects[0];
            lv.refresh[2 * k + 1] = rects[1];
        }
        self.cells_for = Some((origins, levels, field));
        let used = &lv.refresh[..2 * levels as usize];
        self.refresh_cells = used.iter().any(|r| r[2] > 0 && r[3] > 0);
        // A level's shadow map is laid out on its window's columns, so it
        // drifts with them: new columns get their texels, and all of
        // them are refilled when the light turns (by an angle that moves
        // a shadow by the same share of that level's cell) or the settings
        // change.
        let light = input.key_dir.normalize_or(glam::Vec3::Y);
        let c = settings.sky.clouds;
        self.refresh_shadow = false;
        for k in 0..levels as usize {
            let angle = SHADOW_REFRESH_ANGLE * (1u32 << k) as f32;
            let turned =
                self.shadow_for[k].is_none_or(|(l, s)| s != c || l.angle_between(light) > angle);
            if turned {
                self.shadow_for[k] = Some((light, c));
                self.shadow_bands_left[k] = SHADOW_BANDS;
            }
            // A band of rows a frame; the strips of new columns as they
            // come.
            if self.shadow_bands_left[k] > 0 {
                let band = SHADOW_BANDS - self.shadow_bands_left[k];
                lv.level[k].shadow_row = band * (WINDOW_CELLS / SHADOW_BANDS);
                self.shadow_bands_left[k] -= 1;
                self.refresh_shadow = true;
            }
        }
        frame.shadow_row = lv.level[0].shadow_row;
        let span = |i: usize| used.iter().map(|r| r[i].max(0) as u32).max().unwrap_or(0);
        self.refresh_groups = [span(2).div_ceil(8), span(3).div_ceil(8)];
        if previous.is_none() {
            // A new field: last frame's clouds are not these.
            self.view.reset();
        }
        (frame.phase, frame.history) = self.view.next_frame();
        sky.flags |= SKY_FLAG_CLOUDS;
        sky.clouds = frame;
        sky.cloud_levels = lv;
        true
    }

    /// Whether this frame's field pass has work: new columns or a band of
    /// the shadow map. Without, the pass is not encoded (the timer marks it
    /// empty: Metal leaves an empty pass's timestamps unwritten).
    pub fn field_work(&self) -> bool {
        self.active && (self.refresh_cells || self.refresh_shadow)
    }

    /// Record the new columns, the block tops and the shadow map in one
    /// timed compute pass (nothing when [`CloudPass::prepare`] said the
    /// clouds are off or nothing changed).
    pub fn record_field(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::BindGroup,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let Some(p) = self.pipelines.as_ref().filter(|_| self.field_work()) else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("clouds"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_bind_group(1, frame, &[]);
        // z: two rectangles a level, or a level; the shaders skip levels
        // with nothing to do.
        let [x, y] = self.refresh_groups;
        let n = self.levels;
        if self.refresh_cells {
            pass.set_pipeline(&p.cells);
            pass.dispatch_workgroups(x, y, 2 * n);
            // One thread per block, then per superblock.
            let blocks = (WINDOW_CELLS / BLOCK_CELLS).pow(2);
            pass.set_pipeline(&p.tops);
            pass.dispatch_workgroups(blocks.div_ceil(64), 1, n);
            pass.set_pipeline(&p.tops2);
            pass.dispatch_workgroups((blocks / SUPER_BLOCKS.pow(2)).div_ceil(64), 1, n);
        }
        if self.refresh_cells {
            pass.set_pipeline(&p.shadow);
            pass.dispatch_workgroups(x, y, 2 * n);
        }
        if self.refresh_shadow {
            // A band of the window's rows (the key light turned).
            pass.set_pipeline(&p.shadow_all);
            pass.dispatch_workgroups(self.window_groups, self.window_groups / SHADOW_BANDS, n);
        }
    }

    /// Record the view of the volume (after the fog) in one timed compute
    /// pass: one pixel in eight walked, all resolved (`view.rs`).
    pub fn record_view(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let Some(p) = self.pipelines.as_ref().filter(|_| self.active) else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cloud view"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(3, sky, &[]);
        let resolve = if self.moved {
            &p.resolve_moving
        } else {
            &p.resolve
        };
        self.view.record(&mut pass, &p.walk, resolve);
    }

    /// Start the view's frame sequence over (`Renderer::restart`).
    pub fn restart(&mut self) {
        self.view.restart();
    }

    /// The resolved clouds by parity (`passes::smoke` composites over
    /// them).
    pub fn history(&self) -> [&wgpu::TextureView; 2] {
        self.view.history()
    }

    /// The parity of this frame's resolved clouds (after
    /// [`CloudPass::prepare`]).
    pub fn history_parity(&self) -> usize {
        self.view.parity()
    }

    /// Whether the last [`CloudPass::prepare`] drew clouds.
    pub fn active(&self) -> bool {
        self.active
    }
}
