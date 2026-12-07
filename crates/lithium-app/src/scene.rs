//! The world, generator, camera and settings a render session starts with.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use glam::{DVec3, Vec2, Vec3, Vec3Swizzles};
use lithium_core::consts::{MAX_LEVELS, WORLD_LIMIT_M};
use lithium_core::coords::{clamp_to_world, inside_world};
use lithium_core::sky::SkySettings;
use lithium_core::{LevelConfig, Session, SessionSlot, World, WorldConfig, WorldSlot};
use lithium_gen::GeneratorPipeline;
use lithium_render::{Camera, RenderSettings};
use lithium_stream::{Streamer, StreamerConfig};

use crate::cli::{RenderArgs, SpawnArg};
use crate::settings::MachineSettings;

/// Height of the default camera above the terrain at the origin (metres).
const DEFAULT_EYE_HEIGHT: f32 = 2.5;
/// Least height of a `--fly` camera above the terrain surface (metres).
pub(crate) const FLY_CLEARANCE: f32 = 2.0;

/// Where a session without `--camera` stands (`--spawn`): the seed's spawn
/// point, the origin, or a safe landing near a point, the searched ones
/// under `sky`'s clouds ([`spawn_ceiling`]).
pub(crate) fn spawn_xz(generator: &GeneratorPipeline, spawn: SpawnArg, sky: &SkySettings) -> Vec2 {
    let ceiling = spawn_ceiling(sky);
    match spawn {
        SpawnArg::Random => generator.spawn_point(ceiling).xz(),
        SpawnArg::Origin => Vec2::ZERO,
        SpawnArg::At(x, z) => {
            let p = Vec2::new(x, z);
            generator.safe_landing(p, ceiling).map_or(p, |v| v.xz())
        }
    }
}

/// The highest ground a searched spawn may stand on: the default camera's
/// eye (the tallest the app stands a view at) stays under the cloud base;
/// none without clouds. A view inside the layer is one flat grey.
pub(crate) fn spawn_ceiling(sky: &SkySettings) -> Option<f32> {
    sky.clouds.base_m().map(|base| base - DEFAULT_EYE_HEIGHT)
}

/// The default camera: above the terrain at `at`, facing the one of 16
/// directions with the most trees 6-45 m ahead (near micro detail and
/// shadows), ties broken towards downhill (a longer view), looking
/// slightly down.
pub(crate) fn default_camera(generator: &GeneratorPipeline, at: Vec2) -> Camera {
    let eye = generator.height_at(at.x, at.y) + DEFAULT_EYE_HEIGHT;
    let mut trees = Vec::new();
    let r = 45.0;
    let (lo, hi) = (at - Vec2::splat(r), at + Vec2::splat(r));
    generator.trees_in_box(
        Vec3::new(lo.x, -1e4, lo.y),
        Vec3::new(hi.x, 1e4, hi.y),
        &mut trees,
    );
    trees.retain(|t| !t.shrub);
    let mut best = (f32::MIN, 0.0f32, 0.0f32);
    for i in 0..16 {
        let yaw = i as f32 * std::f32::consts::TAU / 16.0;
        let fwd = Vec2::new(-yaw.sin(), -yaw.cos());
        let in_view = trees
            .iter()
            .filter(|t| {
                let d = t.base.xz() - at;
                let dist = d.length();
                (6.0..r).contains(&dist) && d.dot(fwd) > dist * 0.8
            })
            .count() as f32;
        let ahead = [15.0f32, 30.0, 45.0, 60.0]
            .iter()
            .map(|d| generator.height_at(at.x + fwd.x * d, at.y + fwd.y * d))
            .sum::<f32>()
            / 4.0;
        let score = in_view.min(12.0) + 0.05 * (eye - ahead);
        if score > best.0 {
            best = (score, yaw, ahead);
        }
    }
    let (_, yaw, ahead) = best;
    // Aim at the terrain about 40 m ahead, within a comfortable range.
    let pitch = ((ahead - eye) / 40.0)
        .atan()
        .clamp(-20f32.to_radians(), -6f32.to_radians());
    Camera::new(DVec3::new(at.x as f64, eye as f64, at.y as f64), yaw, pitch)
}

/// The world config `machine` asks for under `--brick-capacity`.
pub(crate) fn machine_world_config(
    args: &RenderArgs,
    machine: &MachineSettings,
) -> Result<WorldConfig> {
    let mut config = machine.world_config()?;
    if let Some(cap) = args.brick_capacity {
        config.brick_pool_capacity = cap;
    }
    Ok(config)
}

/// The world config for `--levels`, `--lod-window` and
/// `--brick-capacity`.
pub(crate) fn world_config(
    levels: usize,
    window: u32,
    sim_distance_m: u32,
    brick_capacity: Option<u32>,
) -> Result<WorldConfig> {
    if !(1..=MAX_LEVELS).contains(&levels) {
        bail!("--levels must be in 1..={MAX_LEVELS}");
    }
    let cubes = LevelConfig::cubes(levels, window);
    let margin = lithium_core::config::sim_margin_for(cubes[0].dims, sim_distance_m as f32);
    let mut config = WorldConfig::from_levels(cubes).with_sim_margin(margin);
    if let Some(cap) = brick_capacity {
        config.brick_pool_capacity = cap;
    }
    config.validate()?;
    Ok(config)
}

/// The generator a session with `args` uses: the pack's pipeline for the
/// seed with the flags that change the world applied to its config
/// before anything is generated (`--no-water`; part of the pipeline's
/// hash, which saves and recordings check).
pub(crate) fn generator(
    args: &RenderArgs,
    pack: &lithium_content::ContentPack,
) -> Result<GeneratorPipeline> {
    let mut generator = pack.pipeline(args.world_seed(), &lithium_gen::GeneratorRegistry::new())?;
    if args.no_water {
        generator.remove("water")?;
    }
    Ok(generator)
}

/// A world, its generator and streamer, the camera and render settings.
pub(crate) struct Scene {
    /// Seed of the generator the streamer uses.
    pub seed: u64,
    /// Where the seed came from (`--seed`, the reference seed, a random
    /// session seed, a save), for the overlay.
    pub seed_note: &'static str,
    /// The generator the streamer uses (also for terrain heights, e.g.
    /// `--fly` clearance).
    pub generator: Arc<GeneratorPipeline>,
    /// The world; starts empty and is filled by [`Scene::streamer`]. In a
    /// window it and [`Scene::session`] are away with the simulation
    /// thread between the frames' work on them (`lithium_core::Host`).
    pub world: WorldSlot,
    /// Keeps the world's windows filled around the camera.
    pub streamer: Streamer,
    /// The starting camera.
    pub camera: Camera,
    /// The starting render settings.
    pub settings: RenderSettings,
    /// Advances the world's clock and moves its dynamic objects.
    pub session: SessionSlot,
    /// Steps of real time this frame is past the world's last step: what
    /// the camera and the animations go by between steps. The windowed
    /// app sets it from the simulation thread's beat.
    pub ahead: f64,
    /// `--record`: the anchor track while the world's log records.
    pub recorder: Option<crate::record::Recorder>,
    /// The content pack: materials, generator stages, rules, tools
    /// (saves and recordings record its name and version).
    pub pack: lithium_content::ContentPack,
    /// Tick simulation flags (`crate::sim`; the simulation itself runs in
    /// [`Scene::session`]).
    pub sim_args: crate::sim::SimArgs,
    /// The water flags (levers over the pack's `[water]` settings).
    pub water_args: crate::water::WaterArgs,
    /// The water's live look (the A/B panel's "Water" fields; started
    /// from the water flags, `crate::ab::water`).
    pub water_live: crate::ab::water::WaterLive,
    /// The sea at a frame's presentation time while that is off the
    /// world's clock (offscreen wind offsets and flights): what the
    /// camera is tested against (`crate::water::present`).
    pub view_sea: lithium_core::sea::Sea,
    /// The glider's steering and live numbers (the A/B panel's "Glider"
    /// fields, `crate::glider`).
    pub glider_live: crate::glider::GliderLive,
    /// Ripple rings the walker leaves on still water (presentation).
    pub player_rings: crate::water::PlayerRings,
    /// How this machine draws the wind (presentation, `crate::wind`).
    pub wind: crate::wind::WindView,
    /// The length N restarts a stopped day with (`crate::sky`).
    pub day: crate::sky::DayControl,
    /// The particles (presentation, `crate::particles`).
    pub particles: crate::particles::SceneParticles,
    /// Whether the camera was held at the world's edge last frame
    /// ([`Scene::keep_camera_in_world`]; logs once per arrival).
    pub at_world_edge: bool,
    /// Hosting: save here at the next checkpoint (`crate::net`; a save
    /// settles moving water, so every peer must do it at the same step).
    pub net_save: Option<std::path::PathBuf>,
}

impl Scene {
    /// Create an empty world from `args`, place the camera, and start a
    /// streamer. Nothing is generated yet: the first
    /// [`Streamer::update`] queues every window (coarse levels fill the
    /// horizon first, nearest chunks first within a level).
    /// The world's levels and pools, the streamer's worker threads and the
    /// render quality come from `machine` (presets, the settings file and
    /// their flag overrides, `crate::settings`).
    pub(crate) fn build(args: &RenderArgs, machine: &MachineSettings) -> Result<Self> {
        let mut world = World::new(machine_world_config(args, machine)?);
        world.config.fracture_seed = WorldConfig::fracture_seed_of(args.world_seed());
        let mut pack = lithium_content::ContentPack::find(args.content.as_deref())?;
        if let Some(path) = &args.look {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading the look {}", path.display()))?;
            pack.look = lithium_core::look::LookSettings::from_toml(&text)
                .with_context(|| format!("parsing the look {}", path.display()))?;
        }
        pack.install(&mut world);
        let generator = Arc::new(generator(args, &pack)?);
        // The world's wind, a session setting (fire reads its quantised
        // prevailing term, so it is set before the simulation starts):
        // the pack's wind.toml over the generator's direction and seed,
        // then the flags.
        world.wind.settings = args
            .wind
            .settings(pack.wind.apply(generator.default_wind()));
        world.sea = pack.wind.sea;
        // The sky: the pack's sky.toml with the flags; the spawn stands
        // under its clouds.
        let sky = args.sky.settings(&pack.sky);
        let spawn = args.spawn;
        let mut camera = args.camera.map_or_else(
            || default_camera(&generator, spawn_xz(&generator, spawn, &sky)),
            |c| c.camera(),
        );
        // The generator's first surface lookup builds its river and lake
        // cells there: while loading, not in the first frame's `--fly` or
        // ground lookup (14 ms of `cold128`'s frame 0).
        generator.surface_at(camera.position.x as f32, camera.position.z as f32);
        // The field of view: the pack's look.toml or --fov.
        camera.fov_x = args.fov.unwrap_or(pack.look.camera.fov_deg).to_radians();
        // Every kind of CPU work runs on the engine's work pool (C11).
        crate::sim::start_work_pool(&args.sim);
        let streamer = Streamer::new(
            generator.clone(),
            &world,
            machine.streamer_config(StreamerConfig {
                max_in_flight: args.in_flight.max(1),
                max_inserts_per_frame: args.max_inserts.max(1),
                ..Default::default()
            }),
        )
        .context("starting the streaming workers")?;
        // While loading, not in the first frame.
        let t = std::time::Instant::now();
        world.commit_brick_pool();
        log::info!(
            "world: committed the memory of {} bricks in {:.1} ms",
            world.bricks.capacity(),
            t.elapsed().as_secs_f64() * 1000.0
        );
        log::info!(
            "world: seed {}, {} levels, brick pool {} entries, streaming around {:.1}",
            args.world_seed(),
            world.levels.len(),
            world.bricks.capacity(),
            camera.position
        );
        let mut session = Session::default();
        session.hash_steps = args.edit.sim_checksum;
        let mut settings = RenderSettings {
            debug_view: args.debug_view,
            heatmap_max: args.heatmap_max.max(1.0),
            torch_flicker_amount: pack.torch.flicker,
            torch_flicker_speed: pack.torch.flicker_speed,
            ..RenderSettings::from_look(&pack.look)
        };
        machine.apply_render(&mut settings);
        machine.upscaler.apply(&mut settings);
        args.lighting.apply(&mut settings);
        // The world's day starts from the sky (a load or replay installs
        // its own).
        crate::sky::install(&mut world, &mut settings, &sky);
        args.sky.apply_render(&mut settings);
        let day = crate::sky::DayControl::new(sky.time.day_length_s, &pack.sky);
        let wind = crate::wind::WindView::new(&args.wind);
        let particles =
            crate::particles::SceneParticles::new(args.particles.particles, &pack, &mut world)?;
        let glider_live = crate::glider::GliderLive::new(pack.player.glider);
        let mut scene = Self {
            seed: args.world_seed(),
            seed_note: if args.seed.is_some() {
                "--seed"
            } else {
                "reference"
            },
            generator,
            world: WorldSlot::new(world),
            streamer,
            camera,
            settings,
            session: SessionSlot::new(session),
            ahead: 0.0,
            recorder: None,
            pack,
            sim_args: args.sim.clone(),
            water_args: args.water.clone(),
            water_live: crate::ab::water::WaterLive::from_args(&args.water),
            view_sea: Default::default(),
            glider_live,
            player_rings: Default::default(),
            wind,
            day,
            particles,
            at_world_edge: false,
            net_save: None,
        };
        crate::sim::install(&mut scene, args.sim.sim_tps)?;
        crate::player::install(&mut scene)?;
        Ok(scene)
    }

    /// [`Scene::build`] with the fixed settings of offscreen runs (the
    /// default preset or `--preset`, plus flags).
    #[cfg(test)]
    pub(crate) fn build_fixed(args: &RenderArgs) -> Result<Self> {
        Self::build(args, &crate::settings::LiveSettings::fixed(args)?.effective)
    }

    /// Move the camera by `--fly` velocity `v` for `dt` seconds, keeping
    /// it at least [`FLY_CLEARANCE`] metres above the terrain surface
    /// (the generator's height field; trees are not avoided), so a flight
    /// from the default camera climbs over hills instead of entering them.
    pub(crate) fn fly(&mut self, v: Vec3, dt: f32) {
        let p = &mut self.camera.position;
        *p += (v * dt).as_dvec3();
        let ground = self.generator.height_at(p.x as f32, p.z as f32) as f64;
        p.y = p.y.max(ground + FLY_CLEARANCE as f64);
        self.keep_camera_in_world();
    }

    /// Hold the camera within the world's edge ([`WORLD_LIMIT_M`]): every
    /// camera writer (flying, walking, `--fly`, a load, a replay's anchors)
    /// is followed by this, so the camera stops at the edge instead of the
    /// level windows saturating.
    pub(crate) fn keep_camera_in_world(&mut self) {
        let p = self.camera.position;
        let outside = !inside_world(p);
        if outside {
            self.camera.position = clamp_to_world(p);
            if !self.at_world_edge {
                log::warn!(
                    "camera stopped at the world's edge (±{WORLD_LIMIT_M} m on every axis): {p:.1} -> {:.1}",
                    self.camera.position
                );
            }
        }
        self.at_world_edge = outside;
    }

    /// `--record`: start recording the world's commands (after any
    /// `--load`, which is a snapshot and not a command).
    pub(crate) fn start_recording(&mut self, path: &std::path::Path) {
        let mut r = crate::record::Recorder::start(&mut self.world, path);
        r.note_anchor(
            &self.world,
            self.camera.position,
            crate::sim::ANCHOR_RADIUS_M,
        );
        self.recorder = Some(r);
    }

    /// Note the camera as the current anchor when recording, and anchor
    /// the simulation there.
    pub(crate) fn note_anchor(&mut self) {
        crate::sim::set_anchors(self);
        if let Some(r) = &mut self.recorder {
            r.note_anchor(
                &self.world,
                self.camera.position,
                crate::sim::ANCHOR_RADIUS_M,
            );
        }
    }

    /// Give the world `config`'s windows and pools (the settings' Apply of
    /// a view or simulation distance): it is saved to memory, made again at
    /// the new size and loaded back, the windows streaming in before the
    /// simulation is restored, as a load does (moving water resumes
    /// settled). Refused while recording, as a load is; nothing changed
    /// then, or when `config` cannot build a world.
    pub(crate) fn resize_world(&mut self, config: &WorldConfig) -> Result<()> {
        if self.recorder.is_some() {
            bail!("the view and simulation distances cannot change while --record is recording");
        }
        config.validate()?;
        let bytes = self.save_bytes()?;
        self.world.resize(config)?;
        self.streamer = Streamer::new(
            self.generator.clone(),
            &self.world,
            self.streamer.config().clone(),
        )
        .context("restarting the streaming workers")?;
        self.load_bytes(&bytes, "the world at its new size")?;
        Ok(())
    }

    /// Write the recording, if one is running.
    pub(crate) fn finish_recording(&mut self) -> Result<()> {
        match self.recorder.take() {
            Some(r) => {
                let id = self.identity(self.seed);
                r.finish(&mut self.world, self.seed, &id)
            }
            None => Ok(()),
        }
    }

    /// Stream every window in around the camera, blocking (offscreen
    /// mode). Returns whether everything loaded within `timeout`.
    pub(crate) fn stream_in(&mut self, timeout: Duration) -> bool {
        self.note_anchor();
        let t = std::time::Instant::now();
        let done = self
            .streamer
            .drain(&mut self.world, self.camera.position, timeout);
        let s = self.streamer.stats();
        log::info!(
            "streamed in {:.2} s: {} chunks generated, bricks {} / {} ({:.0} MB), chunks {} / {}",
            t.elapsed().as_secs_f64(),
            s.generated_total,
            self.world.bricks.used(),
            self.world.bricks.capacity(),
            self.world.bricks.used_bytes() as f64 / lithium_core::stats::MIB,
            self.world.chunks.used(),
            self.world.chunks.capacity()
        );
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        render: RenderArgs,
    }

    /// A camera driven past the world's edge stops at it, and `--camera`
    /// refuses a point past it.
    #[test]
    fn camera_stops_at_the_world_edge() {
        let args = TestCli::parse_from([
            "lithium",
            "--levels",
            "1",
            "--brick-capacity",
            "1000",
            "--stream-threads",
            "1",
            "--camera",
            "133999990,100,-133999995,0,0",
        ])
        .render;
        let mut scene = Scene::build_fixed(&args).expect("scene");
        for _ in 0..60 {
            scene.fly(Vec3::new(100.0, 0.0, -100.0), 1.0 / 60.0);
        }
        let p = scene.camera.position;
        assert_eq!((p.x, p.z), (WORLD_LIMIT_M, -WORLD_LIMIT_M));
        assert!(scene.at_world_edge);
        assert!(TestCli::try_parse_from(["lithium", "--camera", "134000001,8,0,270,-10"]).is_err());
    }

    #[test]
    fn fly_keeps_clear_of_the_terrain() {
        let args = TestCli::parse_from([
            "lithium",
            "--levels",
            "1",
            "--brick-capacity",
            "1000",
            "--stream-threads",
            "1",
        ])
        .render;
        let mut scene = Scene::build_fixed(&args).expect("scene");
        let ground = |s: &Scene| {
            let p = s.camera.position;
            s.generator.height_at(p.x as f32, p.z as f32) as f64
        };
        // Start at ground level and fly 1 km north, low, at 60 fps.
        scene.camera.position.y = ground(&scene);
        let mut climbed = 0.0f64;
        for _ in 0..600 {
            let before = scene.camera.position.y;
            scene.fly(Vec3::new(0.0, -0.5, -100.0), 1.0 / 60.0);
            climbed = climbed.max(scene.camera.position.y - before);
            let clearance = scene.camera.position.y - ground(&scene);
            assert!(
                clearance >= FLY_CLEARANCE as f64 - 1e-4,
                "{clearance} m above the ground at {:.1}",
                scene.camera.position
            );
        }
        assert!(climbed > 0.0, "the flight should have climbed over terrain");
    }

    /// The default pack's seed 1 landed on a summit at 211 m, its eye
    /// inside the clouds from 120 m (a grey frame). Every searched spawn's
    /// eye is under the cloud base, and a sky without clouds leaves the
    /// search where it was.
    #[test]
    fn the_spawn_eye_is_under_the_clouds() {
        let pack = lithium_content::ContentPack::find(None).expect("the default pack");
        let base = pack
            .sky
            .clouds
            .base_m()
            .expect("the default pack has clouds");
        let mut clear = pack.sky;
        clear.clouds.coverage = 0.0;
        assert_eq!(spawn_ceiling(&clear), None);
        for seed in 1..=3 {
            let g = pack
                .pipeline(seed, &lithium_gen::GeneratorRegistry::new())
                .expect("the default pack's pipeline");
            let eye = default_camera(&g, spawn_xz(&g, SpawnArg::Random, &pack.sky)).position;
            assert!(
                eye.y < base as f64,
                "seed {seed}: eye {eye:.1} in the clouds"
            );
            assert_eq!(
                spawn_xz(&g, SpawnArg::Random, &clear),
                g.spawn_point(None).xz(),
                "seed {seed}"
            );
        }
    }
}
