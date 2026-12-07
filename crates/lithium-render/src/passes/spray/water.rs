//! GPU visual spray of the water (`docs/systems/water.md`,
//! `water_spray.wgsl`): droplets that live only on the GPU,
//! thrown by the water's presentation events
//! ([`lithium_core::particle::SprayEvent`]): a sheet of spray along every
//! fall's arc, a splash where it lands, a burst at an impact, spray off
//! fast or steep surfaces. Each frame `step` flies them (gravity and
//! drag on the water's clock), collides them with the renderer's bricks
//! (a drop that meets a wall runs up it as a visual splash run-up; one
//! that meets a floor or still water is gone) and lists the ones in view;
//! `spawn` then writes the frame's new drops into a ring of
//! [`WaterSprayLook::cap`] slots (the oldest are overwritten). The spray
//! pass draws the list as voxels (axis-aligned cubes, snapped to the
//! voxel grid by default) through its box kernels. Presentation only: the
//! drops never create water, nothing is read back. 32-bit atomics only
//! (the draw list's count), no workgroup memory.
//!
//! A storm also blows spray off the sea's white crests ([`CrestSpray`]):
//! each frame `spawn` samples columns of level 0's wave map around the
//! camera, and a white crest standing high enough throws a few drops
//! downwind. Their ring slots are reserved on the CPU like a group's (a
//! sample that finds no crest leaves its slots dead).

mod look;
mod spawn;

use std::collections::VecDeque;

use glam::IVec3;
use lithium_core::particle::SprayEvent;

pub use look::{WaterSprayLook, WaterSprayStats};
pub use spawn::SpawnGroup;
use spawn::{group, life_class, share};

use crate::passes::{build_compute_entry, storage_entry};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the spawn and step kernels.
pub const SHADER: &str = "water_spray.wgsl";
/// The ring's slots by default ([`WaterSprayLook::cap`]): the largest
/// ring, with negligible GPU overhead (+0.002 ms median over 24,576 on a
/// large waterfall) so drops live 1.7x longer.
pub const WATER_SPRAY_CAP: u32 = WATER_SPRAY_MAX;
/// The most slots the ring may have: the spray pass's colour slots from
/// [`super::DROP_BASE`] on.
pub const WATER_SPRAY_MAX: u32 = 40_960;
/// The fewest slots the ring may have (one frame's spawns fit).
pub const WATER_SPRAY_MIN: u32 = SPAWN_CAP;
/// Droplets spawned in one frame at most (every event's share scaled
/// down past it).
pub const SPAWN_CAP: u32 = 8192;
/// Longest a droplet lives, water seconds (the pass stops this long
/// after the last spawn).
pub const MAX_LIFE_S: f32 = 3.0;
/// Longest life of a drop by class, water seconds (WGSL `spawn`): an
/// arc's, a fast surface's (and a crest's), the rest's.
pub const LIVES: [f32; 3] = [0.42, 1.2, MAX_LIFE_S];
/// Drops a crest sample throws (WGSL `CREST_DROPS`).
pub const CREST_DROPS: u32 = 4;
/// Crest samples a frame at a [`CrestSpray::share`] of 1 in a full storm.
pub const CREST_SAMPLES: f32 = 96.0;

/// Bytes per droplet (`Drop` in WGSL).
const DROP_BYTES: u64 = 32;
/// Bytes per draw entry (`vec4<u32>`), and the list's header.
const DRAW_BYTES: u64 = 16;
const WG: u32 = 64;

/// The step and spawn uniform. WGSL twin: `SprayWaterUniform` in
/// `water_spray.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SprayWaterUniform {
    /// Absolute level 0 voxel the drops are measured from.
    pub anchor: IVec3,
    /// Drops spawned this frame.
    pub spawns: u32,
    /// What every live drop moves by as the anchor moved (old - new),
    /// voxels.
    pub shift: IVec3,
    /// Ring slot of the frame's first spawn.
    pub head: u32,
    /// Water seconds this frame.
    pub dt: f32,
    /// Gravity, voxels per water second squared.
    pub gravity: f32,
    /// [`WaterSprayLook::drag`].
    pub drag: f32,
    /// [`WaterSprayLook::runup`].
    pub runup: f32,
    /// Spawn groups this frame.
    pub groups: u32,
    /// Frame counter (the drops' random seeds).
    pub seed: u32,
    /// Drop edge, voxels.
    pub size: f32,
    /// 1: drawn at the centre of their voxel.
    pub snap: u32,
    /// Farthest drawn, metres.
    pub max_distance_m: f32,
    /// The ring's slots ([`WaterSprayLook::cap`]).
    pub cap: u32,
    /// Crest samples this frame (their drops follow the groups' spawns).
    pub crest: u32,
    /// Padding.
    pub _pad: u32,
    /// The wind over the sea: direction (x, z, unit), speed (voxels a
    /// second), unused.
    pub wind: glam::Vec4,
}

const _: () = assert!(std::mem::size_of::<SprayWaterUniform>() == 96);

/// The spray a storm blows off the sea's white crests this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CrestSpray {
    /// How much (`look.toml` `[water.waves] spray`; 0 none).
    pub share: f32,
    /// Wind direction over the sea (x, z, unit).
    pub dir: glam::Vec2,
    /// Wind speed over the sea, m/s.
    pub wind: f32,
}

impl CrestSpray {
    /// Wind speed from which crests throw spray, and from which they
    /// throw the most, m/s (a near gale's spindrift).
    const FROM_MS: f32 = 8.0;
    const FULL_MS: f32 = 14.0;

    /// Crest samples this frame: none under [`Self::FROM_MS`].
    pub fn samples(&self) -> u32 {
        let storm = ((self.wind - Self::FROM_MS) / (Self::FULL_MS - Self::FROM_MS)).clamp(0.0, 1.0);
        (self.share.max(0.0) * storm * CREST_SAMPLES).round() as u32
    }
}

/// The water's GPU spray (see the module docs).
#[derive(Debug)]
pub struct WaterSpray {
    spawn: wgpu::ComputePipeline,
    step: wgpu::ComputePipeline,
    args_kernel: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    /// The wave maps (the crests' spray reads level 0's).
    waves: wgpu::TextureView,
    /// The drops' ring of [`WaterSpray::cap`] slots (bound in
    /// `bind_group`; only the GPU reads it).
    drops: wgpu::Buffer,
    /// The ring's slots.
    cap: u32,
    groups: wgpu::Buffer,
    /// The drawn drops: a header (count) then one entry each.
    pub draw: wgpu::Buffer,
    /// Indirect dispatch arguments: one workgroup per drawn drop, then
    /// one thread per drawn drop.
    pub args: wgpu::Buffer,
    /// The spray look (a game sets it through `Renderer::water_spray_look`).
    pub look: WaterSprayLook,
    staged: Vec<SpawnGroup>,
    head: u32,
    spawns: u32,
    /// Crest samples this frame (spawns past the groups').
    crest: u32,
    /// Water seconds flown, and until when a drop may live.
    clock: f64,
    alive_until: f64,
    anchor: Option<IVec3>,
    frame: u32,
    /// The drops that may still live, per [`LIVES`] class: per frame
    /// when the last of them dies and how many, and their sum.
    alive: [VecDeque<(f64, u32)>; 3],
    alive_sum: u64,
    stats: WaterSprayStats,
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    bytes: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.max(16),
        usage,
        mapped_at_creation: false,
    })
}

/// Bytes of the draw list (room for the largest ring, so the spray
/// pass's binding of it outlives a ring change).
pub const DRAW_LIST_BYTES: u64 = DRAW_BYTES * (WATER_SPRAY_MAX as u64 + 1);

/// A zeroed ring of `cap` drops (every one dead).
fn ring(device: &wgpu::Device, cap: u32) -> wgpu::Buffer {
    buffer(
        device,
        "water spray drops",
        cap as u64 * DROP_BYTES,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    )
}
/// Bytes of the indirect arguments: one workgroup per drawn drop (the
/// splat and resolve kernels), one thread per drawn drop (the light).
pub const ARGS_SPLAT: u64 = 0;
/// See [`ARGS_SPLAT`].
pub const ARGS_LIGHT: u64 = 16;

impl WaterSpray {
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water spray"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                storage_entry(1, false, DROP_BYTES),
                storage_entry(2, true, 64),
                storage_entry(3, false, 2 * DRAW_BYTES),
                storage_entry(4, false, 32),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
    ) -> Result<[wgpu::ComputePipeline; 3], ShaderError> {
        let k = [("WG", WG as f64), crate::passes::TRANSLUCENT_CONSTANT];
        let entry = |name| build_compute_entry(device, loader, SHADER, name, layouts, &k);
        Ok([entry("spawn")?, entry("fly")?, entry("draw_args")?])
    }

    /// The spray over the world and frame groups, its crests' spray
    /// read from the wave maps `waves`.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        waves: &wgpu::TextureView,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let [spawn, step, args_kernel] =
            Self::build(device, loader, &[Some(world), Some(frame), Some(&layout)])?;
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let uniform = buffer(
            device,
            "water spray uniform",
            std::mem::size_of::<SprayWaterUniform>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let cap = WATER_SPRAY_CAP;
        let drops = ring(device, cap);
        let groups = buffer(
            device,
            "water spray groups",
            lithium_core::particle::MAX_SPRAY_EVENTS as u64 * 64,
            usage,
        );
        let draw = buffer(device, "water spray draw", DRAW_LIST_BYTES, usage);
        let args = buffer(
            device,
            "water spray args",
            32,
            usage | wgpu::BufferUsages::INDIRECT,
        );
        let placeholder = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &placeholder,
            entries: &[],
        });
        let mut s = Self {
            spawn,
            step,
            args_kernel,
            layout,
            bind_group,
            uniform,
            waves: waves.clone(),
            drops,
            cap,
            groups,
            draw,
            args,
            look: WaterSprayLook::default(),
            staged: Vec::new(),
            head: 0,
            spawns: 0,
            crest: 0,
            clock: 0.0,
            alive_until: f64::NEG_INFINITY,
            anchor: None,
            frame: 0,
            alive: Default::default(),
            alive_sum: 0,
            stats: WaterSprayStats::default(),
        };
        s.bind_group = s.create_bind_group(device);
        Ok(s)
    }

    fn create_bind_group(&self, device: &wgpu::Device) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water spray"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.drops.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.groups.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.draw.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.args.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&self.waves),
                },
            ],
        })
    }

    /// Read the wave maps `waves` (remade for another level count).
    pub fn set_waves(&mut self, device: &wgpu::Device, waves: &wgpu::TextureView) {
        self.waves = waves.clone();
        self.bind_group = self.create_bind_group(device);
    }

    /// A new ring of `cap` slots (every drop gone) when the look asks
    /// for another size.
    fn resize_ring(&mut self, device: &wgpu::Device, cap: u32) {
        if cap == self.cap {
            return;
        }
        self.cap = cap;
        self.drops = ring(device, cap);
        self.bind_group = self.create_bind_group(device);
        self.head = 0;
        self.alive_until = f64::NEG_INFINITY;
        self.alive.iter_mut().for_each(VecDeque::clear);
        self.alive_sum = 0;
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        [self.spawn, self.step, self.args_kernel] = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout)],
        )?;
        Ok(())
    }

    /// Whether drops may be alive (the step and draw kernels run).
    pub fn is_active(&self) -> bool {
        self.clock < self.alive_until
    }

    /// Plan this frame from the water's `events` (`fresh`: their tick is
    /// drawn for the first time, so bursts throw) and the sea's `crest`
    /// spray, `dt` world seconds at `time_scale` water seconds per world
    /// second, the drops measured from `anchor`; uploads the spawn groups
    /// and the uniform (and makes a new ring when
    /// [`WaterSprayLook::cap`] changed).
    #[allow(clippy::too_many_arguments)] // one frame's inputs
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        events: &[SprayEvent],
        crest: CrestSpray,
        fresh: bool,
        anchor: IVec3,
        dt: f32,
        time_scale: f32,
    ) {
        let look = self.look;
        let look = &look;
        self.resize_ring(device, look.cap.clamp(WATER_SPRAY_MIN, WATER_SPRAY_MAX));
        self.frame = self.frame.wrapping_add(1);
        let dt_w = (dt * time_scale).clamp(0.0, 0.1);
        self.clock += dt_w as f64;
        self.staged.clear();
        self.spawns = 0;
        if look.enabled {
            let mut total = 0.0f32;
            for (i, e) in events.iter().enumerate() {
                let n = share(e, fresh, dt_w, look);
                if n <= 0.0 {
                    continue;
                }
                // A frame's random remainder: the fraction rounds up when
                // a hash of the frame and the event is under it.
                let h = lithium_core::hash::mix64(((self.frame as u64) << 32) ^ i as u64);
                let r = (h >> 40) as f32 / (1u64 << 24) as f32;
                let n = (n + r).floor();
                if n < 1.0 {
                    continue;
                }
                total += n;
                self.staged.push(group(e, anchor, n as u32));
            }
            let scale = if total > SPAWN_CAP as f32 {
                SPAWN_CAP as f32 / total
            } else {
                1.0
            };
            let mut first = 0u32;
            for g in &mut self.staged {
                g.count = ((g.count as f32 * scale) as u32).max(1);
                g.first = first;
                first += g.count;
            }
            self.spawns = first;
            self.stats.cut += (total as u64).saturating_sub(first as u64);
        }
        self.crest = if look.enabled { crest.samples() } else { 0 };
        self.spawns += self.crest * CREST_DROPS;
        self.count_spawns();
        if self.spawns > 0 {
            self.alive_until = self.clock + MAX_LIFE_S as f64;
        }
        let shift = self.anchor.map_or(IVec3::ZERO, |old| old - anchor);
        self.anchor = Some(anchor);
        if !self.is_active() && self.spawns == 0 {
            return;
        }
        if !self.staged.is_empty() {
            queue.write_buffer(&self.groups, 0, bytemuck::cast_slice(&self.staged));
        }
        let u = SprayWaterUniform {
            anchor,
            spawns: self.spawns,
            shift,
            head: self.head,
            dt: dt_w,
            gravity: 9.81 * 16.0,
            drag: look.drag,
            runup: look.runup,
            groups: self.staged.len() as u32,
            seed: self.frame,
            size: look.size,
            snap: look.snap as u32,
            max_distance_m: look.max_distance_m,
            cap: self.cap,
            crest: self.crest,
            _pad: 0,
            wind: glam::Vec4::new(crest.dir.x, crest.dir.y, crest.wind * 16.0, 0.0),
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
        self.head = ((self.head as u64 + self.spawns as u64) % self.cap as u64) as u32;
    }

    /// The frame's spawns into the stats and the drops that may live.
    fn count_spawns(&mut self) {
        for q in &mut self.alive {
            while let Some(&(until, n)) = q.front() {
                if until > self.clock {
                    break;
                }
                q.pop_front();
                self.alive_sum -= n as u64;
            }
        }
        if self.spawns == 0 {
            return;
        }
        let mut per = [0u32; 3];
        for g in &self.staged {
            per[life_class(g.kind)] += g.count;
        }
        per[1] += self.crest * CREST_DROPS;
        let n = self.spawns as u64;
        let alive = self.alive_sum + n;
        self.stats.spawned += n;
        self.stats.overwritten += alive.saturating_sub(self.cap as u64).min(n);
        let cap = self.cap as u64;
        self.stats.peak_alive = self.stats.peak_alive.max(alive.min(cap * 4) as u32);
        for (c, k) in per.into_iter().enumerate() {
            if k > 0 {
                self.alive[c].push_back((self.clock + LIVES[c] as f64, k));
            }
        }
        self.alive_sum = alive;
    }

    /// What the spray spawned so far.
    pub fn stats(&self) -> WaterSprayStats {
        self.stats
    }

    /// The ring's slots.
    pub fn cap(&self) -> u32 {
        self.cap
    }

    /// Clear the draw list's count (before the pass).
    pub fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.is_active() {
            encoder.clear_buffer(&self.draw, 0, Some(DRAW_BYTES));
        }
    }

    /// Fly, list and spawn the drops in `pass` (groups 0 and 1 bound;
    /// group 2 is left on this pass's group).
    pub fn record(&self, pass: &mut wgpu::ComputePass<'_>) {
        if !self.is_active() {
            return;
        }
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_pipeline(&self.step);
        pass.dispatch_workgroups(self.cap.div_ceil(WG), 1, 1);
        pass.set_pipeline(&self.args_kernel);
        pass.dispatch_workgroups(1, 1, 1);
        if self.spawns > 0 {
            pass.set_pipeline(&self.spawn);
            pass.dispatch_workgroups(self.spawns.div_ceil(WG), 1, 1);
        }
    }

    /// Drops spawned this frame.
    pub fn spawned(&self) -> u32 {
        self.spawns
    }
}
