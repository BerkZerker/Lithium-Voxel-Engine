//! Bloom (`bloom.wgsl`, `bloom_blur.wgsl`), timed pass
//! "bloom" after the exposure pass: a bright-pass of the exposed scene at a
//! quarter of the internal resolution with a soft knee, a 13-tap
//! downsampling chain of [`gbuffer::BLOOM_LEVELS`] levels and tent
//! upsampling back up, each wider level weighted by the look's `spread`.
//! The TAA and the composite add the finest sum
//! ([`GBuffer::bloom_up`]`[0]`) before the tone map, scaled by the
//! intensity over [`chain_weight`]. The bright-pass is a running average: a
//! third of each frame's, the rest last frame's reprojected by depth, so a
//! far flame a jittered pixel or two wide glows steadily instead of
//! pulsing; history resets drop it.

use crate::gbuffer::{self, BLOOM_FORMAT, BLOOM_LEVELS, GBuffer};
use crate::passes::exposure::{EXPOSURE_STATE_BYTES, ExposurePass, ExposureUniform};
use crate::passes::spray::SprayPass;
use crate::passes::{build_compute_entry, texture_bind_group};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the bright-pass.
pub const SHADER: &str = "bloom.wgsl";
/// Shader file of the blur.
pub const BLUR_SHADER: &str = "bloom_blur.wgsl";

/// The total weight of the chain's levels for `spread` (each level
/// weighs `spread` times the one below it): what the glow is divided by
/// so its energy is the bright-pass's.
pub fn chain_weight(spread: f32) -> f32 {
    let s = spread.clamp(0.0, 4.0);
    (0..BLOOM_LEVELS as i32)
        .map(|k| s.powi(k))
        .sum::<f32>()
        .max(1.0)
}

/// The bloom pass.
#[derive(Debug)]
pub struct BloomPass {
    prefilter: wgpu::ComputePipeline,
    down: wgpu::ComputePipeline,
    up: wgpu::ComputePipeline,
    prefilter_layout: wgpu::BindGroupLayout,
    blur_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    exposure: [wgpu::Buffer; 2],
    /// The spray pass's index and colour buffers (bindings 14 and 15):
    /// flames and spray points glow too.
    spray: [wgpu::Buffer; 2],
    /// Per frame parity: reads `bloom_history[p]`, writes the other.
    prefilter_groups: [wgpu::BindGroup; 2],
    /// Level k to k + 1, for k in 0..BLOOM_LEVELS - 1.
    down_groups: Vec<wgpu::BindGroup>,
    /// The sum of level k from k + 1, for k from BLOOM_LEVELS - 2 down to 0.
    up_groups: Vec<wgpu::BindGroup>,
}

impl BloomPass {
    fn create_prefilter_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        let buffer = |binding, ty, size| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: c,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let entries = [
            gbuffer::shade_entries(c).as_slice(),
            &[
                gbuffer::scene_entry(c),
                buffer(
                    11,
                    wgpu::BufferBindingType::Uniform,
                    size_of::<ExposureUniform>() as u64,
                ),
                buffer(
                    12,
                    wgpu::BufferBindingType::Storage { read_only: true },
                    EXPOSURE_STATE_BYTES,
                ),
                buffer(14, wgpu::BufferBindingType::Storage { read_only: true }, 4),
                buffer(15, wgpu::BufferBindingType::Storage { read_only: true }, 16),
                gbuffer::storage_write_entry(30, BLOOM_FORMAT),
                gbuffer::filtered_entry(31, c),
                gbuffer::storage_write_entry(32, BLOOM_FORMAT),
            ],
        ]
        .concat();
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom prefilter"),
            entries: &entries,
        })
    }

    fn create_blur_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom blur"),
            entries: &[
                gbuffer::filtered_entry(0, c),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: c,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                gbuffer::load_entry(2, c, BLOOM_FORMAT),
                gbuffer::storage_write_entry(3, BLOOM_FORMAT),
            ],
        })
    }

    #[allow(clippy::type_complexity)] // reason: the three entry points
    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        [prefilter, blur]: [&wgpu::BindGroupLayout; 2],
    ) -> Result<[wgpu::ComputePipeline; 3], ShaderError> {
        let blur_layouts = [Some(world), Some(frame), Some(blur)];
        Ok([
            build_compute_entry(
                device,
                loader,
                SHADER,
                "bloom_prefilter",
                &[Some(world), Some(frame), Some(prefilter), Some(sky)],
                &[],
            )?,
            build_compute_entry(
                device,
                loader,
                BLUR_SHADER,
                "bloom_down",
                &blur_layouts,
                &[],
            )?,
            build_compute_entry(device, loader, BLUR_SHADER, "bloom_up", &blur_layouts, &[])?,
        ])
    }

    fn create_groups(&mut self, device: &wgpu::Device, g: &GBuffer) {
        let mut entries = g.shade_bindings().to_vec();
        entries.extend([
            g.scene_binding(),
            wgpu::BindGroupEntry {
                binding: 11,
                resource: self.exposure[0].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: self.exposure[1].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 14,
                resource: self.spray[0].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 15,
                resource: self.spray[1].as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 30,
                resource: wgpu::BindingResource::TextureView(&g.bloom_down[0].view),
            },
        ]);
        self.prefilter_groups = std::array::from_fn(|p| {
            let mut entries = entries.clone();
            entries.extend([
                wgpu::BindGroupEntry {
                    binding: 31,
                    resource: wgpu::BindingResource::TextureView(&g.bloom_history[p].view),
                },
                wgpu::BindGroupEntry {
                    binding: 32,
                    resource: wgpu::BindingResource::TextureView(&g.bloom_history[1 - p].view),
                },
            ]);
            texture_bind_group(
                device,
                "bloom prefilter",
                &self.prefilter_layout,
                0,
                &[],
                &entries,
            )
        });
        let blur = |label: &str, src: &wgpu::TextureView, level: &wgpu::TextureView, dst| {
            texture_bind_group(
                device,
                label,
                &self.blur_layout,
                0,
                &[],
                &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(src),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(level),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(dst),
                    },
                ],
            )
        };
        let last = BLOOM_LEVELS - 1;
        // `bloom_down` does not read binding 2: the unused top sum.
        self.down_groups = (0..last)
            .map(|k| {
                blur(
                    "bloom down",
                    &g.bloom_down[k].view,
                    &g.bloom_up[last].view,
                    &g.bloom_down[k + 1].view,
                )
            })
            .collect();
        self.up_groups = (0..last)
            .rev()
            .map(|k| {
                let below = if k + 1 == last {
                    &g.bloom_down[last].view
                } else {
                    &g.bloom_up[k + 1].view
                };
                blur(
                    "bloom up",
                    below,
                    &g.bloom_down[k].view,
                    &g.bloom_up[k].view,
                )
            })
            .collect();
    }

    /// Build the pipelines and bind the G-buffer, `exposure`'s buffers and
    /// `spray`'s points.
    #[allow(clippy::too_many_arguments)] // reason: the shared layouts plus the G-buffer, exposure and spray
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &wgpu::BindGroupLayout,
        frame: &wgpu::BindGroupLayout,
        sky: &wgpu::BindGroupLayout,
        g: &GBuffer,
        exposure: &ExposurePass,
        spray: &SprayPass,
    ) -> Result<Self, ShaderError> {
        let prefilter_layout = Self::create_prefilter_layout(device);
        let blur_layout = Self::create_blur_layout(device);
        let [prefilter, down, up] = Self::build(
            device,
            loader,
            world,
            frame,
            sky,
            [&prefilter_layout, &blur_layout],
        )?;
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bloom"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let empty = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bloom placeholder"),
            layout: &device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("bloom placeholder"),
                entries: &[],
            }),
            entries: &[],
        });
        let mut pass = Self {
            prefilter,
            down,
            up,
            prefilter_layout,
            blur_layout,
            sampler,
            exposure: [exposure.uniform().clone(), exposure.state().clone()],
            spray: [spray.index.clone(), spray.color.clone()],
            prefilter_groups: [empty.clone(), empty],
            down_groups: Vec::new(),
            up_groups: Vec::new(),
        };
        pass.create_groups(device, g);
        Ok(pass)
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
        [self.prefilter, self.down, self.up] = Self::build(
            device,
            loader,
            world,
            frame,
            sky,
            [&self.prefilter_layout, &self.blur_layout],
        )?;
        Ok(())
    }

    /// Rebind after the G-buffer (and with it the spray's buffers) was
    /// recreated.
    pub fn resize(&mut self, device: &wgpu::Device, g: &GBuffer, spray: &SprayPass) {
        self.spray = [spray.index.clone(), spray.color.clone()];
        self.create_groups(device, g);
    }

    /// Record the bright-pass, the downsampling and the upsampling of a
    /// `size` internal image in one timed compute pass (`parity`: the
    /// frame's, which history the bright-pass reads).
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: &wgpu::BindGroup,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        size: glam::UVec2,
        parity: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("bloom"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world, &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(3, sky, &[]);
        let groups = |s: glam::UVec2| (s.x.div_ceil(8), s.y.div_ceil(8));
        pass.set_pipeline(&self.prefilter);
        pass.set_bind_group(2, &self.prefilter_groups[parity & 1], &[]);
        // 16x16 pixels (4x4 texels of level 0) a workgroup.
        let l0 = gbuffer::bloom_size(size, 0);
        pass.dispatch_workgroups(l0.x.div_ceil(4), l0.y.div_ceil(4), 1);
        pass.set_pipeline(&self.down);
        for (k, group) in self.down_groups.iter().enumerate() {
            pass.set_bind_group(2, group, &[]);
            let (x, y) = groups(gbuffer::bloom_size(size, k as u32 + 1));
            pass.dispatch_workgroups(x, y, 1);
        }
        pass.set_pipeline(&self.up);
        let last = BLOOM_LEVELS - 1;
        for (i, group) in self.up_groups.iter().enumerate() {
            let k = last - 1 - i;
            pass.set_bind_group(2, group, &[]);
            let (x, y) = groups(gbuffer::bloom_size(size, k as u32));
            pass.dispatch_workgroups(x, y, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chain_weight_sums_the_levels() {
        assert_eq!(chain_weight(1.0), BLOOM_LEVELS as f32);
        assert_eq!(chain_weight(0.0), 1.0);
        assert!((chain_weight(0.5) - 1.96875).abs() < 1e-6);
    }
}
