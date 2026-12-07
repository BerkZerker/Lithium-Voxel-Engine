//! Fire's flames in the spray pass (lighting.md "Fire"): the burning lights
//! at every level ([`crate::flames::Flames::lights`]) in a buffer that
//! grows with the fire (doubling, so it is replaced rarely and a frame
//! allocates nothing once grown), the kernels of `flame_list.wgsl`
//! that pick each cell's level within the frame's budget and list the units
//! on screen, the units' slots (the budget, sized to the screen, and a
//! quarter), the big units' list, the depth tiles, the indirect dispatches,
//! and the flame ramp's colour slots. The spray pass's flame kernels
//! (`spray_flames.wgsl`) draw the listed units.

use lithium_core::look::FireLook;

use super::{FLAME_SLOT_BASE, FLAME_SLOTS, WG, buffer, rows};
use crate::flames::{FlameLight, Flames};
use crate::gbuffer::{self, GBuffer};
use crate::passes::{build_compute_entry, storage_entry};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the unit list.
pub const SHADER: &str = "flame_list.wgsl";
/// Most units listed for a workgroup each (WGSL twin: `FLAME_BIG_CAP` in
/// `flame_column.wgsl`); past it a big unit draws itself.
pub const BIG_CAP: u32 = 65_535;
/// Words of the list before the big units (WGSL twin: `FLAME_HEAD`).
pub const HEAD: u32 = 16;
/// The budget's floor and ceiling, units (the ceiling holds the slots to
/// 20 MB, reached past 1440p).
const BUDGET: std::ops::RangeInclusive<u64> = 65_536..=1 << 20;
/// Bytes per light ([`FlameLight`]).
const LIGHT_BYTES: u64 = std::mem::size_of::<FlameLight>() as u64;
/// Bytes per listed unit.
const UNIT_BYTES: u64 = 16;
/// Lights the buffer holds at first.
const FIRST_LIGHTS: usize = 1024;
/// Edge of a depth tile, pixels (WGSL twin: `FLAME_TILE`).
pub const TILE: u32 = 16;
/// Flame units (cubes and sparks a light, over the lights) from which
/// the lights are culled behind the depth: a smaller fire costs less
/// than tiling the depth.
const HIDE_UNITS: u64 = 65_536;

/// The unit budget for `pixels` internal pixels at `per_unit` pixels a
/// unit (`FireLook::pixels_per_unit`: a fire is expected to draw at most
/// one unit for that many pixels, coarser levels taking over first).
fn budget(pixels: u64, per_unit: f32) -> u32 {
    let units = (pixels as f64 / per_unit.max(1.0) as f64) as u64;
    units.clamp(*BUDGET.start(), *BUDGET.end()) as u32
}

/// `g`'s internal pixels.
fn pixels(g: &GBuffer) -> u64 {
    g.size.x as u64 * g.size.y as u64
}

/// Unit slots for `budget`: a quarter more, for the units drawn varying
/// round what was expected (`flame_expected` in `flame_column.wgsl`).
fn slots(budget: u32) -> u32 {
    budget + budget / 4
}

/// `g`'s depth tiles.
fn tiles(g: &GBuffer) -> glam::UVec2 {
    g.size.map(|a| a.div_ceil(TILE))
}

/// See the module docs.
#[derive(Debug)]
pub struct FlameDraw {
    tiles_kernel: wgpu::ComputePipeline,
    count_kernel: wgpu::ComputePipeline,
    emit_kernel: wgpu::ComputePipeline,
    args_kernel: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    lights: wgpu::Buffer,
    /// Per light: the budget steps it is drawn at.
    steps: wgpu::Buffer,
    capacity: usize,
    /// The counts, then the big units (the spray pass binds it).
    pub list: wgpu::Buffer,
    /// The listed units (the spray pass binds it).
    pub units: wgpu::Buffer,
    /// The small and the big kernels' indirect dispatches.
    pub args: wgpu::Buffer,
    /// The G-buffer's depth and its tiles' farthest depths.
    depth: wgpu::TextureView,
    tiles: wgpu::Buffer,
    /// Depth tiles a row and a column.
    tile_count: glam::UVec2,
    /// Units a frame expects to draw (the slots hold a quarter more).
    budget: u32,
    /// Internal pixels and pixels a unit the budget is for.
    budget_for: (u64, f32),
    /// Lights this frame.
    count: u32,
    /// Whether this frame culls the lights behind the depth.
    hide: bool,
    /// The lights' generation the buffer holds.
    uploaded: Option<u64>,
    /// The look the ramp's colour slots were written for.
    ramp: Option<FireLook>,
    /// Bytes the last upload sent.
    pub sent: u64,
}

impl FlameDraw {
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("flame list"),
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
                storage_entry(1, true, LIGHT_BYTES),
                storage_entry(2, false, 4),
                storage_entry(3, false, HEAD as u64 * 4),
                storage_entry(4, false, UNIT_BYTES),
                storage_entry(5, false, 24),
                gbuffer::load_entry(6, wgpu::ShaderStages::COMPUTE, gbuffer::DEPTH_FORMAT),
                storage_entry(7, false, 4),
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
    ) -> Result<[wgpu::ComputePipeline; 4], ShaderError> {
        let k = [("WG", WG as f64)];
        let entry = |name| build_compute_entry(device, loader, SHADER, name, layouts, &k);
        Ok([
            entry("tiles")?,
            entry("count")?,
            entry("emit")?,
            entry("args")?,
        ])
    }

    /// The list over the world and frame groups, reading `uniform` (the
    /// spray uniform) and `g`'s depth, with a budget for its pixels.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        uniform: &wgpu::Buffer,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let [tiles_kernel, count_kernel, emit_kernel, args_kernel] =
            Self::build(device, loader, &[Some(world), Some(frame), Some(&layout)])?;
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let lights = buffer(
            device,
            "flame lights",
            FIRST_LIGHTS as u64 * LIGHT_BYTES,
            usage,
        );
        let steps = buffer(device, "flame steps", FIRST_LIGHTS as u64 * 4, usage);
        let list = buffer(device, "flame list", (HEAD + BIG_CAP) as u64 * 4, usage);
        let budget_for = (pixels(g), FireLook::default().pixels_per_unit);
        let budget = budget(budget_for.0, budget_for.1);
        let units = buffer(
            device,
            "flame units",
            slots(budget) as u64 * UNIT_BYTES,
            usage,
        );
        let args = buffer(
            device,
            "flame args",
            24,
            usage | wgpu::BufferUsages::INDIRECT,
        );
        let tile_count = tiles(g);
        let tiles = buffer(
            device,
            "flame tiles",
            tile_count.element_product() as u64 * 4,
            usage,
        );
        let depth = g.depth.view.clone();
        let bind_group = Self::create_bind_group(
            device,
            &layout,
            [uniform, &lights, &steps, &list, &units, &args, &tiles],
            &depth,
        );
        Ok(Self {
            tiles_kernel,
            count_kernel,
            emit_kernel,
            args_kernel,
            layout,
            bind_group,
            lights,
            steps,
            capacity: FIRST_LIGHTS,
            list,
            units,
            args,
            depth,
            tiles,
            tile_count,
            budget,
            budget_for,
            count: 0,
            hide: false,
            uploaded: None,
            ramp: None,
            sent: 0,
        })
    }

    /// The group binding `buffers` in order, the depth at 6 and the
    /// last buffer (the tiles) at 7.
    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        buffers: [&wgpu::Buffer; 7],
        depth: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let entries: [_; 8] = std::array::from_fn(|i| wgpu::BindGroupEntry {
            binding: i as u32,
            resource: match i {
                6 => wgpu::BindingResource::TextureView(depth),
                7 => buffers[6].as_entire_binding(),
                _ => buffers[i].as_entire_binding(),
            },
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("flame list"),
            layout,
            entries: &entries,
        })
    }

    fn rebind(&mut self, device: &wgpu::Device, uniform: &wgpu::Buffer) {
        self.bind_group = Self::create_bind_group(
            device,
            &self.layout,
            [
                uniform,
                &self.lights,
                &self.steps,
                &self.list,
                &self.units,
                &self.args,
                &self.tiles,
            ],
            &self.depth,
        );
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        [
            self.tiles_kernel,
            self.count_kernel,
            self.emit_kernel,
            self.args_kernel,
        ] = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout)],
        )?;
        Ok(())
    }

    /// Slots for the budget of `g`'s pixels and tiles for its depth (the
    /// spray pass must rebind [`FlameDraw::units`]).
    pub fn resize(&mut self, device: &wgpu::Device, uniform: &wgpu::Buffer, g: &GBuffer) {
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        self.budget_for.0 = pixels(g);
        self.size_units(device);
        self.tile_count = tiles(g);
        let n = self.tile_count.element_product() as u64;
        self.tiles = buffer(device, "flame tiles", n * 4, usage);
        self.depth = g.depth.view.clone();
        self.rebind(device, uniform);
    }

    /// The budget for [`FlameDraw::budget_for`] and slots for it.
    fn size_units(&mut self, device: &wgpu::Device) {
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        self.budget = budget(self.budget_for.0, self.budget_for.1);
        self.units = buffer(
            device,
            "flame units",
            slots(self.budget) as u64 * UNIT_BYTES,
            usage,
        );
    }

    /// Upload `flames`' lights when they changed (into larger buffers
    /// when they outgrew them) and the ramp's colour slots into `color`
    /// when `look` changed; new slots when `look`'s pixels a unit did.
    /// Returns whether [`FlameDraw::units`] was replaced (the spray pass
    /// must rebind it).
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        flames: &Flames,
        look: &FireLook,
        uniform: &wgpu::Buffer,
        color: &wgpu::Buffer,
    ) -> bool {
        let resized = self.budget_for.1 != look.pixels_per_unit;
        if resized {
            self.budget_for.1 = look.pixels_per_unit;
            self.size_units(device);
            self.rebind(device, uniform);
        }
        self.count = flames.lights.len() as u32;
        let per = look.height_voxels as u64 + look.sparks as u64;
        self.hide = self.count as u64 * per > HIDE_UNITS;
        self.sent = 0;
        if self.uploaded != Some(flames.generation()) {
            self.uploaded = Some(flames.generation());
            let n = flames.lights.len();
            if n > self.capacity {
                self.capacity = n.next_power_of_two();
                let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
                let c = self.capacity as u64;
                self.lights = buffer(device, "flame lights", c * LIGHT_BYTES, usage);
                self.steps = buffer(device, "flame steps", c * 4, usage);
                self.rebind(device, uniform);
            }
            if n > 0 {
                queue.write_buffer(&self.lights, 0, bytemuck::cast_slice(&flames.lights));
                self.sent += n as u64 * LIGHT_BYTES;
            }
        }
        if self.count > 0 && self.ramp != Some(*look) {
            self.ramp = Some(*look);
            let slots = ramp(look);
            queue.write_buffer(
                color,
                FLAME_SLOT_BASE as u64 * 32,
                bytemuck::cast_slice(&slots),
            );
            self.sent += std::mem::size_of_val(&slots) as u64;
        }
        resized
    }

    /// Whether there are flames this frame.
    pub fn is_active(&self) -> bool {
        self.count > 0
    }

    /// Whether this frame culls the lights behind the depth (the spray
    /// uniform's `flame_hide`).
    pub fn hides(&self) -> bool {
        self.hide
    }

    /// Units a frame may expect to draw (the spray uniform's
    /// `flame_budget`).
    pub fn budget(&self) -> u32 {
        self.budget
    }

    /// Unit slots (the spray uniform's `flame_slots`).
    pub fn slots(&self) -> u32 {
        slots(self.budget)
    }

    /// Bytes of GPU memory held (lights, steps, list, units, args, tiles).
    pub fn bytes(&self) -> u64 {
        [
            &self.lights,
            &self.steps,
            &self.list,
            &self.units,
            &self.args,
            &self.tiles,
        ]
        .iter()
        .map(|b| b.size())
        .sum()
    }

    /// Zero the list's counts (before the pass).
    pub fn clear(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.is_active() {
            encoder.clear_buffer(&self.list, 0, Some(HEAD as u64 * 4));
        }
    }

    /// Tile the depth, count, pick and list the units and write their
    /// dispatches (groups 0 and 1 bound; group 2 is left on this list's
    /// group).
    pub fn record(&self, pass: &mut wgpu::ComputePass<'_>) {
        if !self.is_active() {
            return;
        }
        pass.set_bind_group(2, &self.bind_group, &[]);
        if self.hide {
            pass.set_pipeline(&self.tiles_kernel);
            pass.dispatch_workgroups(self.tile_count.x, self.tile_count.y, 1);
        }
        let (x, y) = rows(self.count.div_ceil(WG));
        pass.set_pipeline(&self.count_kernel);
        pass.dispatch_workgroups(x, y, 1);
        pass.set_pipeline(&self.emit_kernel);
        pass.dispatch_workgroups(x, y, 1);
        pass.set_pipeline(&self.args_kernel);
        pass.dispatch_workgroups(1, 1, 1);
    }
}

/// The colour slots of the flame ramp (emitted radiance: the sunlit
/// colour, no sky-lit one): code `c` below 255 at `c / 254` along core,
/// middle, tip; 255 a spark, glowing like the middle of a flame.
fn ramp(look: &FireLook) -> [[f32; 4]; 2 * FLAME_SLOTS] {
    let mut out = [[0.0; 4]; 2 * FLAME_SLOTS];
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| {
        let m = |i: usize| a[i] * (1.0 - t) + b[i] * t;
        [m(0), m(1), m(2), 0.0]
    };
    for (c, slot) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        slot[0] = if c == FLAME_SLOTS - 1 {
            let m = look.mid;
            [m[0] * 1.5, m[1] * 1.5, m[2] * 1.5, 0.0]
        } else {
            let t = c as f32 / 254.0;
            if t < 0.5 {
                mix(look.core, look.mid, t * 2.0)
            } else {
                mix(look.mid, look.tip, t * 2.0 - 1.0)
            }
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ramp_runs_core_to_tip_and_sparks_glow_mid() {
        let look = FireLook::default();
        let r = ramp(&look);
        let c = look.core;
        assert_eq!(r[0], [c[0], c[1], c[2], 0.0]);
        let t = look.tip;
        assert_eq!(r[2 * 254], [t[0], t[1], t[2], 0.0]);
        assert_eq!(r[2 * 255][0], look.mid[0] * 1.5);
        assert!(r.iter().skip(1).step_by(2).all(|s| *s == [0.0; 4]));
    }

    /// The default 4 pixels a unit gives the budget the old integer
    /// division did; others scale it, inside the floor and ceiling.
    #[test]
    fn the_budget_follows_the_pixels_a_unit() {
        for (w, h) in [(1280u64, 720u64), (1920, 1080), (2560, 1440), (1441, 811)] {
            let px = w * h;
            let old = (px / 4).clamp(*BUDGET.start(), *BUDGET.end()) as u32;
            assert_eq!(budget(px, 4.0), old, "{w}x{h}");
        }
        assert_eq!(budget(1920 * 1080, 8.0), 259_200);
        assert_eq!(budget(1920 * 1080, 2.0), 1_036_800);
        assert_eq!(budget(640 * 360, 8.0), *BUDGET.start() as u32);
    }

    #[test]
    fn the_shaders_constants_match() {
        let column = include_str!("../../../shaders/flame_column.wgsl");
        assert!(column.contains(&format!("const FLAME_BIG_CAP: u32 = {BIG_CAP}u;")));
        let base = FLAME_SLOT_BASE;
        assert!(column.contains(&format!("const FLAME_SLOT_BASE: u32 = {base}u;")));
        assert!(column.contains(&format!("const FLAME_HEAD: u32 = {HEAD}u;")));
        assert!(column.contains(&format!("const FLAME_TILE: u32 = {TILE}u;")));
        let levels = crate::flames::FLAME_LEVELS;
        assert!(column.contains(&format!("const FLAME_LEVELS: u32 = {levels}u;")));
    }
}
