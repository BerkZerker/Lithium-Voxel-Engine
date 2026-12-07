//! A session with the mod installed: what a game's `main` sets up.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use glam::{DVec3, IVec2, IVec3, UVec2, Vec2};
use lithium_content::ContentPack;
use lithium_core::prelude::*;
use lithium_gen::{GeneratorPipeline, GeneratorRegistry};
use lithium_render::prelude::*;
use lithium_sim::prelude::*;
use lithium_stream::prelude::*;

use crate::{Clay, ClayDries, ClayPits, Kiln, Pit};

/// The world, its generator, streamer and simulation, with the clay mod
/// registered: the order a game follows (materials, generator, commands,
/// rules, then the first step closes registration).
pub struct Game {
    /// The content pack the game starts from (the default one).
    pub pack: ContentPack,
    /// The mod's materials.
    pub clay: Clay,
    /// The generator: the pack's stages plus the clay pits.
    pub generator: Arc<GeneratorPipeline>,
    /// The world.
    pub world: World,
    /// Keeps the world filled around the camera.
    pub streamer: Streamer,
    /// The clock, physics and the tick simulation.
    pub session: Session,
    /// Undo history of the player's edits.
    pub history: EditHistory,
    /// The camera: looking at the clay pit nearest the origin.
    pub camera: Camera,
}

impl std::fmt::Debug for Game {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Game")
            .field("clay", &self.clay)
            .field("generator", &self.generator)
            .finish_non_exhaustive()
    }
}

impl Game {
    /// A session of world `seed` with `config`'s levels and pools.
    pub fn new(seed: u64, config: WorldConfig) -> Result<Self> {
        // 1. Content: the default pack's materials, then the mod's.
        let pack = ContentPack::builtin();
        let mut world = World::new(config);
        pack.install(&mut world);
        let clay = Clay::register(&mut world.materials)?;
        world.materials_changed();
        // 2. Generation: the pack's stages with the clay pits after
        //    `strata` (they change the columns strata builds).
        let mut generator = pack.pipeline(seed, &GeneratorRegistry::new())?;
        let pits = ClayPits {
            material: clay.wet,
            name: "mod_clay_wet".into(),
            chance_permille: 600,
        };
        generator.insert_after("strata", Arc::new(pits))?;
        generator.check_materials(&world.materials)?;
        let generator = Arc::new(generator);
        world.wind.settings = generator.default_wind();
        // 3. A custom command.
        world.commands.register(Kiln { clay })?;
        // 4. Tick rules: the pack's (built-in fire, grass, ...) and the
        //    mod's; the simulation owns the registry from here on.
        let growth: Arc<dyn GrowthSource> = Arc::new(TerrainGrowth::new(generator.clone()));
        let mut rules = pack.rules(growth.clone())?;
        rules.register(ClayDries { clay })?;
        let sim = Simulation::with_rules(
            SimConfig {
                seed,
                ..Default::default()
            },
            &mut world,
            rules,
            growth,
            2,
        )?;
        let mut session = Session::default();
        session.ticks = Some(Box::new(sim));
        let streamer = Streamer::new(generator.clone(), &world, StreamerConfig::default())
            .context("starting the streaming workers")?;
        let camera = camera_at_pit(&generator, &Self::nearest_pit(&generator)?);
        Ok(Self {
            pack,
            clay,
            generator,
            world,
            streamer,
            session,
            history: EditHistory::default(),
            camera,
        })
    }

    /// The clay pit nearest the world origin.
    pub fn nearest_pit(generator: &GeneratorPipeline) -> Result<Pit> {
        let stage = generator
            .stage::<ClayPits>()
            .context("the clay pits stage is in the pipeline")?;
        let mut pits = Vec::new();
        for z in -4..4 {
            for x in -4..4 {
                pits.extend(stage.pit(generator.seed(), IVec2::new(x, z)));
            }
        }
        pits.retain(|p| generator.water_at(p.centre.x, p.centre.y).is_none());
        pits.into_iter()
            .min_by(|a, b| a.centre.length().total_cmp(&b.centre.length()))
            .context("a clay pit within 100 m of the origin")
    }

    /// Stream every level window in around the camera (blocking, like a
    /// loading screen) and anchor the simulation there.
    pub fn stream_in(&mut self, timeout: Duration) -> bool {
        let pos = self.camera.position;
        if let Some(sim) = self.session.ticks_as_mut::<Simulation>() {
            sim.set_anchors(&[Anchor::new(pos, 48.0)]);
        }
        self.streamer.drain(&mut self.world, pos, timeout)
    }

    /// The level 0 voxel at the surface in the middle of pit `pit`.
    pub fn pit_voxel(&self, pit: &Pit) -> IVec3 {
        let h = self.generator.height_at(pit.centre.x, pit.centre.y);
        (glam::Vec3::new(pit.centre.x, h - 0.03, pit.centre.y) * 16.0)
            .floor()
            .as_ivec3()
    }

    /// Play the mod for the screenshot: fire the middle of the pit with
    /// the kiln, dig its edge with the trowel, pile wet clay on the grass
    /// beside it and let `seconds` of simulation dry it. Returns the
    /// mound's centre (metres).
    pub fn play(&mut self, seconds: f32) -> Result<glam::Vec3> {
        let pit = Self::nearest_pit(&self.generator)?;
        let centre = self.pit_voxel(&pit);
        let kiln = Kiln::command(&self.world, centre, 24).context("the kiln is registered")?;
        self.world.issue(kiln)?;
        let toward_camera = (self.camera.position.as_vec3() - centre.as_vec3() / 16.0)
            .with_y(0.0)
            .normalize_or_zero();
        let edge = ((centre.as_vec3() / 16.0 + toward_camera * pit.radius * 0.8) * 16.0)
            .floor()
            .as_ivec3();
        let dig = crate::trowel().command(edge, glam::Vec3::NEG_Y, 0.6, 7);
        self.world.issue(CommandKind::Destroy(dig))?;
        let beside =
            centre.as_vec3() / 16.0 + toward_camera.cross(glam::Vec3::Y) * (pit.radius + 1.5);
        let at = beside.with_y(self.generator.height_at(beside.x, beside.z));
        let mound = Edit::Sphere {
            center: at.as_dvec3(),
            radius: 0.6,
            material: self.clay.wet,
        };
        self.history.apply(&mut self.world, &mound)?;
        self.session.simulate(&mut self.world, seconds);
        Ok(at)
    }

    /// Render `frames` frames of `size` offscreen and write the last to
    /// `path` (a PNG).
    pub fn screenshot(&mut self, size: UVec2, frames: u32, path: &Path) -> Result<()> {
        let ctx = GpuContext::new_headless().context("creating the GPU context")?;
        let mut renderer =
            Renderer::new_offscreen(ctx, &mut self.world, ShaderLoader::new(None), size)?;
        let settings = RenderSettings::default();
        let t = self.world.clock.seconds();
        renderer.set_wind(lithium_render::WindUniform::new(&self.world.wind, t, 1.0));
        for _ in 0..frames.max(1) {
            renderer.render_frame(
                &mut self.world,
                &self.camera,
                &settings,
                RenderTarget::Offscreen,
            );
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        renderer.read_back_png(path)?;
        Ok(())
    }
}

/// A camera 5 m beyond the edge of `pit` on the side towards the origin,
/// 3.5 m above the ground, looking down at the pit's centre.
fn camera_at_pit(generator: &GeneratorPipeline, pit: &Pit) -> Camera {
    let away = if pit.centre.length() > 1.0 {
        -pit.centre.normalize()
    } else {
        Vec2::Y
    };
    let p = pit.centre + away * (pit.radius + 5.0);
    let ground = generator.height_at(p.x, p.y);
    let eye = DVec3::new(p.x as f64, ground as f64 + 3.5, p.y as f64);
    let target = pit.centre;
    let d = target - p;
    let yaw = (-d.x).atan2(-d.y);
    let drop = ground + 3.5 - generator.height_at(target.x, target.y);
    let pitch = -(drop / d.length()).atan() - 0.05;
    Camera::new(eye, yaw, pitch)
}
