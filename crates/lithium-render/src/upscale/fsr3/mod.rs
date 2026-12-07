//! AMD FidelityFX Super Resolution 3.1's temporal upscaler, ported to
//! WGSL from the MIT-licensed FidelityFX SDK (`fsr3_*.wgsl`;
//! `docs/systems/upscaling.md` §3). The pass chain of FSR 3.1:
//! prepare inputs (dilation, reconstructed previous depth, luma), the
//! luma pyramid (here only its farthest-depth mip), the shading-change
//! pyramid and pass, prepare reactivity (disocclusion, reactive masks,
//! accumulation, new locks), luma instability, accumulate (reproject,
//! lock, upsample, rectify, blend) and RCAS. The CPU side follows
//! `ffx_fsr3upscaler.cpp`'s `fsr3upscalerDispatch`.

mod bindings;
mod resources;

use bytemuck::{Pod, Zeroable};
use glam::UVec2;

use self::bindings::{Res, Slot};
use self::resources::Resources;
use super::{UpscaleBackend, UpscaleContext, UpscaleFrame};
use crate::gbuffer::Target;
use crate::shader::{ShaderError, ShaderLoader};

/// The constants every FSR 3.1 pass reads (`cbFSR3Upscaler`). WGSL twin:
/// `Fsr3Constants` in `fsr3_common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct Fsr3Constants {
    /// Render size.
    pub render_size: [i32; 2],
    /// Last frame's render size.
    pub prev_render_size: [i32; 2],
    /// Output size.
    pub upscale_size: [i32; 2],
    /// Last frame's output size.
    pub prev_upscale_size: [i32; 2],
    /// Device depth to view depth: `view = [1] / (device - [0])`; [2],
    /// [3] the inverse projection scales.
    pub device_to_view: [f32; 4],
    /// This frame's jitter, render pixels.
    pub jitter: [f32; 2],
    /// Last frame's jitter.
    pub prev_jitter: [f32; 2],
    /// Render size over output size.
    pub downscale: [f32; 2],
    /// tan of half the horizontal field of view.
    pub tan_half_fov: f32,
    /// Jitter sequence length (moves towards the target one step a frame).
    pub jitter_phases: f32,
    /// Seconds since the previous frame, clamped to 0..=1.
    pub delta_time: f32,
    /// This frame's pre-exposure over the last's (1: the engine's colour
    /// arrives exposed).
    pub delta_pre_exposure: f32,
    /// Metres per view-space unit.
    pub view_to_meters: f32,
    /// Frames since the last reset.
    pub frame_index: f32,
    /// FSR 3.1's velocity factor (default 1).
    pub velocity_factor: f32,
    /// Reactive mask scale (default 1).
    pub reactiveness_scale: f32,
    /// Shading change scale (default 1).
    pub shading_change_scale: f32,
    /// Accumulation added per frame (default 1/3).
    pub accumulation_per_frame: f32,
    /// Accumulation a disocclusion drops to (default -1/3).
    pub min_disocclusion_accumulation: f32,
    /// RCAS sharpness (`FsrRcasCon`'s con.x).
    pub rcas_sharp: f32,
    /// Padding.
    pub pad: [f32; 2],
}

const _: () = assert!(size_of::<Fsr3Constants>() == 128);

/// FSR 3.1's defaults of its tunables (`fsr3upscalerCreate`).
const VELOCITY_FACTOR: f32 = 1.0;
const ACCUMULATION_PER_FRAME: f32 = 1.0 / 3.0;
const MIN_DISOCCLUSION_ACCUMULATION: f32 = -1.0 / 3.0;

impl Fsr3Constants {
    /// This frame's constants after `prev` (the last frame's, `None` on
    /// the first).
    pub fn new(f: &UpscaleFrame, prev: Option<&Fsr3Constants>) -> Self {
        let render = f.internal.as_ivec2().to_array();
        let output = f.output.as_ivec2().to_array();
        let reset = f.reset || prev.is_none();
        let aspect = f.internal.x as f32 / f.internal.y.max(1) as f32;
        let fov_x = 2.0 * ((f.fov_y * 0.5).tan() * aspect).atan();
        let cot = 1.0 / (f.fov_y * 0.5).tan();
        // Reverse-Z, infinite: setupDeviceDepthToViewSpaceDepthParams
        // with c = FLT_EPSILON and e = near.
        let device_to_view = [-f32::EPSILON, f.near, aspect / cot, 1.0 / cot];
        let target = f.jitter_phases as f32;
        let phases = match prev {
            Some(p) if !reset && p.jitter_phases > 0.0 => {
                p.jitter_phases + (target - p.jitter_phases).clamp(-1.0, 1.0)
            }
            _ => target,
        };
        Self {
            render_size: render,
            prev_render_size: prev.map_or(render, |p| p.render_size),
            upscale_size: output,
            prev_upscale_size: prev.map_or(output, |p| p.upscale_size),
            device_to_view,
            jitter: f.jitter.to_array(),
            prev_jitter: f.prev_jitter.to_array(),
            downscale: (f.internal.as_vec2() / f.output.as_vec2()).to_array(),
            tan_half_fov: (fov_x * 0.5).tan(),
            jitter_phases: phases,
            delta_time: f.delta_time.clamp(0.0, 1.0),
            delta_pre_exposure: 1.0,
            view_to_meters: 1.0,
            frame_index: match prev {
                Some(p) if !reset => p.frame_index + 1.0,
                _ => 0.0,
            },
            velocity_factor: VELOCITY_FACTOR,
            reactiveness_scale: 1.0,
            shading_change_scale: 1.0,
            accumulation_per_frame: ACCUMULATION_PER_FRAME,
            min_disocclusion_accumulation: MIN_DISOCCLUSION_ACCUMULATION,
            rcas_sharp: super::fsr1::rcas_sharpness(f.sharpness),
            pad: [0.0; 2],
        }
    }
}

/// The pipelines' entry points: (shader, entry, slots).
/// One pass: shader file, entry point, bindings.
type Pass = (&'static str, &'static str, &'static [(u32, Slot)]);

const PASSES: [Pass; 9] = [
    (
        "fsr3_prepare_inputs.wgsl",
        "prepare_inputs",
        bindings::PREPARE_INPUTS,
    ),
    ("fsr3_farthest.wgsl", "farthest_mip1", bindings::FARTHEST),
    ("fsr3_shading_pyramid.wgsl", "scp_mip0", bindings::SCP_MIP0),
    ("fsr3_shading_pyramid.wgsl", "scp_down", bindings::SCP_DOWN),
    (
        "fsr3_shading_change.wgsl",
        "shading_change",
        bindings::SHADING_CHANGE,
    ),
    (
        "fsr3_reactivity.wgsl",
        "prepare_reactivity",
        bindings::REACTIVITY,
    ),
    (
        "fsr3_instability.wgsl",
        "luma_instability",
        bindings::INSTABILITY,
    ),
    (
        "fsr3_accumulate.wgsl",
        "accumulate_main",
        bindings::ACCUMULATE,
    ),
    ("fsr3_rcas.wgsl", "rcas", bindings::RCAS),
];

/// Indices into [`PASSES`].
const PREPARE: usize = 0;
const FARTHEST: usize = 1;
const SCP_MIP0: usize = 2;
const SCP_DOWN: usize = 3;
const SHADING: usize = 4;
const REACTIVITY: usize = 5;
const INSTABILITY: usize = 6;
const ACCUMULATE: usize = 7;
const RCAS: usize = 8;

/// Every pass's bind groups for one set of resources and inputs.
struct Groups {
    /// The input colour texture they were made for.
    input: wgpu::Texture,
    /// Per parity: prepare inputs, shading pyramid mip 0, reactivity,
    /// instability, accumulate.
    by_parity: [[wgpu::BindGroup; 5]; 2],
    farthest: wgpu::BindGroup,
    /// Per mip from 1.
    scp_down: Vec<wgpu::BindGroup>,
    shading: wgpu::BindGroup,
    /// RCAS per (output texture, parity).
    rcas: Vec<(wgpu::Texture, usize, wgpu::BindGroup)>,
}

/// The FSR 3.1 backend.
pub struct Fsr3 {
    pipelines: Vec<wgpu::ComputePipeline>,
    layouts: Vec<wgpu::BindGroupLayout>,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    constants: Option<Fsr3Constants>,
    resources: Option<Resources>,
    groups: Option<Groups>,
    /// Frame parity of the backend's own pairs.
    parity: usize,
}

impl std::fmt::Debug for Fsr3 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fsr3")
            .field("constants", &self.constants)
            .finish_non_exhaustive()
    }
}

impl Fsr3 {
    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: &[wgpu::BindGroupLayout],
    ) -> Result<Vec<wgpu::ComputePipeline>, ShaderError> {
        PASSES
            .iter()
            .zip(layouts)
            .map(|((file, entry, _), l)| {
                crate::passes::build_compute_entry(device, loader, file, entry, &[Some(l)], &[])
            })
            .collect()
    }

    /// Build the pipelines; the resources follow on the first frame.
    pub fn new(device: &wgpu::Device, loader: &ShaderLoader) -> Result<Self, ShaderError> {
        let layouts: Vec<_> = PASSES
            .iter()
            .map(|(_, entry, slots)| bindings::layout(device, entry, slots))
            .collect();
        let pipelines = Self::build(device, loader, &layouts)?;
        Ok(Self {
            pipelines,
            layouts,
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("fsr3.linear_clamp"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                ..Default::default()
            }),
            uniform: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fsr3.constants"),
                size: size_of::<Fsr3Constants>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            constants: None,
            resources: None,
            groups: None,
            parity: 0,
        })
    }

    /// Bind groups over `r` and the inputs of `cx`.
    fn make_groups(&self, device: &wgpu::Device, r: &Resources, cx: &UpscaleContext<'_>) -> Groups {
        let i = cx.inputs;
        let u = || Res::Buffer(&self.uniform);
        let s = || Res::Sampler(&self.sampler);
        fn v(t: &Target) -> Res<'_> {
            Res::View(&t.view)
        }
        let l = &self.layouts;
        let by_parity = [0usize, 1].map(|q| {
            let o = 1 - q;
            [
                bindings::group(
                    device,
                    "fsr3.prepare_inputs",
                    &l[PREPARE],
                    &[
                        (0, u()),
                        (1, v(&i.depth)),
                        (2, v(&i.motion)),
                        (3, v(cx.color)),
                        (4, v(&r.dilated_motion)),
                        (5, v(&r.dilated_depth)),
                        (6, Res::Buffer(&r.recon_depth)),
                        (7, v(&r.farthest)),
                        (8, v(&r.luma[q])),
                    ],
                ),
                bindings::group(
                    device,
                    "fsr3.scp_mip0",
                    &l[SCP_MIP0],
                    &[
                        (0, u()),
                        (1, v(&r.luma[q])),
                        (2, v(&r.luma[o])),
                        (3, v(&r.dilated_motion)),
                        (4, Res::View(&r.pyramid.mips[0])),
                    ],
                ),
                bindings::group(
                    device,
                    "fsr3.reactivity",
                    &l[REACTIVITY],
                    &[
                        (0, u()),
                        (1, Res::Buffer(&r.recon_depth)),
                        (2, v(&r.dilated_motion)),
                        (3, v(&r.dilated_depth)),
                        (4, v(&i.masks)),
                        (5, s()),
                        (6, v(&r.accumulation[o])),
                        (7, v(&r.shading_change)),
                        (8, v(&r.luma[q])),
                        (9, v(&r.dilated_reactive)),
                        (10, Res::Buffer(&r.new_locks)),
                        (11, v(&r.accumulation[q])),
                    ],
                ),
                bindings::group(
                    device,
                    "fsr3.instability",
                    &l[INSTABILITY],
                    &[
                        (0, u()),
                        (1, v(&r.dilated_reactive)),
                        (2, s()),
                        (3, v(&r.dilated_motion)),
                        (4, v(&r.luma_history[o])),
                        (6, v(&r.luma[q])),
                        (7, v(&r.luma_history[q])),
                        (8, v(&r.luma_instability)),
                    ],
                ),
                bindings::group(
                    device,
                    "fsr3.accumulate",
                    &l[ACCUMULATE],
                    &[
                        (0, u()),
                        (1, v(&r.dilated_reactive)),
                        (2, s()),
                        (3, v(&r.dilated_motion)),
                        (4, v(&r.history[o])),
                        (5, v(&r.farthest_mip1)),
                        (6, v(&r.luma_instability)),
                        (7, v(cx.color)),
                        (8, v(&r.history[q])),
                        (9, Res::Buffer(&r.new_locks)),
                    ],
                ),
            ]
        });
        let scp_down = (1..r.pyramid.mips.len())
            .map(|m| {
                bindings::group(
                    device,
                    "fsr3.scp_down",
                    &l[SCP_DOWN],
                    &[
                        (0, u()),
                        (5, Res::View(&r.pyramid.mips[m - 1])),
                        (6, Res::View(&r.pyramid.mips[m])),
                    ],
                )
            })
            .collect();
        Groups {
            input: cx.color.texture.clone(),
            by_parity,
            farthest: bindings::group(
                device,
                "fsr3.farthest",
                &l[FARTHEST],
                &[(0, u()), (1, v(&r.farthest)), (2, v(&r.farthest_mip1))],
            ),
            scp_down,
            shading: bindings::group(
                device,
                "fsr3.shading_change",
                &l[SHADING],
                &[
                    (0, u()),
                    (1, Res::View(&r.pyramid.all)),
                    (2, s()),
                    (3, v(&r.shading_change)),
                ],
            ),
            rcas: Vec::new(),
        }
    }
}

impl UpscaleBackend for Fsr3 {
    fn label(&self) -> &str {
        "FSR 3.1"
    }

    fn release(&mut self, _device: &wgpu::Device) {
        self.resources = None;
        self.groups = None;
        self.constants = None;
    }

    fn rebuild(&mut self, device: &wgpu::Device, loader: &ShaderLoader) -> Result<(), ShaderError> {
        self.pipelines = Self::build(device, loader, &self.layouts)?;
        Ok(())
    }

    fn record(&mut self, cx: &mut UpscaleContext<'_>) {
        let mut f = cx.frame;
        let sized = |r: &Resources| r.render == f.internal && r.output == f.output;
        if !self.resources.as_ref().is_some_and(sized) {
            self.resources = Some(Resources::new(cx.device, f.internal, f.output));
            self.groups = None;
            f.reset = true;
        }
        let Some(r) = self.resources.as_ref() else {
            return;
        };
        if self
            .groups
            .as_ref()
            .is_none_or(|g| g.input != cx.color.texture)
        {
            self.groups = Some(self.make_groups(cx.device, r, cx));
        }
        let c = Fsr3Constants::new(
            &f,
            if f.reset {
                None
            } else {
                self.constants.as_ref()
            },
        );
        cx.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&c));
        self.constants = Some(c);
        self.parity ^= 1;
        let q = self.parity;
        let Some(g) = self.groups.as_mut() else {
            return;
        };
        // RCAS writes the engine's output of this frame's parity.
        let rcas = match g
            .rcas
            .iter()
            .position(|(t, p, _)| *t == cx.output.texture && *p == q)
        {
            Some(i) => i,
            None => {
                if g.rcas.len() >= 4 {
                    g.rcas.clear();
                }
                let group = bindings::group(
                    cx.device,
                    "fsr3.rcas",
                    &self.layouts[RCAS],
                    &[
                        (0, Res::Buffer(&self.uniform)),
                        (1, Res::View(&r.history[q].view)),
                        (2, Res::View(&cx.output.view)),
                    ],
                );
                g.rcas.push((cx.output.texture.clone(), q, group));
                g.rcas.len() - 1
            }
        };
        // Clear the reconstructed depth (inverted depth: 0 is farthest).
        cx.encoder.clear_buffer(&r.recon_depth, 0, None);
        let mut pass = cx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("fsr3"),
            timestamp_writes: None,
        });
        let groups = &g.by_parity[q];
        let p = &self.pipelines;
        let mut run = |pipeline: usize, group: &wgpu::BindGroup, size: UVec2| {
            pass.set_pipeline(&p[pipeline]);
            pass.set_bind_group(0, group, &[]);
            let (x, y) = crate::passes::dispatch_size(size);
            pass.dispatch_workgroups(x, y, 1);
        };
        run(PREPARE, &groups[0], r.render);
        run(FARTHEST, &g.farthest, r.half);
        run(SCP_MIP0, &groups[1], r.pyramid.sizes[0]);
        for (m, group) in g.scp_down.iter().enumerate() {
            run(SCP_DOWN, group, r.pyramid.sizes[m + 1]);
        }
        run(SHADING, &g.shading, r.half);
        run(REACTIVITY, &groups[2], r.render);
        run(INSTABILITY, &groups[3], r.render);
        run(ACCUMULATE, &groups[4], r.output);
        run(RCAS, &g.rcas[rcas].2, r.output);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> UpscaleFrame {
        UpscaleFrame {
            internal: UVec2::new(960, 540),
            output: UVec2::new(1920, 1080),
            jitter: glam::Vec2::new(0.25, -0.1),
            prev_jitter: glam::Vec2::ZERO,
            jitter_phases: 32,
            reset: false,
            near: 0.05,
            fov_y: 1.0,
            delta_time: 1.0 / 60.0,
            sharpness: 0.25,
            world_to_view: glam::Mat4::IDENTITY,
            view_to_clip: glam::Mat4::IDENTITY,
        }
    }

    #[test]
    fn constants_follow_the_sdk() {
        let f = frame();
        let a = Fsr3Constants::new(&f, None);
        assert_eq!(a.frame_index, 0.0);
        assert_eq!(a.downscale, [0.5, 0.5]);
        assert_eq!(a.jitter_phases, 32.0);
        // View depth of near / z is z.
        let z = 7.5;
        let d = f.near / z;
        let view = a.device_to_view[1] / (d - a.device_to_view[0]);
        assert!((view - z).abs() < 1e-3, "{view}");
        let mut g = f;
        g.jitter_phases = 18;
        let b = Fsr3Constants::new(&g, Some(&a));
        assert_eq!(b.frame_index, 1.0);
        // The phase count moves one step a frame.
        assert_eq!(b.jitter_phases, 31.0);
        g.reset = true;
        assert_eq!(Fsr3Constants::new(&g, Some(&b)).frame_index, 0.0);
    }
}
