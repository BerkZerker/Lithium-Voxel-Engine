//! Spray pass (`spray.wgsl`; water.md "Spray"; destruction.md
//! "Falling remnants"): the particle system's presentation-only points,
//! every one a box (falling voxels, dust and steam as turned cubes, leaves
//! as turned plates), lit (sky ambient and the sun with one shadow ray
//! each) and ray-box tested per pixel into a per-pixel depth and index
//! buffer after the primary pass; the composite pass draws the winners.
//! Nothing runs, and nothing is cleared, while there are no particles.
//! Fire's flames and sparks ([`flames`]) are grown on the GPU from the
//! burning lights and drawn as emissive boxes in the same buffers, and the
//! water's GPU drops ([`water`]) fly in this pass too, before the splats,
//! and are drawn as voxels by the kernels of `spray_water.wgsl` (colours
//! from [`DROP_BASE`] up).

use glam::IVec3;
use lithium_core::particle::{ParticlePoint, ParticleShape};

use crate::flames::Flames;
use crate::gbuffer::{self, GBuffer};
use crate::passes::{build_compute_entry, storage_entry};
use crate::shader::{ShaderError, ShaderLoader};

pub mod flames;
pub mod water;

/// Shader file of this pass.
pub const SHADER: &str = "spray.wgsl";
/// Most voxel particles drawn (remnants, leaves, dust, steam): twin of
/// `lithium_sim::particles::MAX_PARTICLES` (the app asserts they agree).
pub const PARTICLE_POINTS: usize = 4096;
/// Colour slot of the flame ramp's code 0 (WGSL twin: `FLAME_SLOT_BASE`
/// in `flame_column.wgsl`): codes 0 to 254 along the ramp, 255 the
/// sparks', written when the fire's look changes. Flames take no slot of
/// their own, so a fire of any size fits.
pub const FLAME_SLOT_BASE: usize = PARTICLE_POINTS;
/// Colour slots of the flame ramp.
pub const FLAME_SLOTS: usize = 256;
/// Colour slot of the first water drop (WGSL twin: `WATER_DROP_BASE` in
/// `spray_water.wgsl`).
pub const DROP_BASE: usize = FLAME_SLOT_BASE + FLAME_SLOTS;
/// Colour slots: the CPU points', the flame ramp's, then the water's GPU
/// drops (at most [`water::WATER_SPRAY_MAX`]); the index word holds a
/// slot + 1 in [`INDEX_BITS`].
pub const SPRAY_POINTS: usize = DROP_BASE + water::WATER_SPRAY_MAX as usize;
const _: () = assert!(SPRAY_POINTS < 1 << INDEX_BITS);
/// Bits of the per-pixel index word holding the winning slot + 1; the
/// face's sun and sky shares take [`SHARE_BITS`] each above them (WGSL
/// twins: `SPRAY_INDEX_BITS`, `SPRAY_SHARE_BITS` in `common.wgsl`).
pub const INDEX_BITS: u32 = 16;
/// Bits of each share in the index word (see [`INDEX_BITS`]).
pub const SHARE_BITS: u32 = 8;
const _: () = assert!(INDEX_BITS + 2 * SHARE_BITS == 32);
/// Most workgroups along x of a dispatch; more dispatch further rows
/// (a dimension holds at most 65,535).
const ROW_GROUPS: u32 = 32_768;
/// Bytes per packed point (`spray_points` in `spray.wgsl`).
const POINT_BYTES: u64 = 16;
const WG: u32 = 64;

/// The spray uniform. WGSL twin: `SprayUniform` in `spray_box.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SprayUniform {
    /// Absolute level 0 voxel of the CPU points' frame origin.
    pub origin: IVec3,
    /// CPU points this frame.
    pub count: u32,
    /// The liquid's foam colour (linear).
    pub foam: [f32; 3],
    /// Lights the flames grow from, every level (0: no flames).
    pub flame_lights: u32,
    /// Flame units a frame may expect to draw
    /// ([`flames::FlameDraw::budget`]).
    pub flame_budget: u32,
    /// Sparks per light ([`crate::flames::FlameClock`]).
    pub flame_sparks: u32,
    /// The flicker step.
    pub flame_step: u32,
    /// Whole spark lives elapsed.
    pub spark_life: u32,
    /// The fraction of the current spark life.
    pub spark_t: f32,
    /// 1 when the flames' lights are culled behind the depth
    /// ([`flames::FlameDraw::hides`]).
    pub flame_hide: u32,
    /// Flame unit slots ([`flames::FlameDraw::slots`]).
    pub flame_slots: u32,
    /// The share of the sparks that fly ([`crate::flames::FlameClock`]).
    pub spark_share: f32,
}

const _: () = assert!(std::mem::size_of::<SprayUniform>() == 64);

/// `(x, y)` workgroups for `groups` in rows of [`ROW_GROUPS`].
fn rows(groups: u32) -> (u32, u32) {
    (groups.min(ROW_GROUPS), groups.div_ceil(ROW_GROUPS))
}

/// The four words of point `p` at quantised offset `q` (1/8 voxels from
/// the origin; see `spray_points` in `spray.wgsl`).
fn pack(p: &ParticlePoint, q: glam::Vec3) -> [u32; 4] {
    let size = (p.size * 32.0).round().clamp(1.0, 255.0) as u32;
    let shape = match p.shape {
        ParticleShape::Cube => 2u32,
        ParticleShape::Plate => 3,
    };
    let c = |x: f32| (x.clamp(0.0, 1.0).sqrt() * 255.0).round() as u32;
    let colour = c(p.color[0]) | c(p.color[1]) << 8 | c(p.color[2]) << 16;
    let r = p.rotation.normalize();
    let s = |x: f32| ((x.clamp(-1.0, 1.0) * 127.0).round() as i32 as u32) & 0xFF;
    [
        q.x as u32 | (q.y as u32) << 16,
        q.z as u32 | size << 16 | shape << 24,
        colour,
        s(r.x) | s(r.y) << 8 | s(r.z) << 16 | s(r.w) << 24,
    ]
}

/// The spray pass (see the module docs).
#[derive(Debug)]
pub struct SprayPass {
    light: wgpu::ComputePipeline,
    splat: wgpu::ComputePipeline,
    resolve: wgpu::ComputePipeline,
    water_light: wgpu::ComputePipeline,
    water_splat: wgpu::ComputePipeline,
    water_resolve: wgpu::ComputePipeline,
    flame_splat: wgpu::ComputePipeline,
    flame_splat_big: wgpu::ComputePipeline,
    flame_resolve: wgpu::ComputePipeline,
    flame_resolve_big: wgpu::ComputePipeline,
    /// The water's GPU drops.
    pub water: water::WaterSpray,
    /// Fire's flames.
    pub flames: flames::FlameDraw,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    points: wgpu::Buffer,
    /// Per point: lit colour and distance (composite reads it).
    pub color: wgpu::Buffer,
    depth: wgpu::Buffer,
    /// Per internal pixel: winning point + 1 (composite reads it).
    pub index: wgpu::Buffer,
    /// The G-buffer depth the splats test against.
    gbuffer_depth: wgpu::TextureView,
    pixels: u64,
    count: u32,
    /// The index buffer holds last frame's spray (clear it).
    dirty: bool,
    packed: Vec<[u32; 4]>,
    /// This frame's uniform (written when the pass runs).
    frame: SprayUniform,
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

impl SprayPass {
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("spray"),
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
                storage_entry(1, true, POINT_BYTES),
                storage_entry(2, false, 32),
                storage_entry(3, false, 4),
                storage_entry(4, false, 4),
                gbuffer::load_entry(5, wgpu::ShaderStages::COMPUTE, gbuffer::DEPTH_FORMAT),
                storage_entry(6, true, 32),
                storage_entry(7, true, 16),
                storage_entry(8, true, flames::HEAD as u64 * 4),
            ],
        })
    }

    fn pixel_buffers(device: &wgpu::Device, g: &GBuffer) -> (wgpu::Buffer, wgpu::Buffer, u64) {
        let size = g.size;
        let pixels = size.x as u64 * size.y as u64;
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        (
            buffer(device, "spray depth", pixels * 4, usage),
            buffer(device, "spray index", pixels * 4, usage),
            pixels,
        )
    }

    fn create_bind_group(&self, device: &wgpu::Device) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("spray"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.points.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.color.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.depth.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.index.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&self.gbuffer_depth),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.water.draw.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: self.flames.units.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: self.flames.list.as_entire_binding(),
                },
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
    ) -> Result<[wgpu::ComputePipeline; 10], ShaderError> {
        let k = [("WG", WG as f64), crate::passes::TRANSLUCENT_CONSTANT];
        let entry = |name| build_compute_entry(device, loader, SHADER, name, layouts, &k);
        Ok([
            entry("light")?,
            entry("splat")?,
            entry("resolve")?,
            entry("water_light")?,
            entry("water_splat")?,
            entry("water_resolve")?,
            entry("flame_splat")?,
            entry("flame_splat_big")?,
            entry("flame_resolve")?,
            entry("flame_resolve_big")?,
        ])
    }

    /// The pass over the world, frame and sky groups; buffers for `g`'s
    /// size; the water's crest spray reads the wave maps `waves`.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
        waves: &wgpu::TextureView,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let [
            light,
            splat,
            resolve,
            water_light,
            water_splat,
            water_resolve,
            flame_splat,
            flame_splat_big,
            flame_resolve,
            flame_resolve_big,
        ] = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&layout), Some(sky)],
        )?;
        let water = water::WaterSpray::new(device, loader, world, frame, waves)?;
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let (depth, index, pixels) = Self::pixel_buffers(device, g);
        let uniform = buffer(
            device,
            "spray uniform",
            std::mem::size_of::<SprayUniform>() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let flames = flames::FlameDraw::new(device, loader, world, frame, &uniform, g)?;
        let points = buffer(
            device,
            "spray points",
            PARTICLE_POINTS as u64 * POINT_BYTES,
            usage,
        );
        // Two colours per point.
        let color = buffer(device, "spray colour", SPRAY_POINTS as u64 * 32, usage);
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
            light,
            splat,
            resolve,
            water_light,
            water_splat,
            water_resolve,
            flame_splat,
            flame_splat_big,
            flame_resolve,
            flame_resolve_big,
            water,
            flames,
            layout,
            bind_group,
            uniform,
            points,
            color,
            depth,
            index,
            gbuffer_depth: g.depth.view.clone(),
            pixels,
            count: 0,
            dirty: false,
            packed: Vec::new(),
            frame: SprayUniform::default(),
        };
        s.bind_group = s.create_bind_group(device);
        Ok(s)
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        [
            self.light,
            self.splat,
            self.resolve,
            self.water_light,
            self.water_splat,
            self.water_resolve,
            self.flame_splat,
            self.flame_splat_big,
            self.flame_resolve,
            self.flame_resolve_big,
        ] = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout), Some(sky)],
        )?;
        self.water.rebuild(device, loader, world, frame)?;
        self.flames.rebuild(device, loader, world, frame)?;
        Ok(())
    }

    /// New pixel buffers for a resized G-buffer (the composite pass must
    /// rebind them).
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer) {
        (self.depth, self.index, self.pixels) = Self::pixel_buffers(device, g);
        self.flames.resize(device, &self.uniform, g);
        self.dirty = false;
        self.gbuffer_depth = g.depth.view.clone();
        self.bind_group = self.create_bind_group(device);
    }

    /// Upload this frame's points (at most [`PARTICLE_POINTS`]) with the
    /// liquid's linear foam colour, and `flames`' lights (when they
    /// changed) and clock, with the fire's look.
    #[allow(clippy::too_many_arguments)] // one frame's inputs
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        points: &[ParticlePoint],
        anchor: IVec3,
        foam: [f32; 3],
        flames: &Flames,
        fire: &lithium_core::look::FireLook,
    ) {
        self.packed.clear();
        let mut origin = IVec3::ZERO;
        if let Some(lo) = points.iter().map(|p| p.pos).reduce(|a, b| a.min(b)) {
            let lo = lo.floor();
            origin = anchor + lo.as_ivec3();
            for p in points.iter().take(PARTICLE_POINTS) {
                let q = ((p.pos - lo) * 8.0).round();
                if q.max_element() <= 65535.0 {
                    self.packed.push(pack(p, q));
                }
            }
        }
        self.count = self.packed.len() as u32;
        if self.count > 0 {
            queue.write_buffer(&self.points, 0, bytemuck::cast_slice(&self.packed));
        }
        if self
            .flames
            .upload(device, queue, flames, fire, &self.uniform, &self.color)
        {
            self.bind_group = self.create_bind_group(device);
        }
        let c = flames.clock;
        self.frame = SprayUniform {
            origin,
            count: self.count,
            foam,
            flame_lights: flames.lights.len() as u32,
            flame_budget: self.flames.budget(),
            flame_sparks: c.sparks,
            flame_step: c.step,
            spark_life: c.spark_life,
            spark_t: c.spark_t,
            flame_hide: self.flames.hides() as u32,
            flame_slots: self.flames.slots(),
            spark_share: c.spark_share,
        };
    }

    /// Points this frame.
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Whether the pass draws anything this frame (points, flames or the
    /// water's GPU drops).
    pub fn is_active(&self) -> bool {
        self.count > 0 || self.flames.is_active() || self.water.is_active()
    }

    /// Read the wave maps `waves` (remade for another level count).
    pub fn set_waves(&mut self, device: &wgpu::Device, waves: &wgpu::TextureView) {
        self.water.set_waves(device, waves);
    }

    /// Plan this frame's water drops ([`water::WaterSpray::prepare`]),
    /// after [`SprayPass::upload`]; `foam` is the liquid's foam colour
    /// (linear), which the drops take.
    #[allow(clippy::too_many_arguments)] // one frame's inputs
    pub fn prepare_water(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        events: &[lithium_core::particle::SprayEvent],
        crest: water::CrestSpray,
        fresh: bool,
        anchor: IVec3,
        dt: f32,
        time_scale: f32,
        foam: [f32; 3],
    ) {
        self.water
            .prepare(device, queue, events, crest, fresh, anchor, dt, time_scale);
        self.frame.foam = foam;
        if self.is_active() {
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&self.frame));
        }
    }

    /// Bytes the last [`SprayPass::upload`] sent.
    pub fn upload_bytes(&self) -> u64 {
        let points = self.count as u64 * POINT_BYTES;
        let uniform = if self.is_active() {
            std::mem::size_of::<SprayUniform>() as u64
        } else {
            0
        };
        points + self.flames.sent + uniform
    }

    /// Record the pass (nothing without points, but clearing what the
    /// last frame's spray left; the caller marks the timer's slot empty
    /// then).
    pub fn record(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        if !self.is_active() {
            // The timer marks the pass empty.
            if self.dirty {
                encoder.clear_buffer(&self.index, 0, None);
                self.dirty = false;
            }
            return;
        }
        encoder.clear_buffer(&self.depth, 0, None);
        encoder.clear_buffer(&self.index, 0, None);
        self.water.clear(encoder);
        self.flames.clear(encoder);
        self.dirty = true;
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("spray"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        // The water's drops fly and the flame units are listed first
        // (their own groups 2).
        self.water.record(&mut pass);
        self.flames.record(&mut pass);
        let drops = self.water.is_active();
        let flames = self.flames.is_active();
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_bind_group(3, sky, &[]);
        let points = self.count;
        if points > 0 {
            pass.set_pipeline(&self.light);
            pass.dispatch_workgroups(points.div_ceil(WG), 1, 1);
            pass.set_pipeline(&self.splat);
            let (x, y) = rows(points);
            pass.dispatch_workgroups(x, y, 1);
        }
        if flames {
            pass.set_pipeline(&self.flame_splat);
            pass.dispatch_workgroups_indirect(&self.flames.args, 0);
            pass.set_pipeline(&self.flame_splat_big);
            pass.dispatch_workgroups_indirect(&self.flames.args, 12);
        }
        if drops {
            pass.set_pipeline(&self.water_light);
            pass.dispatch_workgroups_indirect(&self.water.args, water::ARGS_LIGHT);
            pass.set_pipeline(&self.water_splat);
            pass.dispatch_workgroups_indirect(&self.water.args, water::ARGS_SPLAT);
        }
        if points > 0 {
            pass.set_pipeline(&self.resolve);
            let (x, y) = rows(points);
            pass.dispatch_workgroups(x, y, 1);
        }
        if flames {
            pass.set_pipeline(&self.flame_resolve);
            pass.dispatch_workgroups_indirect(&self.flames.args, 0);
            pass.set_pipeline(&self.flame_resolve_big);
            pass.dispatch_workgroups_indirect(&self.flames.args, 12);
        }
        if drops {
            pass.set_pipeline(&self.water_resolve);
            pass.dispatch_workgroups_indirect(&self.water.args, water::ARGS_SPLAT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The WGSL constants twin the Rust ones.
    #[test]
    fn the_shaders_slots_match() {
        let drops = include_str!("../../shaders/spray_water.wgsl");
        assert!(drops.contains(&format!("const WATER_DROP_BASE: u32 = {DROP_BASE}u;")));
        let common = include_str!("../../shaders/common.wgsl");
        assert!(common.contains(&format!("const SPRAY_INDEX_BITS: u32 = {INDEX_BITS}u;")));
        assert!(common.contains(&format!("const SPRAY_SHARE_BITS: u32 = {SHARE_BITS}u;")));
        let max = (1 << SHARE_BITS) - 1;
        assert!(common.contains(&format!("const SPRAY_SHARE_MAX: f32 = {max}.0;")));
        let max = water::WATER_SPRAY_MAX;
        assert!(drops.contains(&format!("const WATER_DROP_CAP: u32 = {max}u;")));
    }
}
