//! [`Renderer::render_frame`]: uploads, uniforms and the passes of one
//! frame (ARCHITECTURE §7).

use std::time::Instant;

use lithium_core::World;

use super::{RenderTarget, Renderer};
use crate::camera::{Camera, CameraUniform};
use crate::gpu_world::GpuWorld;
use crate::passes::exposure::ExposureUniform;
use crate::passes::sky::{AtmosphereUniform, SkyFrameUniform};
use crate::readback::OFFSCREEN_FORMAT;
use crate::settings::{FrameUniform, RenderSettings};
use crate::timing::pass;

impl Renderer {
    /// Upload world changes, trace and light the frame, and composite into
    /// `target`. Submits its own command buffer; the caller presents.
    pub fn render_frame(
        &mut self,
        world: &mut World,
        camera: &Camera,
        settings: &RenderSettings,
        target: RenderTarget<'_>,
    ) {
        self.draw(Some(world), camera, settings, target);
    }

    /// [`Renderer::render_frame`], or without the world
    /// ([`Renderer::render_held`]): the upload skipped, the world's inputs
    /// those of the last frame with it ([`super::held::HeldWorld`]).
    pub(super) fn draw(
        &mut self,
        mut world: Option<&mut World>,
        camera: &Camera,
        settings: &RenderSettings,
        target: RenderTarget<'_>,
    ) {
        #[cfg(feature = "hot-reload")]
        if self.watcher.as_ref().is_some_and(|w| w.changed()) {
            self.reload_shaders();
        }
        // A palette change the last upload brought (one frame late).
        self.sync_transmission();
        self.timer.begin_frame(&self.ctx.device);
        let internal = settings.internal_size(self.output_size);
        let light = settings.lighting_size(internal);
        if !self.ensure_sizes(internal, light, settings.lighting_checker) {
            return;
        }
        if self.cache.ensure_light(
            &self.ctx.device,
            &self.ctx.queue,
            settings,
            self.gpu_world.table_capacity(),
            &self.ctx.limits,
        ) {
            // The light pages' regions were (re)allocated: every holder
            // of the cache's buffers binds them again.
            let lg = self.light_res.gbuffer(&self.gbuffer);
            let full = self.light_res.size().map(|_| &self.gbuffer);
            let water = (&self.primary.water, &self.primary.waves);
            self.lighting
                .resize(&self.ctx.device, lg, full, &self.cache, water);
            self.emissive.resize();
        }

        let format = match target {
            RenderTarget::View { format, .. } => format,
            RenderTarget::Offscreen if self.offscreen.is_some() => OFFSCREEN_FORMAT,
            RenderTarget::Offscreen => {
                log::error!("render_frame: RenderTarget::Offscreen on a windowed renderer");
                return;
            }
        };
        if format != self.composite.format() {
            self.pipeline_builds += 1;
        }
        if format != self.composite.format()
            && let Err(e) = self.composite.rebuild(
                &self.ctx.device,
                &self.loader,
                self.gpu_world.layout(),
                &self.frame_layout,
                self.sky.read_layout(),
                format,
            )
        {
            log::error!("composite pipeline for {format:?}: {e}");
            return;
        }

        self.set_wave_levels(settings.wave_levels);
        let upload_start = Instant::now();
        let held = self.held;
        let origin = match (world.as_deref(), held) {
            (Some(w), _) => GpuWorld::render_origin(w),
            (None, Some(h)) => h.origin,
            (None, None) => return,
        };
        if let Some(world) = world.as_deref_mut() {
            // The light list reads the level 0 slots the upload clears.
            if settings.emissive_di {
                self.lights.note_streaming(world);
            } else {
                self.lights.reset();
            }
            let queue = &self.ctx.queue;
            self.gpu_world
                .set_tree_transmission(settings.foliage_look.tree_transmission);
            self.gpu_world
                .set_liquid_clarity(settings.water_look.clarity.clamp(0.05, 20.0));
            self.gpu_world.upload_dirty(queue, world);
            self.gpu_world
                .update_objects(queue, world, origin, camera.position);
            self.gpu_world
                .update_levels(queue, world, origin, |level, configured| {
                    settings.trace_distance(level, configured)
                });
        } else {
            // Held: the carried object still follows the camera.
            self.gpu_world.move_carried(&self.ctx.queue);
        }
        let world_done = Instant::now();
        let queue = &self.ctx.queue;
        // The foliage sway: drawn while its parameters are on and the
        // mirror holds swaying voxels; its passes rewrite the mirror's
        // foliage bricks (and once more after it stops, back to rest).
        let sway_drawn = self.sway.is_on() && self.gpu_world.has_sway();
        let sway_params = if sway_drawn {
            self.sway
        } else {
            lithium_core::sway::SwayParams::OFF
        };
        self.gpu_world.set_sway(queue, &sway_params);
        let uploaded = self.gpu_world.last_upload();
        if uploaded.bricks + uploaded.chunks + uploaded.tables > 0 {
            self.sway_pass.world_changed();
        }
        let packs = self.gpu_world.sway_packs();
        let sway_dims: [glam::UVec3; 2] = match (world.as_deref(), held) {
            (Some(w), _) => std::array::from_fn(|li| {
                w.levels
                    .get(li)
                    .filter(|_| li < lithium_core::sway::SWAY_LEVELS)
                    .map_or(glam::UVec3::ZERO, |l| l.dims)
            }),
            (None, h) => h.map_or([glam::UVec3::ZERO; 2], |h| h.sway_dims),
        };
        if self.sway_pass.wanted(sway_drawn, packs) {
            self.sway_pass
                .prepare(queue, &self.gpu_world, sway_dims, sway_drawn);
        }
        let sway_done = Instant::now();
        let complete = if let Some(world) = world.as_deref_mut() {
            if let Some(accel) = &mut self.accel {
                accel.update(&self.ctx.device, queue, world, &mut self.gpu_world, origin);
            }
            // The light pages reopen the pages of bricks that changed; the
            // light list rescans their chunks.
            // ... and the water columns bake the columns whose bricks
            // changed again (while the world holds water to draw).
            world.dirty.record_changed_bricks(
                (settings.light_pages && settings.gi)
                    || settings.emissive_di
                    || (settings.fog_active() && settings.fog_settings.sky_occlusion)
                    || self.gpu_world.has_translucent(),
            );
            let complete = world.dirty.take_changed_bricks(&mut self.changed_bricks);
            self.primary.waves.water.note_changes(
                &self.gpu_world,
                world,
                &self.changed_bricks,
                complete,
            );
            complete
        } else {
            self.changed_bricks.clear();
            true
        };
        self.changed_complete = complete;
        let accel_done = Instant::now();
        self.cpu_stages = crate::UploadStages::default();
        self.light_counts = Default::default();
        let flicker_clock =
            self.prepare_emitters(world.as_deref(), camera, settings, origin, complete);
        self.cpu_stages.world_ms = ms_between(upload_start, world_done);
        self.cpu_stages.sway_ms = ms_between(world_done, sway_done);
        self.cpu_stages.accel_ms = ms_between(sway_done, accel_done);
        self.cpu_stages.emitters_ms = ms_between(accel_done, Instant::now());
        let emissive = settings.emissive_di && self.emissive.active();
        let prev = self.prev_camera.unwrap_or(*camera);
        // The upscaler that runs: the one asked for, or the engine's TAA
        // where it cannot run (`crate::upscale`).
        let upscaler = if settings.taa {
            self.effective_upscaler(settings.upscaler)
        } else {
            crate::upscale::Upscaler::Taau
        };
        self.upscale.select(&self.ctx.device, upscaler);
        let jitter = if settings.taa {
            upscaler.jitter(self.frame, internal, self.output_size)
        } else {
            glam::Vec2::ZERO
        };
        let prev_jitter = self.prev_jitter;
        let queue = &self.ctx.queue;
        let cam = CameraUniform::new(
            camera,
            &prev,
            origin,
            internal,
            self.frame,
            jitter,
            self.prev_jitter,
        );
        self.prev_jitter = jitter;
        queue.write_buffer(&self.camera_buf, 0, bytemuck::bytes_of(&cam));
        let face_light = self.gpu_world.object_count() > 0;
        let face_emitters = face_light && emissive;
        if face_light {
            let bounds = || self.gpu_world.object_bounds();
            self.face_light
                .prepare(queue, bounds(), &cam, internal, internal);
            if face_emitters {
                let size = self.light_res.gbuffer(&self.gbuffer).size;
                self.face_emitters
                    .prepare(queue, bounds(), &cam, internal, size);
            }
        }
        let history_reset = std::mem::take(&mut self.history_reset_pending);
        let reads_start = Instant::now();
        // The sun, moon and stars at the world's hour (the renderer keeps
        // no clock of its own). A frame without the world keeps the last
        // one's reads of it.
        let reads = match world.as_deref() {
            Some(w) => {
                // In a wave's trough the camera stands in voxels the
                // world holds as water, in the air: its reads of the
                // world start over them.
                let p = self.water_in.waves.air_over(camera.position);
                super::held::HeldWorld {
                    origin,
                    sway_dims,
                    hour: w.clock.hour(),
                    wind: w.wind.prevailing(),
                    view_m: crate::passes::clouds::view_reach_m(w),
                    water_depth: crate::water::camera_depth(w, p),
                    unknown: crate::passes::sky::camera_in_unknown_space(w, p),
                    aerial_open: self.camera_sky.update(w, p, history_reset),
                    covered: false,
                    levels: w.levels.len(),
                }
            }
            None => held.expect("returned above without one"),
        };
        self.cpu_stages.reads_ms = ms_between(reads_start, Instant::now());
        let lights = crate::sun::SkyLights::new(settings, reads.hour);
        let mut fu = FrameUniform::new(
            settings,
            &lights,
            self.output_size,
            internal,
            self.frame,
            crate::present::composite_encodes_srgb(format),
            history_reset,
        );
        fu.wind = self.wind;
        if upscaler.composite_sharpens() && !settings.upscaler.composite_sharpens() {
            // The asked-for upscaler cannot run: the engine's TAA, sharpened.
            fu.taau_sharpen = settings.taau_sharpen.clamp(0.0, 1.0);
        }
        // Under moving water the world's voxels are air: its pages' depth.
        // In a wave's trough they are water over a camera in the air.
        fu.look.water_depth = if self.water_in.waves.over_m > 0.0 {
            0.0
        } else {
            reads.water_depth.max(self.primary.water.under_m)
        };
        fu.look.flicker_time = flicker_clock;
        fu.caustic = crate::settings::CausticOrigin::new(origin, fu.look.caustic_size);
        if emissive {
            fu.flags |= crate::settings::FRAME_FLAG_EMISSIVE_DI;
        }
        if self.light_res.size().is_some() {
            fu.flags |= if self.light_res.checker() {
                crate::settings::FRAME_FLAG_LIGHT_CHECKER
            } else {
                crate::settings::FRAME_FLAG_LIGHT_HALF
            };
            if settings.full_res_direct {
                fu.flags |= crate::settings::FRAME_FLAG_DIRECT_FULL;
            }
        }
        queue.write_buffer(&self.frame_buf, 0, bytemuck::bytes_of(&fu));
        self.light_res.write_uniforms(queue, &cam, &fu, internal);
        // A history reset (first frame, a loaded save) is a cut: the
        // exposure jumps to its target instead of adapting.
        self.exposure.write(
            queue,
            &ExposureUniform::new(settings, self.delta_time, history_reset),
        );
        let mut sky_frame = SkyFrameUniform::new(
            settings,
            &lights,
            camera.fov_y(internal.x as f32 / internal.y.max(1) as f32),
            internal.y,
        );
        if reads.unknown {
            sky_frame.flags |= crate::passes::sky::SKY_FLAG_UNKNOWN;
        }
        self.clouds.ensure_levels(
            &self.ctx.device,
            &self.ctx.queue,
            &mut self.sky,
            settings,
            reads.view_m,
        );
        let clouds = self.clouds.prepare(
            settings,
            &crate::passes::clouds::CloudInputs {
                key_dir: lights.key_dir,
                camera: camera.position,
                origin,
                wind: reads.wind,
                time_s: self.sky_time,
                moved: prev != *camera,
                view_m: reads.view_m,
            },
            &mut sky_frame,
        );
        // Fire's smoke from last frame's burning cells (the flames are
        // listed below, after the sky readers' uniform is written).
        let wind = {
            let (x, z) = reads.wind.dir_q16();
            glam::DVec2::new(x as f64, z as f64) * (reads.wind.speed_m_s() / 65536.0)
        };
        let smoke = self.smoke.prepare(
            &self.ctx.queue,
            &settings.smoke_look,
            &crate::passes::smoke::SmokeFrameInputs {
                plan: crate::smoke::SmokeInputs {
                    sources: &self.flames.sources,
                    flame_voxels: settings.fire_look.height_voxels,
                    camera: camera.position,
                    wind,
                    time_s: self.sky_time,
                },
                origin,
                sun_dir: glam::Vec3::from_array(fu.sun_dir),
            },
            &mut sky_frame,
        );
        let mut atmosphere = AtmosphereUniform::new(settings, &lights, camera.position.y);
        atmosphere.aerial_open = reads.aerial_open;
        let sky_rebuild = self.sky.update(queue, &atmosphere, &sky_frame);
        let cache_start = Instant::now();
        if let Some(w) = world.as_deref() {
            self.cache.park_windows(settings, &w.levels);
        }
        // An emitter edit's bricks reach the light pages the frame its list
        // went live, before this frame's.
        let cache_changed = if self.emit_edits.is_empty() {
            &self.changed_bricks
        } else {
            self.emit_edits.extend_from_slice(&self.changed_bricks);
            &self.emit_edits
        };
        let prepare_start = Instant::now();
        let cache_on = self
            .cache
            .prepare(queue, settings, cache_changed, complete, history_reset);
        self.emit_edits.clear();
        let park_start = Instant::now();
        self.cpu_stages.cache_dirty_ms = ms_between(prepare_start, park_start);
        self.cpu_stages.park_wait_ms = self.cache.park_begin(
            &self.ctx.device,
            queue,
            settings,
            &self.changed_bricks,
            complete,
        );
        let cache_done = Instant::now();
        self.cpu_stages.cache_park_ms = ms_between(park_start, cache_done);
        self.cpu_stages.cache_ms = ms_between(cache_start, cache_done);
        // The heat map's pipelines (built on first use) while anything
        // reads the primary iterations.
        let heat =
            self.keep_iterations || settings.debug_view == crate::settings::DebugView::Iterations;
        if heat {
            self.prepare_iterations();
        }
        let encode_start = Instant::now();

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        self.cache.record_clear(&mut encoder);
        match &mut self.accel {
            Some(accel) if accel.has_work() => {
                // Empty compute passes bracket the builds for the timer.
                drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("accel begin"),
                    timestamp_writes: self.timer.bracket_writes(pass::ACCEL, true),
                }));
                accel.record(&mut encoder);
                drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("accel end"),
                    timestamp_writes: self.timer.bracket_writes(pass::ACCEL, false),
                }));
            }
            _ => self.timer.mark_empty(pass::ACCEL),
        }
        // The water's, spray's and fog's uniforms and buffers (queue
        // writes, applied before this frame's commands run).
        self.prepare_water_and_spray(world.as_deref(), camera, settings, emissive);
        let (fog, covered) = self.prepare_fog(
            world.as_deref(),
            held.map(|h| h.covered),
            camera,
            settings,
            emissive,
            complete,
            history_reset,
            glam::Vec3::from_array(fu.sun_dir),
        );
        self.held = Some(super::held::HeldWorld { covered, ..reads });
        let queue = &self.ctx.queue;
        let wb = self.gpu_world.bind_group();
        let worlds = crate::passes::WorldGroups {
            compute: wb,
            rq: self.accel.as_ref().map(crate::accel::Accel::bind_group),
        };
        let fb = &self.frame_bind_group;
        // The lighting side's frame group and G-buffer (their own while
        // lighting runs below the internal resolution).
        let fbl = self.light_res.frame_group(fb);
        let lg = self.light_res.gbuffer(&self.gbuffer);
        if self.cache.light_on() {
            // Light pages: free the pages of evicted and changed bricks
            // before the lighting reads them.
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("light pages resolve"),
                timestamp_writes: self.timer.compute_writes(pass::PAGES_RESOLVE),
            });
            pass.set_bind_group(0, wb, &[]);
            pass.set_bind_group(1, fbl, &[]);
            self.cache.record_light_resolve(&mut pass);
        } else {
            self.timer.mark_empty(pass::PAGES_RESOLVE);
        }
        self.cache.record_park_copy(&mut encoder);
        self.cache.record_fill_copy(&mut encoder);
        // History slot written this frame; the other one holds last frame's.
        let parity = (self.frame & 1) as usize;
        if !settings.beam {
            self.timer.mark_empty(pass::BEAM);
        }
        if !self.clouds.active() {
            self.timer.mark_empty(pass::CLOUDS);
            self.timer.mark_empty(pass::CLOUD_VIEW);
        } else if !self.clouds.field_work() {
            self.timer.mark_empty(pass::CLOUDS);
        }
        if !self.smoke.stepping() {
            self.timer.mark_empty(pass::SMOKE);
        }
        if !smoke {
            self.timer.mark_empty(pass::SMOKE_VIEW);
        }
        if !cache_on {
            self.timer.mark_empty(pass::CACHE);
            self.timer.mark_empty(pass::CACHE_UPDATE);
        }
        if !emissive {
            self.timer.mark_empty(pass::EMISSIVE);
        }
        if !settings.specular {
            self.timer.mark_empty(pass::SPECULAR);
        }
        if !settings.taa {
            self.timer.mark_empty(pass::TAA);
        }
        let ao = fu.look.ao_strength > 0.0;
        if !ao {
            self.timer.mark_empty(pass::AO);
        }
        let bloom = fu.look.bloom_intensity > 0.0;
        if !bloom {
            self.timer.mark_empty(pass::BLOOM);
        }
        // The scene colour the bloom and the TAA (or an upscaler's inputs)
        // read, written by the exposure pass.
        let scene = bloom || settings.taa;
        if !settings.auto_exposure && !scene {
            self.timer.mark_empty(pass::EXPOSURE);
        }
        if self.light_res.size().is_none() {
            self.timer.mark_empty(pass::UPSAMPLE);
        }
        if !self.spray.is_active() {
            self.timer.mark_empty(pass::SPRAY);
        }
        if !face_light {
            self.timer.mark_empty(pass::FACE_LIGHT);
        }
        if !face_emitters {
            self.timer.mark_empty(pass::FACE_EMITTERS);
        }
        // The tracing variant: objects (TRACE_OBJECTS) and translucent
        // voxels (TRACE_TRANSLUCENT) compiled in only while present.
        let translucent = self.gpu_world.has_translucent();
        let variant = crate::passes::variant(self.gpu_world.object_count() > 0, translucent);
        if self.sway_pass.wanted(sway_drawn, packs) {
            self.sway_pass.record(
                &mut encoder,
                &self.gpu_world,
                sway_dims,
                sway_drawn,
                self.timer.compute_writes(pass::SWAY),
            );
        } else {
            self.timer.mark_empty(pass::SWAY);
        }
        // Still water's wave map, which the primary pass's walk reads.
        let waves = self.timer.compute_writes(pass::WAVES);
        if !self.primary.record_waves(&mut encoder, wb, fb, waves) {
            self.timer.mark_empty(pass::WAVES);
        }
        let t = &self.timer;
        let sky = self.sky.read_group();
        self.sky
            .record(&mut encoder, fb, sky_rebuild, t.compute_writes(pass::SKY));
        if clouds {
            self.clouds
                .record_field(&mut encoder, fb, t.compute_writes(pass::CLOUDS));
        }
        if self.smoke.stepping() {
            self.smoke
                .record_step(&mut encoder, t.compute_writes(pass::SMOKE));
        }
        self.beam.record(
            &mut encoder,
            wb,
            fb,
            internal,
            settings.beam,
            t.compute_writes(pass::BEAM),
        );
        self.primary.record(
            &mut encoder,
            wb,
            fb,
            sky,
            internal,
            variant,
            heat,
            t.compute_writes(pass::PRIMARY),
        );
        self.spray
            .record(&mut encoder, wb, fb, sky, t.compute_writes(pass::SPRAY));
        // Split timing: the bounce and cache sample rays in passes of their
        // own, inside their whole pass's timestamps.
        let split = t.split();
        let split_writes = |whole: usize, inner: usize| {
            split.then(|| crate::passes::lighting::SplitWrites {
                inner: t.compute_writes(inner),
                end: t.bracket_writes(whole, false),
            })
        };
        let whole_writes = |whole: usize| {
            if split {
                t.bracket_writes(whole, true)
            } else {
                t.compute_writes(whole)
            }
        };
        self.lighting.record(
            &mut encoder,
            worlds,
            fbl,
            sky,
            light,
            settings.gi,
            fu.gi_interleave,
            fu.gi_rays,
            variant,
            whole_writes(pass::LIGHTING),
            split_writes(pass::LIGHTING, pass::BOUNCE),
            (fu.flags & crate::settings::FRAME_FLAG_DIRECT_FULL != 0).then_some(
                crate::passes::lighting::FullDirect {
                    frame: fb,
                    size: internal,
                },
            ),
        );
        if emissive {
            self.emissive.record(
                &self.ctx.device,
                &mut encoder,
                worlds,
                fbl,
                lg,
                &self.cache,
                parity,
                variant,
                t.compute_writes(pass::EMISSIVE),
            );
        }
        if face_emitters {
            self.face_emitters.record(
                &mut encoder,
                wb,
                fbl,
                lg.size,
                t.compute_writes(pass::FACE_EMITTERS),
            );
        }
        self.record_light_pages(
            &mut encoder,
            worlds,
            fbl,
            sky,
            variant,
            parity,
            emissive,
            cache_on,
        );
        if ao {
            self.ao.record(
                &mut encoder,
                worlds,
                fbl,
                sky,
                &self.lighting,
                light,
                parity,
                variant,
                t.compute_writes(pass::AO),
            );
        }
        self.temporal.record(
            &mut encoder,
            wb,
            fbl,
            light,
            parity,
            &self.history_mip,
            translucent,
            t.compute_writes(pass::TEMPORAL),
        );
        self.atrous.set_options(queue, settings.foliage_filter);
        // DLSS Ray Reconstruction denoises in place of the à-trous filter.
        let rr = upscaler == crate::upscale::Upscaler::DlssRr;
        let iterations = if settings.denoise && !rr {
            fu.atrous_iterations
        } else {
            0
        };
        self.atrous.record(
            &mut encoder,
            wb,
            fbl,
            light,
            parity,
            iterations,
            t.compute_writes(pass::ATROUS),
        );
        if settings.specular {
            self.specular.record(
                &mut encoder,
                worlds,
                fbl,
                sky,
                &self.lighting,
                parity,
                variant,
                t.compute_writes(pass::SPECULAR),
            );
        }
        self.light_res.record_upsample(
            &mut encoder,
            wb,
            fb,
            internal,
            t.compute_writes(pass::UPSAMPLE),
        );
        if face_light {
            self.face_light.record(
                &mut encoder,
                wb,
                fb,
                internal,
                t.compute_writes(pass::FACE_LIGHT),
            );
        }
        if fog {
            self.fog.record_emitters(
                &mut encoder,
                worlds,
                fb,
                variant,
                t.compute_writes(pass::FOG_EMISSIVE),
            );
            self.fog.record(
                &mut encoder,
                worlds,
                fb,
                sky,
                parity,
                variant,
                t.compute_writes(pass::FOG),
            );
        }
        if clouds {
            self.clouds
                .record_view(&mut encoder, fb, sky, t.compute_writes(pass::CLOUD_VIEW));
        }
        if smoke {
            self.smoke.record_view(
                &mut encoder,
                fb,
                sky,
                self.clouds.history_parity(),
                internal,
                t.compute_writes(pass::SMOKE_VIEW),
            );
        }
        self.exposure.record(
            &mut encoder,
            wb,
            fb,
            sky,
            internal,
            settings.auto_exposure,
            scene,
            t.compute_writes(pass::EXPOSURE),
        );
        if bloom {
            self.bloom.record(
                &mut encoder,
                wb,
                fb,
                sky,
                internal,
                parity,
                t.compute_writes(pass::BLOOM),
            );
        }
        if settings.taa && upscaler != crate::upscale::Upscaler::Taau {
            use crate::upscale::{StageFrame, UpscaleFrame, inputs::UpscaleUniform};
            let aspect = internal.x as f32 / internal.y.max(1) as f32;
            let stage = StageFrame {
                upscaler,
                gbuffer: &self.gbuffer,
                groups: [wb, fb, sky],
                taa: &self.taa,
                uniform: UpscaleUniform::new(
                    camera.forward(),
                    camera.near,
                    &settings.upscale_masks,
                    sway_drawn,
                ),
                frame: UpscaleFrame {
                    internal,
                    output: self.output_size,
                    jitter,
                    prev_jitter,
                    jitter_phases: crate::upscale::jitter_phases(internal.x, self.output_size.x),
                    reset: history_reset,
                    near: camera.near,
                    fov_y: camera.fov_y(aspect),
                    delta_time: self.delta_time,
                    sharpness: settings.taau_sharpen,
                    world_to_view: glam::Mat4::from_quat(camera.rotation().inverse()),
                    view_to_clip: glam::camera::rh::proj::directx::perspective_infinite_reverse(
                        camera.fov_y(aspect),
                        aspect,
                        camera.near,
                    ),
                },
                parity,
            };
            self.upscale.record(
                &self.ctx,
                &mut encoder,
                stage,
                t.bracket_writes(pass::TAA, true),
                t.bracket_writes(pass::TAA, false),
            );
        } else if settings.taa {
            self.taa.record(
                &mut encoder,
                wb,
                fb,
                sky,
                internal,
                self.output_size,
                parity,
                t.compute_writes(pass::TAA),
            );
        }
        let view = match target {
            RenderTarget::View { view, .. } => view,
            RenderTarget::Offscreen => {
                let o = self.offscreen.as_ref();
                &o.expect("an offscreen target, checked at the frame's start")
                    .view
            }
        };
        self.composite.record(
            &mut encoder,
            wb,
            fb,
            sky,
            view,
            parity,
            t.render_writes(pass::COMPOSITE),
        );
        let held_view = self.view_model.prepare(
            queue,
            world.as_deref(),
            camera,
            lights.key_dir,
            reads.aerial_open,
            self.delta_time,
            self.output_size,
        ) && self.view_model.record(
            &self.ctx.device,
            &self.loader,
            [&self.frame_layout, self.sky.read_layout()],
            &self.exposure,
            &mut encoder,
            [fb, sky],
            view,
            format,
            self.timer.render_writes(pass::VIEW_MODEL),
        );
        if !held_view {
            self.timer.mark_empty(pass::VIEW_MODEL);
        }
        self.timer.resolve(&mut encoder);
        let index = queue.submit(
            self.upscale
                .take_finished()
                .chain(std::iter::once(encoder.finish())),
        );
        if self.submissions.len() == SUBMISSIONS_KEPT {
            self.submissions.pop_front();
        }
        self.submissions.push_back(index);
        // The pass recorded the packing of the rest copies queued so far.
        if packs > 0 {
            self.gpu_world.sway_packed();
        }
        self.timer.after_submit();
        self.cache.park_after_submit();
        self.cache.fill_after_submit();
        self.cpu_ms = (
            ms_between(upload_start, encode_start),
            ms_between(encode_start, Instant::now()),
        );

        self.prev_camera = Some(*camera);
        self.frame = self.frame.wrapping_add(1);
        self.loader.save_pipeline_cache();
    }
}

/// Submissions kept for [`Renderer::wait_for_frame`].
const SUBMISSIONS_KEPT: usize = 4;

/// Milliseconds from `a` to `b`.
fn ms_between(a: Instant, b: Instant) -> f32 {
    (b - a).as_secs_f32() * 1000.0
}
