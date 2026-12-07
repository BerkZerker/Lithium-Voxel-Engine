//! Fire's smoke volume on the GPU (`look.toml` `[smoke]`;
//! `docs/systems/lighting.md` "Smoke"): a rising volume of big voxels,
//! like the clouds, that drifts with the wind and thins out, planned by
//! [`crate::smoke::Smoke`]. Two timed passes:
//!
//! - "smoke", before the primary pass on frames with a step (about
//!   [`crate::smoke::STEP_HZ`] a second): the cells carried by the wind
//!   and the rise, spread and decayed over the bricks that hold smoke or
//!   border it, the burning cells' emission added, level 1 inside level
//!   0's window set from level 0's cells, and the sun's transmittance
//!   from each block of 2x2x2 cells in or under smoke written to the
//!   light fields `sun_light`, the fog and the view read
//!   (`smoke_step.wgsl`, `smoke_light.wgsl`).
//! - "smoke_view", after the cloud view: per 2x2 pixels, a walk over the
//!   occupied bricks and cells from the camera to the G-buffer depth,
//!   then per pixel a depth-aware resolve over the clouds into
//!   `GBuffer::clouds` (`smoke_view.wgsl`, `smoke/view.rs`); `shade.wgsl`
//!   composites that over the scene.
//!
//! Without smoke (no fire for a while, `[smoke] density` or `emit` 0)
//! nothing is encoded or bound and frames are as without the volume. The
//! flames (the spray pass) draw over the smoke.

use glam::{DVec3, Vec3};
use lithium_core::look::SmokeLook;

use crate::gbuffer::GBuffer;
use crate::passes::build_compute_entry;
use crate::passes::clouds::CloudPass;
use crate::passes::sky::{SKY_FLAG_SMOKE, SkyFrameUniform, SkyPass};
use crate::shader::{ShaderError, ShaderLoader};
use crate::smoke::{
    BRICKS_PER_LEVEL, CELLS_PER_LEVEL, MAX_ENTRIES, MAX_LEVELS, NEST_BRICKS, Smoke, SmokeEntry,
    SmokeInputs,
};

mod uniforms;
mod view;

use uniforms::SmokeStep;
pub use uniforms::{SmokeFrame, SmokeLevel};

/// The step's shader.
pub const STEP_SHADER: &str = "smoke_step.wgsl";
/// The view's shader.
pub const VIEW_SHADER: &str = "smoke_view.wgsl";
/// Format of the light fields (a value per block of 2x2x2 cells, a texel
/// per four blocks along x).
pub const LIGHT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Texels of a level's light field.
pub const LIGHT_SIZE: [u32; 3] = [
    crate::smoke::DIMS.x / 8,
    crate::smoke::DIMS.y / 2,
    crate::smoke::DIMS.z / 2,
];
/// Presentation time wraps after this many seconds (the swirl's phase).
const TIME_WRAP_S: f64 = 3600.0;
/// Bytes of a brick's state (WGSL twin: `SmokeBrick`).
const BRICK_BYTES: u64 = 16;
/// Words of the occupied boxes (WGSL twin: `smoke_meta`, six a level).
const META_WORDS: u64 = 32;
/// Words of the indirect arguments (WGSL twin: `smoke_args`): the step's
/// dispatch at word 0, level `k`'s light at `3 + 3 k`. A buffer of its
/// own: a dispatch may not read its arguments from a buffer its groups
/// write.
const ARGS_WORDS: u64 = 12;
const ARGS_STEP: u64 = 0;
const ARGS_LIGHT: u64 = 3;
/// Words of the brick lists (the step's, then each level's light).
const LIST_WORDS: u64 = 2 * BRICKS_PER_LEVEL as u64 + MAX_LEVELS as u64 * BRICKS_PER_LEVEL as u64;

/// This frame's inputs besides the look.
#[derive(Debug, Clone, Copy)]
pub struct SmokeFrameInputs<'a> {
    /// The planner's ([`crate::smoke::SmokeInputs`]).
    pub plan: SmokeInputs<'a>,
    /// Render origin, world metres.
    pub origin: DVec3,
    /// Unit direction to the key light.
    pub sun_dir: Vec3,
}

/// The step's and the view's pipelines (absent if the GPU's compiler
/// refused one).
struct Pipelines {
    begin: wgpu::ComputePipeline,
    clear: wgpu::ComputePipeline,
    list: wgpu::ComputePipeline,
    step: wgpu::ComputePipeline,
    inject: wgpu::ComputePipeline,
    nest: wgpu::ComputePipeline,
    shadow1: wgpu::ComputePipeline,
    light1: wgpu::ComputePipeline,
    shadow0: wgpu::ComputePipeline,
    light0: wgpu::ComputePipeline,
    view: wgpu::ComputePipeline,
    resolve: wgpu::ComputePipeline,
}

/// The smoke volume's buffers, pipelines and plan.
pub struct SmokePass {
    pipelines: Option<Pipelines>,
    /// The step's layouts: A writes level 1's light, B reads it (level
    /// 0's light).
    layouts: [wgpu::BindGroupLayout; 2],
    groups: [wgpu::BindGroup; 2],
    view: view::SmokeView,
    uniform: wgpu::Buffer,
    cells: wgpu::Buffer,
    bricks: wgpu::Buffer,
    meta: wgpu::Buffer,
    /// The indirect arguments and their group (group 1 of the entries
    /// that count).
    args: wgpu::Buffer,
    args_group: wgpu::BindGroup,
    args_layout: wgpu::BindGroupLayout,
    /// The brick lists (only the step's groups bind them).
    _lists: wgpu::Buffer,
    entries: wgpu::Buffer,
    clears: wgpu::Buffer,
    plan: Smoke,
    /// This frame draws smoke.
    active: bool,
    /// This frame steps it: entries and clears.
    step: Option<(u32, u32)>,
}

impl std::fmt::Debug for SmokePass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmokePass")
            .field("built", &self.pipelines.is_some())
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

const C: wgpu::ShaderStages = wgpu::ShaderStages::COMPUTE;

fn uniform_entry(binding: u32, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: C,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

fn light_write_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: C,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: LIGHT_FORMAT,
            view_dimension: wgpu::TextureViewDimension::D3,
        },
        count: None,
    }
}

/// A light field's layout entry for its readers (`textureLoad`).
pub(crate) fn light_read_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    }
}

/// A level's light field (both readers' and the step's).
pub(crate) fn light_field(device: &wgpu::Device, level: usize) -> wgpu::TextureView {
    let [w, h, d] = LIGHT_SIZE;
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(&format!("smoke.light[{level}]")),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: d,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: LIGHT_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default())
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    size: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

fn bind(binding: u32, resource: wgpu::BindingResource<'_>) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource }
}

impl SmokePass {
    fn step_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 2] {
        use crate::passes::storage_entry;
        let common = [
            uniform_entry(0, size_of::<SmokeStep>() as u64),
            storage_entry(1, false, 4),
            storage_entry(2, false, BRICK_BYTES),
            storage_entry(3, false, META_WORDS * 4),
            storage_entry(4, false, 4),
            storage_entry(5, true, size_of::<SmokeEntry>() as u64),
            storage_entry(6, true, 4),
            light_write_entry(7),
        ];
        let layout = |label, last| {
            let mut entries = common.to_vec();
            entries.push(last);
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            })
        };
        [
            layout("smoke step", light_write_entry(8)),
            layout("smoke light0", light_read_entry(9, C)),
        ]
    }

    /// The buffers, bind groups and pipelines. A pipeline the GPU's
    /// compiler refuses leaves the smoke off with a warning; a shader
    /// error is returned.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        sky: &SkyPass,
        clouds: &CloudPass,
        frame: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        use wgpu::BufferUsages as U;
        let layouts = Self::step_layouts(device);
        let uniform = buffer(
            device,
            "smoke step",
            size_of::<SmokeStep>() as u64,
            U::UNIFORM | U::COPY_DST,
        );
        // Two copies of every level's cells, an f16 each.
        let cells_bytes = 2 * MAX_LEVELS as u64 * CELLS_PER_LEVEL as u64 * 2;
        let cells = buffer(device, "smoke cells", cells_bytes, U::STORAGE);
        let bricks_bytes = MAX_LEVELS as u64 * BRICKS_PER_LEVEL as u64 * BRICK_BYTES;
        let bricks = buffer(device, "smoke bricks", bricks_bytes, U::STORAGE);
        let meta = buffer(device, "smoke meta", META_WORDS * 4, U::STORAGE);
        let args = buffer(
            device,
            "smoke args",
            ARGS_WORDS * 4,
            U::STORAGE | U::INDIRECT,
        );
        let args_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("smoke args"),
            entries: &[crate::passes::storage_entry(0, false, ARGS_WORDS * 4)],
        });
        let args_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("smoke args"),
            layout: &args_layout,
            entries: &[bind(0, args.as_entire_binding())],
        });
        let lists = buffer(device, "smoke lists", LIST_WORDS * 4, U::STORAGE);
        let entries_bytes = (MAX_ENTRIES * size_of::<SmokeEntry>()) as u64;
        let entries = buffer(
            device,
            "smoke entries",
            entries_bytes,
            U::STORAGE | U::COPY_DST,
        );
        let clears_bytes = MAX_LEVELS as u64 * BRICKS_PER_LEVEL as u64 * 4;
        let clears = buffer(
            device,
            "smoke clears",
            clears_bytes,
            U::STORAGE | U::COPY_DST,
        );
        use wgpu::BindingResource as R;
        let light = sky.smoke_light();
        let group = |i: usize, last: wgpu::BindGroupEntry<'_>| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("smoke step"),
                layout: &layouts[i],
                entries: &[
                    bind(0, uniform.as_entire_binding()),
                    bind(1, cells.as_entire_binding()),
                    bind(2, bricks.as_entire_binding()),
                    bind(3, meta.as_entire_binding()),
                    bind(4, lists.as_entire_binding()),
                    bind(5, entries.as_entire_binding()),
                    bind(6, clears.as_entire_binding()),
                    bind(7, R::TextureView(light[0])),
                    last,
                ],
            })
        };
        let groups = [
            group(0, bind(8, R::TextureView(light[1]))),
            group(1, bind(9, R::TextureView(light[1]))),
        ];
        let view = view::SmokeView::new(device, g, clouds, [&cells, &bricks, &meta]);
        let mut pass = Self {
            pipelines: None,
            layouts,
            groups,
            view,
            uniform,
            cells,
            bricks,
            meta,
            args,
            args_group,
            args_layout,
            _lists: lists,
            entries,
            clears,
            plan: Smoke::default(),
            active: false,
            step: None,
        };
        pass.rebuild(device, loader, frame, sky.read_layout())?;
        Ok(pass)
    }

    /// New G-buffer textures (after the cloud pass's resize: the view
    /// reads its history).
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer, clouds: &CloudPass) {
        self.view
            .resize(device, g, clouds, [&self.cells, &self.bricks, &self.meta]);
    }

    /// Recompile; a driver failure leaves the smoke off with a warning, a
    /// shader error keeps the old pipelines. The volume starts over.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        let build = || -> Result<Pipelines, ShaderError> {
            let a = [Some(&self.layouts[0])];
            let b = [Some(&self.layouts[1])];
            // The entries that count bind the indirect arguments too.
            let ca = [Some(&self.layouts[0]), Some(&self.args_layout)];
            let cb = [Some(&self.layouts[1]), Some(&self.args_layout)];
            let step = |entry, layouts: &[Option<&wgpu::BindGroupLayout>]| {
                build_compute_entry(device, loader, STEP_SHADER, entry, layouts, &[])
            };
            let view = |layout| [None, Some(frame), Some(layout), Some(sky)];
            let walk = view(&self.view.walk_layout);
            let resolve = view(&self.view.resolve_layout);
            Ok(Pipelines {
                begin: step("smoke_begin", &ca)?,
                clear: step("smoke_clear", &a)?,
                list: step("smoke_list", &ca)?,
                step: step("smoke_step", &a)?,
                inject: step("smoke_inject", &a)?,
                nest: step("smoke_nest", &a)?,
                shadow1: step("smoke_shadow_list1", &ca)?,
                light1: step("smoke_light1", &a)?,
                shadow0: step("smoke_shadow_list0", &cb)?,
                light0: step("smoke_light0", &b)?,
                view: build_compute_entry(device, loader, VIEW_SHADER, "smoke_view", &walk, &[])?,
                resolve: build_compute_entry(
                    device,
                    loader,
                    VIEW_SHADER,
                    "smoke_resolve",
                    &resolve,
                    &[],
                )?,
            })
        };
        match build() {
            Ok(p) => {
                self.pipelines = Some(p);
                self.plan.reset();
                Ok(())
            }
            Err(e @ ShaderError::Driver { .. }) => {
                log::warn!(
                    "smoke: the GPU could not build the smoke pipelines ({e}); smoke is off"
                );
                self.pipelines = None;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Plan this frame's smoke under `look`: place it in the sky readers' uniform and upload the
    /// step's parameters, emission and clears. Returns whether the smoke
    /// is drawn.
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        look: &SmokeLook,
        input: &SmokeFrameInputs<'_>,
        sky: &mut SkyFrameUniform,
    ) -> bool {
        self.step = None;
        self.active = self.pipelines.is_some() && self.plan.update(look, &input.plan);
        if !self.active {
            if self.pipelines.is_none() {
                self.plan.reset();
            }
            return false;
        }
        let plan = &self.plan;
        let count = plan.levels();
        let mut levels = [SmokeLevel::default(); MAX_LEVELS];
        for (k, l) in levels.iter_mut().enumerate().take(count as usize) {
            let origin = plan.window(k).expect("a drawn level was stepped");
            let cell = crate::smoke::cell_m(look, k);
            // Drawn as far along as the smoke drifted past its cells.
            *l = SmokeLevel {
                corner: ((origin.as_dvec3() + plan.offset(k)) * cell - input.origin)
                    .as_vec3()
                    .to_array(),
                cell_m: cell as f32,
                origin_cell: origin.to_array(),
                inv_cell: (1.0 / cell) as f32,
            };
        }
        sky.flags |= SKY_FLAG_SMOKE;
        sky.smoke = SmokeFrame {
            levels,
            density: look.density,
            cutoff: look.cutoff,
            albedo: look.albedo,
            count,
            shadow: u32::from(look.shadow),
            copy: 1 - plan.parity(),
            smooth_light: u32::from(look.smooth_light),
            pad: 0,
        };
        if let Some(dt) = plan.step() {
            let entries = plan.entries();
            let clears = plan.clears();
            let u = SmokeStep {
                levels,
                sun: input.sun_dir.normalize_or(Vec3::Y).to_array(),
                dt,
                shift0: plan.shift(0).to_array(),
                rise: look.rise_m_s,
                shift1: plan.shift(1).to_array(),
                decay: (-dt / look.lifetime_s).exp(),
                nest: plan.nest_offset().to_array(),
                spread: look.spread * dt,
                density: look.density,
                cutoff: look.cutoff,
                parity: plan.parity(),
                entries: entries.len() as u32,
                count,
                time: input.plan.time_s.rem_euclid(TIME_WRAP_S) as f32,
                pad: [0; 2],
            };
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
            if !entries.is_empty() {
                queue.write_buffer(&self.entries, 0, bytemuck::cast_slice(entries));
            }
            if !clears.is_empty() {
                queue.write_buffer(&self.clears, 0, bytemuck::cast_slice(clears));
            }
            log::debug!(
                "smoke: step {dt:.3} s, {} sources, {} entries, {} bricks cleared",
                input.plan.sources.len(),
                entries.len(),
                clears.len()
            );
            self.step = Some((entries.len() as u32, clears.len() as u32));
        }
        true
    }

    /// Whether this frame steps the volume (the "smoke" pass has work).
    pub fn stepping(&self) -> bool {
        self.active && self.step.is_some()
    }

    /// Whether the last [`SmokePass::prepare`] drew smoke.
    pub fn active(&self) -> bool {
        self.active
    }

    /// Record this frame's step in one timed compute pass (nothing
    /// without one).
    pub fn record_step(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let (Some(p), Some((entries, clears))) = (self.pipelines.as_ref(), self.step) else {
            return;
        };
        if !self.active {
            return;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("smoke"),
            timestamp_writes: timestamps,
        });
        let bricks = MAX_LEVELS as u32 * BRICKS_PER_LEVEL;
        pass.set_bind_group(0, &self.groups[0], &[]);
        pass.set_bind_group(1, &self.args_group, &[]);
        pass.set_pipeline(&p.begin);
        pass.dispatch_workgroups(1, 1, 1);
        if clears > 0 {
            pass.set_pipeline(&p.clear);
            pass.dispatch_workgroups(clears, 1, 1);
        }
        pass.set_pipeline(&p.list);
        pass.dispatch_workgroups(bricks.div_ceil(64), 1, 1);
        pass.set_pipeline(&p.step);
        pass.dispatch_workgroups_indirect(&self.args, ARGS_STEP * 4);
        if entries > 0 {
            pass.set_pipeline(&p.inject);
            pass.dispatch_workgroups(entries.div_ceil(64), 1, 1);
        }
        if self.plan.levels() > 1 {
            pass.set_pipeline(&p.nest);
            pass.dispatch_workgroups(NEST_BRICKS.x * NEST_BRICKS.y * NEST_BRICKS.z, 1, 1);
        }
        pass.set_pipeline(&p.shadow1);
        pass.dispatch_workgroups(BRICKS_PER_LEVEL.div_ceil(64), 1, 1);
        pass.set_pipeline(&p.light1);
        pass.dispatch_workgroups_indirect(&self.args, (ARGS_LIGHT + 3) * 4);
        pass.set_bind_group(0, &self.groups[1], &[]);
        pass.set_pipeline(&p.shadow0);
        pass.dispatch_workgroups(BRICKS_PER_LEVEL.div_ceil(64), 1, 1);
        pass.set_pipeline(&p.light0);
        pass.dispatch_workgroups_indirect(&self.args, ARGS_LIGHT * 4);
    }

    /// Record the view of the volume (after the cloud view, whose
    /// resolved clouds of parity `cloud_parity` it composites over) in
    /// one timed compute pass.
    pub fn record_view(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        cloud_parity: usize,
        size: glam::UVec2,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let Some(p) = self.pipelines.as_ref().filter(|_| self.active) else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("smoke view"),
            timestamp_writes: timestamps,
        });
        self.view.record(
            &mut pass,
            [&p.view, &p.resolve],
            frame,
            sky,
            cloud_parity,
            size,
        );
    }

    /// Start the volume over (`Renderer::restart`, a new world).
    pub fn restart(&mut self) {
        self.plan.reset();
    }
}
