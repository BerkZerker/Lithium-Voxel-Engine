//! [`Upscaling`]: the renderer's upscaler stage for every upscaler but the
//! engine's TAA (which `renderer/frame.rs` records as it always did): the
//! inputs pass, the spatial upscalers' internal TAA, and the backends,
//! created the first time they are selected.

use glam::UVec2;

use super::inputs::{UpscaleInputsPass, UpscaleUniform};
use super::{Availability, UpscaleBackend, UpscaleContext, UpscaleFrame, Upscaler};
use crate::context::GpuContext;
use crate::gbuffer::{self, GBuffer, Target};
use crate::passes::taa::TaaPass;
use crate::shader::{ShaderError, ShaderLoader};

/// Index of a built-in backend in [`Upscaling`]'s table (TAAU has none).
fn slot(u: Upscaler) -> Option<usize> {
    match u {
        Upscaler::Fsr1 => Some(0),
        Upscaler::Fsr3 => Some(1),
        Upscaler::Dlss => Some(2),
        Upscaler::DlssRr => Some(3),
        Upscaler::MetalFx => Some(4),
        Upscaler::Taau | Upscaler::Custom(_) => None,
    }
}

/// What [`Upscaling::record`] needs of the frame besides the encoder.
pub struct StageFrame<'a> {
    /// The upscaler selected (not TAAU).
    pub upscaler: Upscaler,
    /// The G-buffer (its TAA history of this parity is the output).
    pub gbuffer: &'a GBuffer,
    /// The world, frame and sky bind groups.
    pub groups: [&'a wgpu::BindGroup; 3],
    /// The engine's TAA (a spatial upscaler's anti-aliasing).
    pub taa: &'a TaaPass,
    /// The inputs pass's uniform.
    pub uniform: UpscaleUniform,
    /// The frame's parameters.
    pub frame: UpscaleFrame,
    /// Frame parity (the TAA history slot written this frame).
    pub parity: usize,
}

/// The upscaler stage.
pub struct Upscaling {
    inputs: UpscaleInputsPass,
    /// FSR 1 and its kin: the engine TAA's internal-size history pair and
    /// its bind groups.
    internal_taa: Option<(UVec2, [Target; 2], [wgpu::BindGroup; 2])>,
    builtin: [Option<Box<dyn UpscaleBackend>>; 5],
    /// Why a built-in backend could not be created (kept so the warning
    /// is logged once).
    failed: [Option<String>; 5],
    custom: Vec<Box<dyn UpscaleBackend>>,
    /// The upscaler of the last frame ([`Upscaling::select`]).
    last: Option<Upscaler>,
    /// The upscaler changed since the stage last recorded: reset its
    /// history.
    switched: bool,
    /// The last frame's resources did not fit in GPU memory
    /// ([`Upscaling::out_of_memory`]).
    memory_failed: bool,
    /// Command buffers a backend finished ahead of the frame's encoder
    /// ([`UpscaleContext::record_raw`]); empty but for raw backends.
    finished: Vec<wgpu::CommandBuffer>,
}

impl std::fmt::Debug for Upscaling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Upscaling")
            .field("last", &self.last)
            .finish_non_exhaustive()
    }
}

impl Upscaling {
    /// The stage over the world, frame and sky layouts; no backend is
    /// created yet.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: [&wgpu::BindGroupLayout; 3],
        exposure: &crate::passes::exposure::ExposurePass,
    ) -> Result<Self, ShaderError> {
        let [w, f, s] = layouts;
        Ok(Self {
            inputs: UpscaleInputsPass::new(device, loader, w, f, s, exposure)?,
            internal_taa: None,
            builtin: Default::default(),
            failed: Default::default(),
            custom: Vec::new(),
            last: None,
            switched: false,
            memory_failed: false,
            finished: Vec::new(),
        })
    }

    /// Add a game's backend; it is [`Upscaler::Custom`] of the returned
    /// index.
    pub fn register(&mut self, backend: Box<dyn UpscaleBackend>) -> u8 {
        self.custom.push(backend);
        (self.custom.len() - 1) as u8
    }

    /// Whether `u` can run here (creating its backend if needed).
    pub fn availability(
        &mut self,
        ctx: &GpuContext,
        loader: &ShaderLoader,
        u: Upscaler,
    ) -> Availability {
        if let Err(e) = u.compiled() {
            return Availability::Unavailable(e.to_owned());
        }
        if let Upscaler::Custom(i) = u {
            return match self.custom.get(i as usize) {
                Some(b) => b.availability(),
                None => Availability::Unavailable(format!("no custom upscaler {i}")),
            };
        }
        let Some(k) = slot(u) else {
            return Availability::Ready;
        };
        if self.builtin[k].is_none() && self.failed[k].is_none() {
            match create(ctx, loader, u) {
                Ok(b) => self.builtin[k] = Some(b),
                Err(e) => {
                    log::warn!("upscaler {}: {e}; the engine's TAA runs instead", u.label());
                    super::note_unavailable(u, &e);
                    self.failed[k] = Some(e);
                }
            }
        }
        match (&self.builtin[k], &self.failed[k]) {
            (Some(b), _) => b.availability(),
            (None, Some(e)) => Availability::Unavailable(e.clone()),
            (None, None) => Availability::Unavailable("not created".to_owned()),
        }
    }

    /// The command buffers to submit ahead of the frame's encoder, in
    /// order (a raw backend's split of the frame; none otherwise).
    pub fn take_finished(&mut self) -> std::vec::Drain<'_, wgpu::CommandBuffer> {
        self.finished.drain(..)
    }

    /// The availability of every built-in upscaler, for the panel
    /// ([`super::unavailable_reason`]); creates the backends that can be.
    pub fn survey(&mut self, ctx: &GpuContext, loader: &ShaderLoader) -> [Availability; 6] {
        Upscaler::BUILTIN.map(|u| self.availability(ctx, loader, u))
    }

    /// Whether the last frame's upscaler resources did not fit in GPU
    /// memory (they were freed, and are tried again while it is selected
    /// at this size).
    pub fn out_of_memory(&self) -> bool {
        self.memory_failed
    }

    /// The G-buffer is being recreated: free everything made for the old
    /// one (the backends' resources too, so the old and new sizes are not
    /// held at once).
    pub fn resize(&mut self, device: &wgpu::Device) {
        self.inputs.resize();
        self.internal_taa = None;
        for b in self.builtin.iter_mut().flatten().chain(&mut self.custom) {
            b.release(device);
        }
    }

    /// The frame's upscaler is `u` (TAAU included): a switch frees what the
    /// previous one holds and resets the new one's history.
    pub fn select(&mut self, device: &wgpu::Device, u: Upscaler) {
        if self.last == Some(u) {
            return;
        }
        if let Some(b) = self.last.and_then(|prev| self.backend(prev)) {
            b.release(device);
        }
        if u == Upscaler::Taau {
            self.inputs.resize();
            self.internal_taa = None;
        }
        self.last = Some(u);
        self.switched = true;
    }

    fn backend(&mut self, u: Upscaler) -> Option<&mut Box<dyn UpscaleBackend>> {
        match u {
            Upscaler::Custom(i) => self.custom.get_mut(i as usize),
            u => slot(u).and_then(|k| self.builtin[k].as_mut()),
        }
    }

    /// Rebuild every pipeline (hot reload); returns the first error.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: [&wgpu::BindGroupLayout; 3],
    ) -> Result<(), ShaderError> {
        let [w, f, s] = layouts;
        let mut result = self.inputs.rebuild(device, loader, w, f, s);
        for b in self.builtin.iter_mut().flatten() {
            if let Err(e) = b.rebuild(device, loader) {
                result = Err(e);
            }
        }
        result
    }

    /// Record the stage for `f.upscaler`, which must be available
    /// ([`Upscaling::availability`]); `begin` and `end` bracket it for
    /// the GPU timer.
    pub fn record(
        &mut self,
        ctx: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        f: StageFrame<'_>,
        begin: Option<wgpu::ComputePassTimestampWrites<'_>>,
        end: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let device = &ctx.device;
        let mut frame = f.frame;
        self.select(device, f.upscaler);
        if std::mem::take(&mut self.switched) {
            frame.reset = true;
        }
        // The stage makes its resources lazily, here: one that runs out of
        // memory is freed, and the app goes back to the last settings that
        // fitted ([`Upscaling::out_of_memory`]).
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("upscale begin"),
            timestamp_writes: begin,
        }));
        let g = f.gbuffer;
        let [world, frame_group, sky] = f.groups;
        let color = if f.upscaler.spatial() {
            if self
                .internal_taa
                .as_ref()
                .is_none_or(|(s, _, _)| *s != g.size)
            {
                let history = [0, 1].map(|i| {
                    Target::new(
                        device,
                        &format!("upscale.taa[{i}]"),
                        g.size,
                        gbuffer::TAA_FORMAT,
                    )
                });
                let groups = f.taa.internal_groups(device, g, &history);
                self.internal_taa = Some((g.size, history, groups));
            }
            self.inputs.ensure(device, g);
            self.internal_taa.as_ref().map(|(_, history, groups)| {
                f.taa
                    .record_internal(encoder, world, frame_group, sky, g.size, groups, f.parity);
                &history[f.parity & 1]
            })
        } else {
            self.inputs.record(
                device,
                &ctx.queue,
                encoder,
                g,
                f.groups,
                &f.uniform,
                f.upscaler == Upscaler::DlssRr,
                None,
            );
            None
        };
        let backend = match f.upscaler {
            Upscaler::Custom(i) => self.custom.get_mut(i as usize),
            u => slot(u).and_then(|k| self.builtin[k].as_mut()),
        };
        if let (Some(b), Some(inputs)) = (backend, self.inputs.inputs()) {
            let mut cx = UpscaleContext {
                device,
                queue: &ctx.queue,
                encoder,
                color: color.unwrap_or(&inputs.color),
                inputs,
                output: &g.taa_history[f.parity & 1],
                frame,
                finished: &mut self.finished,
            };
            b.record(&mut cx);
        }
        drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("upscale end"),
            timestamp_writes: end,
        }));
        let failed = pollster::block_on(memory.pop());
        if let Some(e) = &failed {
            if !self.memory_failed {
                log::error!(
                    "upscaler {}: {e}; its targets do not fit in GPU memory",
                    f.upscaler.label()
                );
            }
            self.resize(device);
            self.switched = true;
        }
        self.memory_failed = failed.is_some();
    }
}

/// Create built-in backend `u`.
fn create(
    ctx: &GpuContext,
    loader: &ShaderLoader,
    u: Upscaler,
) -> Result<Box<dyn UpscaleBackend>, String> {
    let device = &ctx.device;
    match u {
        Upscaler::Fsr1 => super::fsr1::Fsr1::new(device, loader)
            .map(|b| Box::new(b) as Box<dyn UpscaleBackend>)
            .map_err(|e| e.to_string()),
        Upscaler::Fsr3 => super::fsr3::Fsr3::new(device, loader)
            .map(|b| Box::new(b) as Box<dyn UpscaleBackend>)
            .map_err(|e| e.to_string()),
        #[cfg(feature = "dlss")]
        Upscaler::Dlss | Upscaler::DlssRr => super::dlss::Dlss::new(ctx, u == Upscaler::DlssRr)
            .map(|b| Box::new(b) as Box<dyn UpscaleBackend>),
        #[cfg(all(target_os = "macos", feature = "metalfx"))]
        Upscaler::MetalFx => super::metalfx::MetalFx::new(ctx, loader)
            .map(|b| Box::new(b) as Box<dyn UpscaleBackend>),
        _ => Err(u.compiled().err().unwrap_or("not built in").to_owned()),
    }
}
