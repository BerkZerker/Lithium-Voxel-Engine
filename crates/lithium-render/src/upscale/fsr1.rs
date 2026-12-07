//! AMD FidelityFX Super Resolution 1 (`fsr1.wgsl`; ported from
//! the MIT-licensed FidelityFX SDK, `docs/systems/upscaling.md` §3):
//! EASU, an edge-adaptive Lanczos-like upsample of the engine TAA's
//! anti-aliased internal image to the output size, then RCAS sharpening.
//! Spatial: it adds no detail the internal image lacks, but runs on any
//! GPU at a fraction of a temporal upscaler's cost.

use bytemuck::{Pod, Zeroable};
use glam::UVec2;

use super::{UpscaleBackend, UpscaleContext};
use crate::gbuffer::{self, Target};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file.
pub const SHADER: &str = "fsr1.wgsl";

/// The FSR 1 uniform. WGSL twin: `Fsr1Uniform` in `fsr1.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Fsr1Uniform {
    /// `ffxFsrPopulateEasuConstants` con0..con3, as floats.
    pub con: [[f32; 4]; 4],
    /// x: RCAS sharpness (`FsrRcasCon`'s con.x).
    pub rcas: [f32; 4],
    /// Output size, input size.
    pub sizes: [u32; 4],
}

const _: () = assert!(size_of::<Fsr1Uniform>() == 96);

impl Fsr1Uniform {
    /// EASU from an `input` image to an `output` image, RCAS at
    /// `sharpness` (0..=1, as FSR 3.1's `sharpness`).
    pub fn new(input: UVec2, output: UVec2, sharpness: f32) -> Self {
        let (iw, ih) = (input.x as f32, input.y as f32);
        let (ow, oh) = (output.x as f32, output.y as f32);
        Self {
            con: [
                [iw / ow, ih / oh, 0.5 * iw / ow - 0.5, 0.5 * ih / oh - 0.5],
                [1.0 / iw, 1.0 / ih, 1.0 / iw, -1.0 / ih],
                [-1.0 / iw, 2.0 / ih, 1.0 / iw, 2.0 / ih],
                [0.0, 4.0 / ih, 0.0, 0.0],
            ],
            rcas: [rcas_sharpness(sharpness), 0.0, 0.0, 0.0],
            sizes: [output.x, output.y, input.x, input.y],
        }
    }
}

/// `FsrRcasCon`'s con.x for a sharpness of `s` (0..=1): FSR 3.1 maps it
/// to `2 - 2 s` stops below the sharpest, `exp2(-stops)`.
pub fn rcas_sharpness(s: f32) -> f32 {
    let stops = 2.0 - 2.0 * s.clamp(0.0, 1.0);
    (-stops).exp2()
}

/// Cached bind groups per (input, output) texture pair: the TAA history
/// slots alternate, so a handful cover every frame.
type GroupCache = Vec<(wgpu::Texture, wgpu::Texture, wgpu::BindGroup)>;

/// The FSR 1 backend.
#[derive(Debug)]
pub struct Fsr1 {
    easu: wgpu::ComputePipeline,
    rcas: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    last_uniform: Option<Fsr1Uniform>,
    /// EASU's output-size result (gamma 2), RCAS's input.
    scaled: Option<Target>,
    groups: GroupCache,
}

impl Fsr1 {
    fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("fsr1"),
            entries: &[
                gbuffer::filtered_entry(0, c),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: c,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                gbuffer::storage_write_entry(2, gbuffer::TAA_FORMAT),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: c,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<Fsr1Uniform>() as u64),
                    },
                    count: None,
                },
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<[wgpu::ComputePipeline; 2], ShaderError> {
        let b = |entry| {
            crate::passes::build_compute_entry(device, loader, SHADER, entry, &[Some(layout)], &[])
        };
        Ok([b("easu")?, b("rcas")?])
    }

    /// Build the pipelines.
    pub fn new(device: &wgpu::Device, loader: &ShaderLoader) -> Result<Self, ShaderError> {
        let layout = Self::layout(device);
        let [easu, rcas] = Self::build(device, loader, &layout)?;
        Ok(Self {
            easu,
            rcas,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("fsr1"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fsr1.uniform"),
                size: size_of::<Fsr1Uniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            layout,
            last_uniform: None,
            scaled: None,
            groups: Vec::new(),
        })
    }

    /// The bind group reading `input` and writing `output`.
    fn group(&mut self, device: &wgpu::Device, input: &Target, output: &Target) -> usize {
        if let Some(i) = self
            .groups
            .iter()
            .position(|(a, b, _)| *a == input.texture && *b == output.texture)
        {
            return i;
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fsr1"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&input.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&output.view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.uniform.as_entire_binding(),
                },
            ],
        });
        self.groups
            .push((input.texture.clone(), output.texture.clone(), group));
        self.groups.len() - 1
    }
}

impl UpscaleBackend for Fsr1 {
    fn label(&self) -> &str {
        "FSR 1"
    }

    fn release(&mut self, _device: &wgpu::Device) {
        self.scaled = None;
        self.groups.clear();
    }

    fn rebuild(&mut self, device: &wgpu::Device, loader: &ShaderLoader) -> Result<(), ShaderError> {
        [self.easu, self.rcas] = Self::build(device, loader, &self.layout)?;
        Ok(())
    }

    fn record(&mut self, cx: &mut UpscaleContext<'_>) {
        let f = cx.frame;
        let u = Fsr1Uniform::new(f.internal, f.output, f.sharpness);
        if self.last_uniform != Some(u) {
            cx.queue
                .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&u));
            self.last_uniform = Some(u);
        }
        if self.scaled.as_ref().is_none_or(|t| {
            let s = t.texture.size();
            UVec2::new(s.width, s.height) != f.output
        }) {
            self.groups.clear();
            self.scaled = Some(Target::new(
                cx.device,
                "fsr1.easu",
                f.output,
                gbuffer::TAA_FORMAT,
            ));
        }
        let Some(scaled) = self.scaled.take() else {
            return;
        };
        if self.groups.len() > 8 {
            self.groups.clear();
        }
        let g0 = self.group(cx.device, cx.color, &scaled);
        let g1 = self.group(cx.device, &scaled, cx.output);
        let mut pass = cx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fsr1"),
            timestamp_writes: None,
        });
        let (x, y) = crate::passes::dispatch_size(f.output);
        pass.set_pipeline(&self.easu);
        pass.set_bind_group(0, &self.groups[g0].2, &[]);
        pass.dispatch_workgroups(x, y, 1);
        pass.set_pipeline(&self.rcas);
        pass.set_bind_group(0, &self.groups[g1].2, &[]);
        pass.dispatch_workgroups(x, y, 1);
        drop(pass);
        self.scaled = Some(scaled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easu_constants_match_amd() {
        let u = Fsr1Uniform::new(UVec2::new(960, 540), UVec2::new(1920, 1080), 1.0);
        assert_eq!(u.con[0], [0.5, 0.5, -0.25, -0.25]);
        assert_eq!(u.con[3][1], 4.0 / 540.0);
        assert_eq!(u.rcas[0], 1.0);
        assert_eq!(rcas_sharpness(0.0), 0.25);
    }
}
