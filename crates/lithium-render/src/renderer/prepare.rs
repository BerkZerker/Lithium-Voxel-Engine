//! The CPU side of one frame that stands on its own (split from
//! `frame.rs`): the emissive light list and the torches' flicker, the
//! water's and spray's uniforms, and the froxel fog's medium and lights.
//! [`Renderer::render_frame`] calls them in this order before it records
//! the passes.

use glam::DVec3;
use lithium_core::World;

use super::Renderer;
use crate::camera::Camera;
use crate::settings::RenderSettings;
use crate::timing::pass;

impl Renderer {
    /// The emissive light list's frame: the changed bricks (`complete`
    /// false: more than could be listed) rescanned, a step of the list's
    /// build, the held torch, the flicker and the clusters near the
    /// dynamic objects. Returns the flicker's clock in seconds (scaled by
    /// the flicker speed).
    pub(super) fn prepare_emitters(
        &mut self,
        world: Option<&World>,
        camera: &Camera,
        settings: &RenderSettings,
        origin: DVec3,
        complete: bool,
    ) -> f32 {
        let queue = &self.ctx.queue;
        if settings.emissive_di {
            // An edit's or the simulation's changed bricks reach the
            // light pages with the rescan of their chunk (streaming only
            // brings known light into reach).
            let start = std::time::Instant::now();
            if let Some(world) = world {
                self.lights.note_changed(&self.changed_bricks, complete);
                self.lights.update(world, crate::lights::RESCAN_PER_FRAME);
            }
            let scanned = std::time::Instant::now();
            // The list is built over frames and goes live whole, weighed by
            // nearness to the camera.
            let step = self
                .lights
                .step(camera.position, crate::lights::BUILD_PER_FRAME);
            self.emissive
                .apply(&self.ctx.device, queue, &self.lights, &step);
            if let Some(table) = self.lights.take_flicker_table() {
                self.emissive
                    .upload_flicker_table(&self.ctx.device, queue, table);
            }
            self.cpu_stages.light_scan_ms = (scanned - start).as_secs_f32() * 1000.0;
            if world.is_some() {
                self.cpu_stages.light_merge_ms = self.lights.merge_ms();
                self.light_counts = self.lights.scan_counts();
            }
            self.cpu_stages.light_list_ms = scanned.elapsed().as_secs_f32() * 1000.0;
            if step.swapped && !self.lights.live_edits().is_empty() {
                // The light pages relight round the edits once the list
                // holding them is live.
                self.cache.note_light_change();
                self.emit_edits.clear();
                self.emit_edits.extend_from_slice(self.lights.live_edits());
                self.lights.take_live_edits();
            }
        }
        // The flicker's clock runs at the flicker speed, continuous when it
        // changes.
        let speed = f64::from(settings.torch_flicker_speed.max(0.0));
        if speed != self.flicker_speed {
            if self.flicker_speed >= 0.0 {
                self.flicker_offset += self.sky_time * (self.flicker_speed - speed);
            }
            self.flicker_speed = speed;
        }
        let flicker_clock = (self.sky_time * speed + self.flicker_offset).rem_euclid(3600.0) as f32;
        if settings.emissive_di {
            // The held torch light and the flicker, and the torches and the
            // clusters near the dynamic objects.
            self.emissive.set_range(settings.emitter_range);
            self.emissive.set_flicker(settings.flicker_amount());
            self.lights.frame_clusters(
                &mut self.frame_clusters,
                self.gpu_world.object_bounds(),
                &crate::lights::FrameInputs {
                    camera: camera.position,
                    origin,
                    clock: flicker_clock,
                    amplitude: settings.flicker_amount(),
                    range_m: settings.emitter_range,
                },
            );
            self.emissive.prepare(
                &self.ctx.device,
                queue,
                &self.torches,
                origin,
                flicker_clock,
                &self.frame_clusters,
                world.map_or(&self.held_materials, |w| &w.materials),
            );
        }
        flicker_clock
    }

    /// Moving water's voxels, the still-water waves and white rings (phases
    /// 24b, 30a), and the spray pass's points: the water's drops and fire's
    /// flames over the burning voxels of the light list (while `emissive`
    /// lights run).
    pub(super) fn prepare_water_and_spray(
        &mut self,
        world: Option<&World>,
        camera: &Camera,
        settings: &RenderSettings,
        emissive: bool,
    ) {
        let materials = world.map_or(&self.held_materials, |w| &w.materials);
        // Moving water: its voxels and the spray; the still-water waves.
        let liquid = (1..=255u8).find(|&m| materials.flows(m)).unwrap_or(0);
        {
            use crate::water::{
                MAX_RIPPLES, OCEAN_CASCADES, WATER_FLAG_RINGS, WATER_FLAG_WAVES, WAVE_LEVELS,
            };
            let w = &self.water_in.waves;
            let look = &settings.water_look.waves;
            let vpm = lithium_core::consts::VOXELS_PER_METER as f32;
            let u = &mut self.primary.water.u;
            u.liquid = liquid as u32;
            u.flags &= !(WATER_FLAG_WAVES | WATER_FLAG_RINGS);
            // Positions from the frame's anchor column and the time from
            // the hour.
            let (t, base) = crate::water::wave_clock(w.time);
            let origin = glam::IVec2::new(self.water_in.anchor.x, self.water_in.anchor.z);
            // The ocean: the world's sea at the frame's hold, the one the
            // simulation's bodies ride; its significant height in level 0
            // voxels.
            let params = lithium_core::sea::SeaParams {
                height_m: if w.waves { w.sea.height_m } else { 0.0 },
                ..w.sea
            };
            let hs = params.height_m * vpm;
            let sea = crate::water::ocean_uniform(&params, t);
            self.primary.waves.ocean.set(&self.ctx.queue, &sea);
            if hs > 0.0 {
                u.flags |= WATER_FLAG_WAVES;
            }
            if w.rings && !w.ripples.is_empty() {
                u.flags |= WATER_FLAG_RINGS;
            }
            u.wave_time = t;
            u.over_m = if hs > 0.0 { w.over_m.max(0.0) } else { 0.0 };
            u.wave_origin = origin;
            let skip = w.ripples.len().saturating_sub(MAX_RIPPLES);
            u.ripple_count = (w.ripples.len() - skip) as u32;
            let o = origin.as_dvec2();
            let mut rings = 0.0f32;
            for (slot, r) in u.ripples.iter_mut().zip(w.ripples.iter().skip(skip)) {
                let c = (r.centre - o).as_vec2();
                *slot = glam::Vec4::new(c.x, c.y, (r.start - base) as f32, r.strength);
                rings = rings.max(r.strength);
            }
            if (u.flags & WATER_FLAG_RINGS) == 0 {
                rings = 0.0;
            }
            let levels = world
                .map(|w| w.levels.len())
                .or(self.held.map(|h| h.levels))
                .unwrap_or(0)
                .min(self.primary.waves.levels() as usize);
            // Still water's surface is drawn from the wave maps, waves or
            // none, while the world holds any.
            let drawn = liquid != 0 && self.gpu_world.has_translucent();
            u.wave_levels = 0;
            if drawn {
                // A low sea's far levels stay flat, shaded as their waves.
                u.wave_levels = self.primary.waves.frame_levels(hs, levels as u32);
                let bands = crate::water::wave_bands(&params, WAVE_LEVELS);
                u.wave_bands = self
                    .primary
                    .waves
                    .frame_bands(bands, (u.flags & WATER_FLAG_RINGS) != 0);
            }
            u.wave_reach =
                (hs + crate::water::RING_VOXELS * rings).min(lithium_core::look::MAX_WAVE_HEIGHT);
            let render_origin = world.map_or_else(
                || self.held.map_or(glam::DVec3::ZERO, |h| h.origin),
                crate::gpu_world::GpuWorld::render_origin,
            );
            u.wave_cam = (camera.position - render_origin).as_vec3().extend(0.0);
            // Whitecaps from a fresh breeze up (none at 4 m/s, the most
            // from 12 m/s).
            let white = 0.6 * ((w.wind - 4.0) / 8.0).clamp(0.0, 1.0);
            u.surf = look.surf.clamp(0.0, 4.0);
            u.wave_look = glam::Vec4::new(
                params.shoal_ratio,
                params.shoal_depth_m * vpm,
                white,
                look.whitecaps,
            );
            u.ocean_cols = glam::IVec4::from_array(std::array::from_fn(|c| {
                crate::water::OCEAN_TILE_COLUMNS
                    .get(c)
                    .copied()
                    .unwrap_or(0)
            }));
            u.ocean_mip = glam::Vec4::from_array(std::array::from_fn(|c| {
                if c < OCEAN_CASCADES {
                    crate::water::level0_mip(c)
                } else {
                    0.0
                }
            }));
            if let Some(world) = world.filter(|_| drawn) {
                // The water columns' bakes, nearest the camera first.
                let cam = camera.position * f64::from(lithium_core::consts::VOXELS_PER_METER);
                let chunks: [glam::IVec3; WAVE_LEVELS as usize] = std::array::from_fn(|li| {
                    let lod = world.levels.get(li).map_or(li as u8, |l| l.lod);
                    (cam / f64::from(64u32 << lod)).floor().as_ivec3()
                });
                self.primary.waves.water.prepare(&self.ctx.queue, &chunks);
            }
        }
        // White rings.
        let (wt, wo) = (self.water_in.waves.time, self.water_in.anchor);
        let water = &mut self.primary.water;
        water.white.present(
            &mut water.u,
            &self.water_in.spray_events,
            self.water_in.spray_fresh,
            wt,
            glam::IVec2::new(wo.x, wo.z),
            crate::water::wave_clock(wt).1,
            &water.look,
        );
        self.primary.upload_water(
            &self.ctx.queue,
            &self.water_in.moving,
            wt,
            self.water_in.tick_s,
            camera.position,
        );
        self.lighting.set_moving_water(self.primary.water.active());
        let foam = if self.water_in.spray.is_empty() {
            [1.0; 3]
        } else {
            materials.get(liquid).foam
        };
        if settings.flames && emissive {
            // Fire's flames over the burning voxels of the light list,
            // drawn with the spray.
            let mut fire = [false; 256];
            let mut dim = [false; 256];
            let mut brightest = 0.0f32;
            for m in 1..=255u8 {
                let g = materials.get(m);
                if g.flags & lithium_core::materials::FLAG_FIRE != 0 {
                    fire[m as usize] = true;
                    brightest = brightest.max(g.emission.iter().sum());
                }
            }
            for m in 1..=255u8 {
                let e: f32 = materials.get(m).emission.iter().sum();
                dim[m as usize] = fire[m as usize] && e < 0.5 * brightest;
            }
            self.flames.build(
                self.lights.fire_lights(),
                self.lights.generation(),
                &fire,
                &dim,
                &settings.fire_look,
                self.sky_time,
            );
        } else {
            self.flames.clear();
        }
        self.spray.upload(
            &self.ctx.device,
            &self.ctx.queue,
            &self.water_in.spray,
            self.water_in.anchor,
            foam,
            &self.flames,
            &settings.fire_look,
        );
        // The water's GPU drops fly on the water's clock.
        let w = &mut self.water_in;
        // The spray a storm blows off the white crests.
        let crest = crate::passes::spray::water::CrestSpray {
            share: if w.waves.waves {
                settings.water_look.waves.spray
            } else {
                0.0
            },
            dir: glam::Vec2::from_array(w.waves.sea.wind),
            wind: w.waves.wind,
        };
        self.spray.prepare_water(
            &self.ctx.device,
            &self.ctx.queue,
            &w.spray_events,
            crest,
            std::mem::take(&mut w.spray_fresh),
            w.anchor,
            self.delta_time,
            w.time_scale,
            materials.get(liquid).foam,
        );
    }

    /// The froxel fog's frame (29): its medium, the god rays, the emitters
    /// in the air (with `emissive` lights) and the sky probe's grid, and
    /// fire's smoke; `sun_dir` this frame's key light. Returns whether the
    /// fog runs this frame, and whether the camera is under cover towards
    /// the sun (`covered` without the world: the last frame's).
    #[allow(clippy::too_many_arguments)] // the frame's inputs, each used once
    pub(super) fn prepare_fog(
        &mut self,
        world: Option<&World>,
        covered: Option<bool>,
        camera: &Camera,
        settings: &RenderSettings,
        emissive: bool,
        complete: bool,
        history_reset: bool,
        sun_dir: glam::Vec3,
    ) -> (bool, bool) {
        let queue = &self.ctx.queue;
        let fog = settings.fog_active();
        let mut covered = covered.unwrap_or(false);
        if !fog {
            // The sky grid stops, and forgets its cells when it restarts.
            self.fog
                .prepare_sky_grid(queue, camera.position, &[], true, false, false);
        }
        if fog {
            // Emitters in the fog need this frame's light list; the sky
            // probe nothing.
            use crate::passes::fog::{FOG_FLAG_EMITTERS, FOG_FLAG_SHAFTS, FOG_FLAG_SKY};
            let f = &settings.fog_settings;
            // God rays: the sun's shafts and the emitters' light in the air.
            let flags = if f.emitters && emissive && settings.god_rays {
                FOG_FLAG_EMITTERS
            } else {
                0
            } | if f.sky_occlusion { FOG_FLAG_SKY } else { 0 };
            let step = if flags != 0 { f.emitter_step.max(1) } else { 0 };
            let buffers = if emissive {
                self.emissive.light_buffers()
            } else {
                None
            };
            let step = self
                .fog
                .set_emitters(&self.ctx.device, &self.gbuffer, step, buffers);
            self.fog.prepare_sky_grid(
                queue,
                camera.position,
                &self.changed_bricks,
                complete,
                history_reset,
                f.sky_occlusion,
            );
            let mut u =
                crate::passes::fog::FogUniform::new(settings, camera.position.y as f32, self.frame);
            u.emit_step = step;
            u.flags = if step > 0 { flags } else { 0 };
            if settings.god_rays {
                u.flags |= FOG_FLAG_SHAFTS;
            }
            if let Some(world) = world {
                covered = crate::passes::fog::camera_covered(
                    world,
                    self.water_in.waves.air_over(camera.position),
                    sun_dir,
                );
            }
            if covered {
                u.shadow_distance = u
                    .shadow_distance
                    .max(crate::passes::fog::COVERED_SHADOW_DISTANCE);
            }
            if step == 0 {
                self.timer.mark_empty(pass::FOG_EMISSIVE);
            }
            self.fog.write(queue, &u);
        } else {
            self.timer.mark_empty(pass::FOG);
            self.timer.mark_empty(pass::FOG_EMISSIVE);
        }
        (fog, covered)
    }
}
