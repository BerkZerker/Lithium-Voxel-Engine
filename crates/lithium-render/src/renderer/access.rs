//! Statistics, timing control and blocking readbacks of the
//! [`Renderer`] (for the overlay, benchmarks and checks; none is per
//! frame except [`Renderer::stats`]).

use std::path::Path;

use glam::UVec2;

use super::Renderer;
use crate::RenderError;
use crate::gpu_world::UploadStats;
use crate::passes::exposure::ExposureReading;
use crate::timing::{GpuSample, PASS_COUNT, PASS_NAMES};

/// The parts of a frame's upload CPU time (`RendererStats::cpu_upload_ms`),
/// ms: what a frame after many changed bricks spends where.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct UploadStages {
    /// The light list's streaming note, growth, the dirty upload, objects
    /// and levels.
    pub world_ms: f32,
    /// The sway's parameters and rest copies.
    pub sway_ms: f32,
    /// The ray-query structure and the changed-brick list.
    pub accel_ms: f32,
    /// The emitters: the light list, flames.
    pub emitters_ms: f32,
    /// Of `emitters_ms`, the light list's rescan of the changed bricks'
    /// chunks.
    pub light_scan_ms: f32,
    /// Of `light_scan_ms`, the torches' merge and flicker table.
    pub light_merge_ms: f32,
    /// Of `emitters_ms`, the light list's build step and its upload.
    pub light_list_ms: f32,
    /// After the emitters: the frame's reads of the world (the camera's
    /// sky, water depth, view reach).
    pub reads_ms: f32,
    /// After the emitters: the light pages' changed bricks and windows.
    pub cache_ms: f32,
    /// Of `cache_ms`, the changed-brick set and its upload.
    pub cache_dirty_ms: f32,
    /// Of `cache_ms`, the RAM store's readback, invalidation and uploads.
    pub cache_park_ms: f32,
    /// Of `cache_park_ms`, waiting for the GPU's park readback.
    pub park_wait_ms: f32,
}

/// Numbers for the overlay and `--bench`.
#[derive(Debug, Clone, Copy)]
pub struct RendererStats {
    /// Names of the timed passes.
    pub pass_names: [&'static str; PASS_COUNT],
    /// Rolling average GPU time per pass (ms); zeros without timestamps.
    pub pass_ms: [f32; PASS_COUNT],
    /// Rolling average GPU time of the frame (ms, span of the timed passes).
    pub gpu_total_ms: f32,
    /// The last collected frame's GPU times.
    pub gpu_last: GpuSample,
    /// Mean GPU time per pass since the last [`Renderer::reset_timings`]
    /// (ms; `None` for a pass never validly timed, e.g. composite on Metal).
    pub pass_mean_ms: [Option<f32>; PASS_COUNT],
    /// Frames with GPU timings collected.
    pub timed_frames: u64,
    /// Frames left untimed because every timestamp readback was busy.
    pub untimed_frames: u64,
    /// Whether GPU timestamps are available.
    pub timestamps: bool,
    /// What the last world upload did.
    pub upload: UploadStats,
    /// Output size in pixels.
    pub output_size: UVec2,
    /// Traced (internal) size in pixels.
    pub internal_size: UVec2,
    /// The G-buffers for these sizes do not fit in GPU memory: frames are
    /// skipped and the resize is retried each frame; the same for the light
    /// pages and the world's growth.
    pub out_of_memory: bool,
    /// What to tell the player about memory: out of GPU memory, or the
    /// world past a safe share of RAM or VRAM or at its brick ceiling
    /// (`GpuWorld::memory_warning`); `None` while all is well.
    pub memory_warning: Option<crate::memory::MemoryWarning>,
    /// Bytes of the world buffers.
    pub world_buffer_bytes: u64,
    /// Bytes of the G-buffer and lighting targets.
    pub gbuffer_bytes: u64,
    /// Frames rendered.
    pub frame: u32,
    /// CPU time of the last frame's world upload, object list, level and
    /// frame uniforms (ms).
    pub cpu_upload_ms: f32,
    /// CPU time of the last frame's command encoding and submit (ms).
    pub cpu_encode_ms: f32,
    /// Where `cpu_upload_ms` went.
    pub cpu_upload_stages: UploadStages,
    /// What the frame's light list rescan scanned (zeros without the
    /// world).
    pub light_scan: crate::lights::ScanCounts,
    /// Dynamic objects traced in the last frame.
    pub objects_traced: u32,
    /// Changed bricks the last frame's light pages reopened entries for
    /// (edits, the simulation, propagation to coarse
    /// levels; streaming is not a change), with repeats; `u32::MAX` when
    /// too many changed to list (everything was treated as changed); 0
    /// while no pass records them.
    pub changed_bricks: u32,
}

impl Renderer {
    /// Wait for the GPU to finish all submitted work.
    pub fn wait_idle(&self) {
        if let Err(e) = self.ctx.device.poll(wgpu::PollType::wait_indefinitely()) {
            log::warn!("device poll: {e}");
        }
    }

    /// Write the offscreen target as a PNG (offscreen renderers only).
    pub fn read_back_png(&self, path: &Path) -> Result<(), RenderError> {
        let target = self.offscreen.as_ref().ok_or(RenderError::NotOffscreen)?;
        target.save_png(&self.ctx.device, &self.ctx.queue, path)
    }

    /// Forget accumulated GPU timings (e.g. after warm-up frames).
    pub fn reset_timings(&mut self) {
        self.timer.reset();
    }

    /// Collect finished timing readbacks without rendering (call before
    /// reading [`Renderer::stats`] at the end of a benchmark).
    pub fn poll_timings(&mut self) {
        self.timer.collect_ready(&self.ctx.device);
    }

    /// Move every GPU sample collected since the last call into `out`
    /// (oldest first; `out` is cleared first). Benchmarks drain this so no
    /// frame's timing is lost when several readbacks finish together.
    pub fn drain_gpu_samples(&mut self, out: &mut Vec<GpuSample>) {
        self.timer.drain_samples(out);
    }

    /// Block until the frame submitted `back` frames ago (1: the last
    /// one) has finished on the GPU: a window's frame pacing, so the CPU
    /// runs at most `back` frames ahead whatever the swapchain's length.
    pub fn wait_for_frame(&self, back: usize) {
        let n = self.submissions.len();
        if back == 0 || back > n {
            return;
        }
        let index = self.submissions[n - back].clone();
        if let Err(e) = self.ctx.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: None,
        }) {
            log::warn!("waiting for a frame: {e}");
        }
    }

    /// The number of the frame rendered last, which its GPU sample
    /// carries ([`GpuSample::frame`]).
    pub fn gpu_frame(&self) -> u64 {
        self.timer.frame()
    }

    /// Draw the carried object `serial` moved by `shift` metres from its
    /// world pose (presentation: where the camera holds it while the
    /// world's steps lag the player's; `objects-physics.md`, "Carrying").
    /// Set it every frame; `None` when nothing is carried.
    pub fn set_carried(&mut self, carried: Option<(u64, glam::DVec3)>) {
        self.gpu_world.set_carried(carried);
    }

    /// Current statistics.
    pub fn stats(&self) -> RendererStats {
        RendererStats {
            pass_names: PASS_NAMES,
            pass_ms: self.timer.average_ms(),
            gpu_total_ms: self.timer.average_total_ms(),
            gpu_last: self.timer.last(),
            pass_mean_ms: self.timer.mean_ms(),
            timed_frames: self.timer.samples(),
            untimed_frames: self.timer.untimed_frames(),
            timestamps: self.timer.enabled(),
            upload: self.gpu_world.last_upload(),
            output_size: self.output_size,
            internal_size: self.gbuffer.size,
            out_of_memory: self.out_of_memory(),
            memory_warning: if self.out_of_memory() {
                Some(crate::memory::MemoryWarning::OutOfMemory)
            } else if self.cache.light_out_of_memory() {
                Some(crate::memory::MemoryWarning::LightPool)
            } else {
                self.gpu_world.memory_warning()
            },
            world_buffer_bytes: self.gpu_world.buffer_bytes(),
            gbuffer_bytes: self.gbuffer.bytes(),
            frame: self.frame,
            cpu_upload_ms: self.cpu_ms.0,
            cpu_encode_ms: self.cpu_ms.1,
            cpu_upload_stages: self.cpu_stages,
            light_scan: self.light_counts,
            objects_traced: self.gpu_world.object_count(),
            changed_bricks: if self.changed_complete {
                self.changed_bricks.len() as u32
            } else {
                u32::MAX
            },
        }
    }

    /// The light pages' RAM store: pages and bytes kept, pages read back
    /// this frame, records in the restore table.
    pub fn light_park_stats(&self) -> crate::passes::cache::ParkStats {
        self.cache.park_stats()
    }

    /// How full the light store is: the latest counters read back
    /// without waiting (`None`: the light pages are off, or nothing has
    /// landed yet).
    pub fn light_fill(&self) -> Option<crate::passes::cache::LightFill> {
        self.cache.light_fill()
    }

    /// GPU memory the device has reserved from the driver, in bytes
    /// (`None` where wgpu keeps no allocator report: Metal, GL). It walks
    /// every allocation: for an overlay a few times a second, not per
    /// frame.
    pub fn gpu_memory_bytes(&self) -> Option<u64> {
        self.ctx
            .device
            .generate_allocator_report()
            .map(|r| r.total_reserved_bytes)
    }

    /// Start the frame sequence over as if the renderer were new: frame
    /// counter 0, no previous camera, temporal history dropped. Rendering
    /// the same frames again then gives the same images (`--beam-check`).
    pub fn restart(&mut self) {
        self.frame = 0;
        self.prev_camera = None;
        self.history_reset_pending = true;
        self.clouds.restart();
        self.smoke.restart();
    }

    /// The last frame's primary hits as raw bytes, row-major: the depth
    /// texture (`t` as `f32` bits) and the normal/material/level texture
    /// (blocking readback; for checks, not per frame).
    pub fn read_gbuffer(&self) -> Result<(Vec<u8>, Vec<u8>), RenderError> {
        let (device, queue) = (&self.ctx.device, &self.ctx.queue);
        Ok((
            crate::readback::read_texture_raw(device, queue, &self.gbuffer.depth.texture)?,
            crate::readback::read_texture_raw(
                device,
                queue,
                &self.gbuffer.normal_material.texture,
            )?,
        ))
    }

    /// The last frame's froxel fog medium and light (`passes::fog`, the
    /// `fog_light` output): `FOG_SIZE` texels of four `f16` (in-scattered
    /// radiance per metre, extinction per metre), x fastest, then y, then
    /// the slice (blocking readback; for checks, not per frame).
    pub fn read_fog_scatter(&self) -> Result<Vec<u8>, RenderError> {
        let parity = (self.frame.wrapping_sub(1) & 1) as usize;
        crate::readback::read_texture_raw(
            &self.ctx.device,
            &self.ctx.queue,
            &self.gbuffer.fog_scatter[parity].texture,
        )
    }

    /// What auto exposure metered and chose for the last frame (blocking
    /// readback; for logs and checks, not per frame).
    pub fn read_exposure(&self) -> Result<ExposureReading, RenderError> {
        self.exposure.read_state(&self.ctx.device, &self.ctx.queue)
    }

    /// How full the light pages are (blocking readback, for logs and
    /// checks, not per frame); `None` before they were first switched on.
    pub fn read_light_stats(
        &self,
    ) -> Result<Option<crate::passes::light_pages::LightStats>, RenderError> {
        self.cache
            .read_light_stats(&self.ctx.device, &self.ctx.queue)
    }

    /// The offscreen target as tightly packed RGBA8 rows (offscreen
    /// renderers only).
    pub fn read_back_rgba(&self) -> Result<Vec<u8>, RenderError> {
        let target = self.offscreen.as_ref().ok_or(RenderError::NotOffscreen)?;
        target.read_rgba(&self.ctx.device, &self.ctx.queue)
    }

    /// Whether the next frames' primary pass writes its iterations for
    /// [`Renderer::read_iterations`] (the heat-map view writes them
    /// anyway; else nothing reads the texture and the store is skipped).
    pub fn keep_iterations(&mut self, on: bool) {
        self.keep_iterations = on;
    }

    /// Build the pipelines [`Renderer::keep_iterations`] draws with now,
    /// so the first frame that keeps them does not (a bench's last frame
    /// would time the build).
    pub fn prepare_iterations(&mut self) {
        self.primary.ensure_heat(
            &self.ctx.device,
            &self.loader,
            [
                self.gpu_world.layout(),
                &self.frame_layout,
                self.sky.read_layout(),
            ],
        );
    }

    /// Primary-ray DDA iterations of the last frame, one per traced pixel,
    /// row-major (blocking readback of the heat-map texture; for
    /// benchmarks, not per frame), written while
    /// [`Renderer::keep_iterations`] is on.
    pub fn read_iterations(&self) -> Result<Vec<u32>, RenderError> {
        crate::readback::read_texture_u32(
            &self.ctx.device,
            &self.ctx.queue,
            &self.gbuffer.debug.texture,
        )
    }
}

impl Renderer {
    /// The look of the water's GPU spray (densities, drop size, snapping),
    /// for the next frames.
    pub fn water_spray_look(&mut self) -> &mut crate::passes::spray::water::WaterSprayLook {
        &mut self.spray.water.look
    }

    /// What the water's GPU spray spawned so far, and its ring's slots
    /// (`--bench` reports them: whether a fall fills the ring).
    pub fn water_spray_stats(&self) -> (crate::passes::spray::water::WaterSprayStats, u32) {
        (self.spray.water.stats(), self.spray.water.cap())
    }

    /// The look of the water's white rings and ambient voxel waves, for
    /// the next frames.
    pub fn water_surface_look(&mut self) -> &mut crate::water::WaterSurfaceLook {
        &mut self.primary.water.look
    }
}
