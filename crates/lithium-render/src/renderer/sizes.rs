//! The renderer's size-dependent resources: the G-buffers and every pass's
//! targets and bind groups over them, remade when the internal, lighting or
//! output size changes (an upscaler or render scale switch, a window
//! resize). The old size's resources are freed before the new ones are
//! made, and a resize that runs out of GPU memory is retried until it fits
//! instead of leaving bind groups invalid.

use glam::UVec2;

use super::Renderer;
use crate::gbuffer::GBuffer;

impl Renderer {
    /// Make the G-buffers for internal size `internal` and lighting size
    /// `light` (the lighting passes bind the lighting G-buffer, which is
    /// the internal one at `lighting_scale` 1). False while they do not fit
    /// in GPU memory: the caller skips the frame.
    pub(super) fn ensure_sizes(&mut self, internal: UVec2, light: UVec2, checker: bool) -> bool {
        let light_now = self.light_res.size().unwrap_or(self.gbuffer.size);
        let output = self.output_size;
        let same =
            !self.sizes_failed && internal == self.gbuffer.size && output == self.gbuffer.output;
        if same && light == light_now && checker == self.light_res.checker() {
            return true;
        }
        let device = self.ctx.device.clone();
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        if !same {
            // Rebind every pass to a 1x1 G-buffer and let the GPU finish,
            // so the old size's textures are freed before the new size's
            // are made: a switch then needs the memory of one size, not
            // of both at once.
            self.gbuffer = GBuffer::new(&device, UVec2::ONE, UVec2::ONE);
            self.bind_sizes(UVec2::ONE, false);
            self.wait_idle();
        }
        if !same {
            self.gbuffer = GBuffer::new(&device, internal, output);
        }
        self.bind_sizes(light, checker);
        self.history_reset_pending = true;
        let out_of_memory = pollster::block_on(memory.pop());
        // Out of memory, the invalid textures fail the views and groups
        // made of them: those errors say nothing more.
        if let Some(e) = pollster::block_on(validation.pop())
            && out_of_memory.is_none()
        {
            log::error!("wgpu: {e}");
        }
        if let Some(e) = out_of_memory {
            if !self.sizes_failed {
                log::error!(
                    "G-buffer at {internal} (output {output}, lighting at {light}): {e}; \
                     frames are skipped until it fits"
                );
            }
            self.sizes_failed = true;
            return false;
        }
        if std::mem::take(&mut self.sizes_failed) {
            log::info!("G-buffer at {internal} fits again");
        }
        log::debug!("G-buffer resized to {internal}, lighting at {light}");
        true
    }

    /// Whether the render targets of the size asked for, or the
    /// upscaler's, do not fit in GPU memory (frames are skipped while the
    /// former do not).
    pub(super) fn out_of_memory(&self) -> bool {
        self.sizes_failed || self.upscale.out_of_memory()
    }

    /// Draw still water's ocean at `levels` levels
    /// (`RenderSettings::wave_levels`): remake the wave maps and rebind
    /// the passes that read them when the count changed.
    pub(super) fn set_wave_levels(&mut self, levels: u32) {
        let levels = levels.clamp(1, crate::water::WAVE_LEVELS);
        if levels == self.primary.waves.levels() {
            return;
        }
        let device = &self.ctx.device;
        let made = self.primary.set_wave_levels(
            device,
            &self.loader,
            self.gpu_world.layout(),
            &self.frame_layout,
            levels,
        );
        if let Err(e) = made {
            log::error!("wave maps for {levels} levels: {e}");
            return;
        }
        self.spray.set_waves(device, &self.primary.waves.columns);
        let g = &self.gbuffer;
        let lg = self.light_res.gbuffer(g);
        self.primary
            .resize(device, g, self.light_res.size().map(|_| lg));
        let full = self.light_res.size().map(|_| g);
        let water = (&self.primary.water, &self.primary.waves);
        self.lighting.resize(device, lg, full, &self.cache, water);
    }

    /// Remake every pass's targets and bind groups over the current
    /// G-buffer, with the lighting G-buffer at `light`.
    fn bind_sizes(&mut self, light: UVec2, checker: bool) {
        let device = &self.ctx.device;
        self.light_res.resize(device, &self.gbuffer, light, checker);
        let g = &self.gbuffer;
        self.face_light.resize(device, g);
        let lg = self.light_res.gbuffer(g);
        self.face_emitters.resize(device, lg);
        self.beam.resize(device, g);
        self.primary
            .resize(device, g, self.light_res.size().map(|_| lg));
        let full = self.light_res.size().map(|_| g);
        let water = (&self.primary.water, &self.primary.waves);
        self.lighting.resize(device, lg, full, &self.cache, water);
        self.emissive.resize();
        self.history_mip.resize(device, lg);
        self.temporal.resize(device, lg);
        self.atrous.resize(device, lg);
        self.exposure.resize(device, g);
        self.fog.resize(device, g);
        self.clouds.resize(device, g);
        self.smoke.resize(device, g, &self.clouds);
        self.specular.resize(device, g, lg);
        self.taa.resize(device, g);
        self.upscale.resize(device);
        self.ao.resize(device, lg);
        self.spray.resize(device, g);
        self.bloom.resize(device, g, &self.spray);
        self.composite.resize(device, g, lg, &self.spray);
    }
}
