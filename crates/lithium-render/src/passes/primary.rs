//! Primary pass: one ray per pixel into the G-buffer (`primary.wgsl`).

use crate::gbuffer::{self, GBuffer, Target};
use crate::passes::{
    VARIANTS, WORKGROUP, build_compute, build_trace_variants, dispatch_size, opaque_index,
    texture_bind_group, trace_variants, water_variant,
};
use crate::shader::{ShaderError, ShaderLoader};
use crate::water::{WaterGpu, WaveMap};

/// Shader file of this pass.
pub const SHADER: &str = "primary.wgsl";

/// Override constants: the 8x8 workgroup, `TRACE_RESTART` (in `trace.wgsl`:
/// the chunk DDA computes `t_next` from the cell on every step so a walk
/// restarted at the beam distance gives bit-identical hits), and
/// `TRACE_JUMPS` (the chunk walk jumps over cubes of empty chunks, exact;
/// 1-2 % faster here). The tight brick boxes (`TRACE_BOXES`) stay off: they
/// made this pass 11 % slower.
pub const PRIMARY_CONSTANTS: &[(&str, f64)] = &[
    ("WG_X", WORKGROUP as f64),
    ("WG_Y", WORKGROUP as f64),
    ("TRACE_RESTART", 1.0),
    ("TRACE_JUMPS", 1.0),
];

/// The override of the heat map's pipelines: the pass stores each
/// pixel's DDA iterations (`--debug-view iterations`,
/// `Renderer::keep_iterations`). Without the store the walk's count is
/// dead code: 2 % off the pass.
pub const ITERATIONS_CONSTANT: (&str, f64) = ("ITERATIONS", 1.0);

/// A set of the pass's pipelines: per tracing variant, and the moving
/// water's ([`PrimaryPass`]).
type Pipelines = (
    [wgpu::ComputePipeline; VARIANTS],
    [wgpu::ComputePipeline; 2],
);

/// The primary ray pass.
#[derive(Debug)]
pub struct PrimaryPass {
    /// Without and with object tracing and translucent materials
    /// (`passes::trace_variants`, indexed by `passes::variant`).
    pipelines: [wgpu::ComputePipeline; VARIANTS],
    /// The translucent variants that walk the moving water's voxels
    /// (`WATER_VOXELS`, bound only while the water has moving water; a
    /// variant the driver fails to build is the one without the walk),
    /// indexed by `passes::opaque_index`.
    moving: [wgpu::ComputePipeline; 2],
    /// The same with [`ITERATIONS_CONSTANT`], built on first use
    /// ([`PrimaryPass::ensure_heat`]).
    heat: Option<Pipelines>,
    layout: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    /// Bindings 10-13: the lighting G-buffer's depth, normal/material,
    /// motion and albedo, which this pass fills at the top-left pixel of
    /// each 2x2 block at lighting scale 0.5 (replacing a gather pass), else
    /// 1x1 stand-ins it never writes.
    light_views: [wgpu::TextureView; 4],
    /// Moving water's store and the wave state (bindings 7 and 8).
    pub water: WaterGpu,
    /// Still water's wave maps, water columns and ocean (bindings 14-18),
    /// written before this pass while waves are drawn
    /// ([`PrimaryPass::record_waves`]).
    pub waves: WaveMap,
}

impl PrimaryPass {
    /// Group 2 layout: the G-buffer as write-only storage textures, the
    /// beam tiles read with `textureLoad`, and the lighting G-buffer's
    /// surface textures (10-13); WGSL twin: `primary.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("primary"),
            entries: &Self::layout_entries(),
        })
    }

    /// The entries of the group 2 layout.
    fn layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
        let mut entries = vec![
            gbuffer::storage_write_entry(0, gbuffer::DEPTH_FORMAT),
            gbuffer::storage_write_entry(1, gbuffer::NORMAL_MATERIAL_FORMAT),
            gbuffer::storage_write_entry(2, gbuffer::MOTION_FORMAT),
            gbuffer::storage_write_entry(3, gbuffer::ALBEDO_FORMAT),
            gbuffer::storage_write_entry(4, gbuffer::DEBUG_FORMAT),
            gbuffer::load_entry(5, wgpu::ShaderStages::COMPUTE, gbuffer::BEAM_FORMAT),
            crate::passes::storage_entry(6, false, 4),
            gbuffer::storage_write_entry(10, gbuffer::DEPTH_FORMAT),
            gbuffer::storage_write_entry(11, gbuffer::NORMAL_MATERIAL_FORMAT),
            gbuffer::storage_write_entry(12, gbuffer::MOTION_FORMAT),
            gbuffer::storage_write_entry(13, gbuffer::ALBEDO_FORMAT),
        ];
        entries.extend(crate::water::bind::layout_entries());
        entries
    }

    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        g: &GBuffer,
        light: &[wgpu::TextureView; 4],
        water: &WaterGpu,
        waves: &WaveMap,
    ) -> wgpu::BindGroup {
        let views = [
            &g.depth.view,
            &g.normal_material.view,
            &g.motion.view,
            &g.albedo.view,
            &g.debug.view,
            &g.beam.view,
        ];
        let mut extra = vec![
            wgpu::BindGroupEntry {
                binding: 6,
                resource: g.glossy.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: wgpu::BindingResource::TextureView(&light[0]),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: wgpu::BindingResource::TextureView(&light[1]),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: wgpu::BindingResource::TextureView(&light[2]),
            },
            wgpu::BindGroupEntry {
                binding: 13,
                resource: wgpu::BindingResource::TextureView(&light[3]),
            },
        ];
        extra.extend(crate::water::bind::bind_entries(water, waves));
        texture_bind_group(device, "primary", layout, 0, &views, &extra)
    }

    /// The pipelines, with [`ITERATIONS_CONSTANT`] for `heat`.
    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>],
        heat: bool,
    ) -> Result<Pipelines, ShaderError> {
        let mut constants = PRIMARY_CONSTANTS.to_vec();
        if heat {
            constants.push(ITERATIONS_CONSTANT);
        }
        let plain = build_trace_variants(device, loader, SHADER, "main", layouts, &constants)?;
        // The walk variants; a driver failure keeps the variant without.
        let water = |v: usize, plain: &wgpu::ComputePipeline| {
            // The view from under water follows the trace's runs
            // (`TRACE_RUNS` in `trace.wgsl`).
            let mut k = trace_variants(&constants)[v].clone();
            k.push(("TRACE_RUNS", 1.0));
            water_variant(
                "primary.wgsl (moving water then draws from the world's voxels, a tick behind)",
                &k,
                plain,
                |k| build_compute(device, loader, SHADER, layouts, k),
            )
        };
        let moving = [water(2, &plain[2])?, water(3, &plain[3])?];
        Ok((plain, moving))
    }

    /// Build the pipeline and bind the G-buffer; `sky` is the group 3
    /// layout of the sky tables (sky pixels' albedo).
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
    ) -> Result<Self, ShaderError> {
        let layout = Self::create_layout(device);
        let (pipelines, moving) = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&layout), Some(sky)],
            false,
        )?;
        let water = WaterGpu::new(device);
        let waves = WaveMap::new(
            device,
            loader,
            world,
            frame,
            &water.uniform,
            crate::water::WAVE_LEVELS,
        )?;
        let light_views = Self::light_views(device, None);
        let bind_group = Self::create_bind_group(device, &layout, g, &light_views, &water, &waves);
        Ok(Self {
            pipelines,
            moving,
            heat: None,
            layout,
            bind_group,
            light_views,
            water,
            waves,
        })
    }

    /// Recompile; on error the old pipeline stays.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        (self.pipelines, self.moving) = Self::build(
            device,
            loader,
            &[Some(world), Some(frame), Some(&self.layout), Some(sky)],
            false,
        )?;
        self.waves.rebuild(device, loader, world, frame)?;
        self.heat = None;
        Ok(())
    }

    /// Build the heat map's pipelines if they are not yet (the groups'
    /// layouts: world, frame, sky); on error the frame draws with the
    /// others and the heat map stays as it was.
    pub fn ensure_heat(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        [world, frame, sky]: [&wgpu::BindGroupLayout; 3],
    ) {
        if self.heat.is_some() {
            return;
        }
        let layouts = [Some(world), Some(frame), Some(&self.layout), Some(sky)];
        match Self::build(device, loader, &layouts, true) {
            Ok(p) => self.heat = Some(p),
            Err(e) => log::error!("{SHADER}: the heat map's pipelines: {e}"),
        }
    }

    /// The views of bindings 10-13: `light`'s, or 1x1 stand-ins.
    fn light_views(device: &wgpu::Device, light: Option<&GBuffer>) -> [wgpu::TextureView; 4] {
        if let Some(l) = light {
            return [&l.depth, &l.normal_material, &l.motion, &l.albedo].map(|t| t.view.clone());
        }
        [
            gbuffer::DEPTH_FORMAT,
            gbuffer::NORMAL_MATERIAL_FORMAT,
            gbuffer::MOTION_FORMAT,
            gbuffer::ALBEDO_FORMAT,
        ]
        .map(|f| Target::new(device, "primary light stand-in", glam::UVec2::ONE, f).view)
    }

    /// Remake the wave maps for `levels` levels (`RenderSettings::
    /// wave_levels`); the caller rebinds ([`PrimaryPass::resize`]).
    pub fn set_wave_levels(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        levels: u32,
    ) -> Result<(), ShaderError> {
        self.waves = WaveMap::new(device, loader, world, frame, &self.water.uniform, levels)?;
        Ok(())
    }

    /// Rebind after the G-buffers were recreated; `light`: the lighting
    /// G-buffer while lighting runs at half resolution.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer, light: Option<&GBuffer>) {
        self.light_views = Self::light_views(device, light);
        self.bind_group = Self::create_bind_group(
            device,
            &self.layout,
            g,
            &self.light_views,
            &self.water,
            &self.waves,
        );
    }

    /// Upload this frame's moving water (and the wave state in
    /// `water.u`) at presentation time `time`, a tick `tick_s` long
    /// ([`WaterGpu::upload`]).
    pub fn upload_water(
        &mut self,
        queue: &wgpu::Queue,
        moving: &lithium_core::water::MovingWater,
        time: f64,
        tick_s: f64,
        camera: glam::DVec3,
    ) {
        self.water.upload(queue, moving, time, tick_s, camera);
    }

    /// Record the wave maps while still water's waves are drawn
    /// ([`WaveMap`]; the uniform's `wave_levels` says how many).
    pub fn record_waves(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> bool {
        let levels = self.water.u.wave_levels;
        if levels == 0 {
            return false;
        }
        self.waves.record(encoder, world, frame, levels, timestamps);
        true
    }

    /// Record the pass; `variant` (`passes::variant`): whether the world
    /// mirror holds objects and translucent voxels. The moving water
    /// variant runs instead of a translucent one while there is moving
    /// water; with `heat` the heat map's ([`PrimaryPass::ensure_heat`]),
    /// once built.
    #[allow(clippy::too_many_arguments)] // reason: the shared groups plus the pass's switches
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        size: glam::UVec2,
        variant: usize,
        heat: bool,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("primary"),
            timestamp_writes: timestamps,
        });
        let (pipelines, moving) = match &self.heat {
            Some((p, m)) if heat => (p, m),
            _ => (&self.pipelines, &self.moving),
        };
        let pipeline = if variant & 2 != 0 && self.water.active() {
            &moving[opaque_index(variant)]
        } else {
            &pipelines[variant]
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_bind_group(3, sky, &[]);
        let (x, y) = dispatch_size(size);
        pass.dispatch_workgroups(x, y, 1);
    }
}
