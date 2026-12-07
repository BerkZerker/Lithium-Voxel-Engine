//! A world without a window (networking.md §3): the content pack, the
//! generator, the world, a streamer and a session with the tick
//! simulation and the players. The dedicated server (`lithium-server`)
//! runs one as its [`NetHost`]; the tests run a server and clients of
//! them in one process. It builds the world the way the app's `Scene`
//! does, minus the renderer, so its identity and command tables match the
//! app's.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use glam::{DVec3, Vec2, Vec3Swizzles};
use lithium_content::ContentPack;
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::{Anchor, SaveLayout, SaveMeta, SaveSection, Session, World};
use lithium_entity::{ENTITY_SECTION, EntitySystem};
use lithium_gen::{GENERATOR_VERSION, GeneratorPipeline, GeneratorRegistry};
use lithium_sim::{SimConfig, Simulation};
use lithium_stream::{Streamer, StreamerConfig};

use crate::NetError;
use crate::client::Client;
use crate::host::{NetHost, NetPeer, NetWorld};
use crate::identity::NetIdentity;
use crate::server::Server;

/// How a headless world is made.
#[derive(Debug, Clone)]
pub struct HeadlessConfig {
    /// The content pack's directory (`None`: as the app finds it:
    /// `$LITHIUM_CONTENT_DIR`, then the built-in pack).
    pub content: Option<PathBuf>,
    /// The world's seed.
    pub seed: u64,
    /// Detail levels (a server needs one; coarse levels are for drawing).
    pub levels: usize,
    /// Each level's window, chunks a side.
    pub window: u32,
    /// The brick pool's capacity (`None`: the config's default).
    pub brick_capacity: Option<u32>,
    /// Chunks generated at once on the engine work pool's back tier
    /// (`lithium_core::work`; 0: as many as the tier has threads).
    pub stream_threads: usize,
    /// Run the tick simulation (fire, water, growth) on the engine's
    /// work pool.
    pub simulate: bool,
}

impl Default for HeadlessConfig {
    fn default() -> Self {
        Self {
            content: None,
            seed: lithium_gen::REFERENCE_SEED,
            levels: 1,
            window: lithium_core::config::DEFAULT_WINDOW,
            brick_capacity: None,
            stream_threads: 2,
            simulate: true,
        }
    }
}

/// A world without a window (see the module docs).
pub struct HeadlessWorld {
    /// The content pack.
    pub pack: ContentPack,
    /// The generator for [`HeadlessWorld::seed`].
    pub generator: Arc<GeneratorPipeline>,
    /// The world.
    pub world: World,
    /// Keeps level 0 loaded around [`HeadlessWorld::anchor`].
    pub streamer: Streamer,
    /// The clock, physics, the simulation and the players.
    pub session: Session,
    /// The world's seed.
    pub seed: u64,
    /// Where the window is centred (metres).
    pub anchor: DVec3,
    /// Save to this file every so many steps, at checkpoints (a server).
    pub autosave: Option<(PathBuf, u64)>,
    last_save: u64,
    config: HeadlessConfig,
}

impl std::fmt::Debug for HeadlessWorld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeadlessWorld")
            .field("seed", &self.seed)
            .field("step", &self.world.clock.step)
            .finish_non_exhaustive()
    }
}

fn setup(e: impl std::fmt::Display) -> NetError {
    NetError::Setup(e.to_string())
}

/// The highest ground a player spawns on: its eye stays under the pack's
/// cloud base (none without clouds).
fn spawn_ceiling(pack: &ContentPack) -> Option<f32> {
    let eye = pack.player.walker.eye_m;
    pack.sky.clouds.base_m().map(|base| base - eye)
}

impl HeadlessWorld {
    /// Make the world, its generator and streamer, the simulation and the
    /// player system (no player), the window at the seed's spawn point.
    pub fn new(config: HeadlessConfig) -> Result<Self, NetError> {
        let pack = ContentPack::find(config.content.as_deref()).map_err(setup)?;
        let mut wc = WorldConfig::from_levels(LevelConfig::cubes(config.levels, config.window));
        if let Some(cap) = config.brick_capacity {
            wc.brick_pool_capacity = cap;
        }
        wc.validate().map_err(setup)?;
        let mut world = World::new(wc);
        world.config.fracture_seed = WorldConfig::fracture_seed_of(config.seed);
        pack.install(&mut world);
        let generator = Arc::new(
            pack.pipeline(config.seed, &GeneratorRegistry::new())
                .map_err(setup)?,
        );
        world.wind.settings = pack.wind.apply(generator.default_wind());
        world.sea = pack.wind.sea;
        world.clock.day = pack.sky.time.cycle(world.clock.step);
        let streamer = Self::streamer(&generator, &world, config.stream_threads)?;
        let anchor = generator.spawn_point(spawn_ceiling(&pack)).as_dvec3();
        let mut me = Self {
            pack,
            generator,
            world,
            streamer,
            session: Session::default(),
            seed: config.seed,
            anchor,
            autosave: None,
            last_save: 0,
            config,
        };
        me.install_sim(None)?;
        let system = EntitySystem::new(me.pack.player.clone()).map_err(setup)?;
        system.register_commands(&mut me.world).map_err(setup)?;
        me.session.entities = Some(Box::new(system));
        Ok(me)
    }

    fn streamer(
        generator: &Arc<GeneratorPipeline>,
        world: &World,
        threads: usize,
    ) -> Result<Streamer, NetError> {
        let config = StreamerConfig {
            worker_threads: threads,
            ..Default::default()
        };
        Streamer::new(generator.clone(), world, config).map_err(setup)
    }

    /// A fresh tick simulation at `tps` (the pack's default without),
    /// the app's `sim::install`.
    fn install_sim(&mut self, tps: Option<u32>) -> Result<(), NetError> {
        if !self.config.simulate {
            self.session.ticks = None;
            return Ok(());
        }
        let config = SimConfig {
            seed: self.seed,
            tps: tps.unwrap_or(lithium_sim::DEFAULT_TPS),
            water: self.pack.rules.water,
            ..Default::default()
        };
        let growth: Arc<dyn lithium_sim::GrowthSource> =
            Arc::new(self.pack.growth(self.generator.clone()));
        let rules = self.pack.rules(growth.clone()).map_err(setup)?;
        let mut sim = Simulation::with_rules(
            config,
            &mut self.world,
            rules,
            growth,
            // The engine's work pool.
            0,
        )
        .map_err(setup)?;
        sim.set_heat(self.pack.heat_field().map_err(setup)?);
        sim.set_anchors(&[Anchor::new(self.anchor, 48.0)]);
        self.session.ticks = Some(Box::new(sim));
        Ok(())
    }

    /// The player system.
    pub fn players(&self) -> Option<&EntitySystem> {
        self.session.entities_as::<EntitySystem>()
    }

    /// Stream the window in around `at`, blocking (a loading screen):
    /// whether it all loaded within `timeout`.
    pub fn stream_in(&mut self, at: DVec3, timeout: Duration) -> bool {
        self.anchor = at;
        self.set_sim_anchor();
        self.streamer.drain(&mut self.world, at, timeout)
    }

    /// Keep streaming around the anchor (never waits).
    pub fn stream(&mut self) {
        self.streamer.update(&mut self.world, self.anchor);
    }

    fn set_sim_anchor(&mut self) {
        let at = self.anchor;
        if let Some(s) = self.session.ticks_as_mut::<Simulation>() {
            s.set_anchors(&[Anchor::new(at, 48.0)]);
        }
    }

    /// Centre the window on the median of the players' feet (a server's
    /// window follows its players, networking.md §13); no players: where
    /// it is.
    pub fn follow_players(&mut self) {
        let Some(sys) = self.players() else {
            return;
        };
        let mut xs: Vec<DVec3> = sys.entities.iter().map(|(_, t, _)| t.position).collect();
        if xs.is_empty() {
            return;
        }
        let mid = xs.len() / 2;
        let mut axis = |f: fn(&DVec3) -> f64| {
            xs.sort_by(|a, b| f(a).total_cmp(&f(b)));
            f(&xs[mid])
        };
        let at = DVec3::new(axis(|p| p.x), axis(|p| p.y), axis(|p| p.z));
        self.anchor = at;
        self.set_sim_anchor();
    }

    /// One frame of a server: take in the clients, stream, run up to
    /// `dt` of steps (never past `stop_at`), do a checkpoint the world
    /// reached, and send.
    pub fn serve(
        &mut self,
        server: &mut Server,
        dt: Duration,
        stop_at: Option<u64>,
    ) -> Result<(), NetError> {
        server.poll(self);
        self.follow_players();
        self.stream();
        let limit = server.step_limit(&self.world);
        self.session.step_limit = match (limit, stop_at) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.session.update(&mut self.world, dt);
        let free = stop_at.is_none_or(|s| self.world.clock.step < s);
        if free && server.at_checkpoint(&self.world) && self.session.pacer.take_step() {
            server.capture(self)?;
            // Run the checkpoint's step at once: nothing else may be
            // stamped with it.
            self.session.step_limit = None;
            self.session.advance(&mut self.world, 1);
        }
        server.send(&mut self.world);
        Ok(())
    }

    /// One frame of a client: take in the server's messages, stream
    /// around the local player, run up to `dt` of steps (catching up if
    /// far behind), and send.
    pub fn play(&mut self, client: &mut Client, dt: Duration) {
        // The world's own work runs without the predicted edits.
        client.edits.retract(&mut self.world);
        client.poll(self);
        if let Some(p) = client.player()
            && let Some(t) = self.players().and_then(|s| s.entities.transform(p))
        {
            self.anchor = t.position;
            self.set_sim_anchor();
        }
        self.stream();
        if client.is_playing() {
            self.session.update(&mut self.world, dt);
            let n = client.catch_up(&self.world, self.session.step_limit);
            if n > 0 {
                self.session.advance(&mut self.world, n);
            }
            client.poll(self);
        }
        client.edits.reapply(&mut self.world);
        client.flush();
    }

    /// The identity of this game for a world of `seed`.
    fn identity_with(&self, seed: u64) -> NetIdentity {
        let hash = if seed == self.seed {
            self.generator.stable_hash()
        } else {
            self.generator.with_seed(seed).stable_hash()
        };
        NetIdentity::of(
            &self.world,
            &self.session,
            GENERATOR_VERSION,
            hash,
            &self.pack.id.name,
            &self.pack.id.version,
        )
    }

    /// Write the world to `path` (a save file, as the app's F5 writes).
    pub fn save_to(&mut self, path: &Path) -> Result<(), NetError> {
        let sim = self
            .session
            .ticks_as_mut::<Simulation>()
            .map(|s| s.save_data(&mut self.world));
        let sections: Vec<SaveSection> = self
            .session
            .entities_as_mut::<EntitySystem>()
            .map(|e| e.save_section(&self.world))
            .into_iter()
            .collect();
        let meta = SaveMeta {
            seed: self.seed,
            camera_position: self.anchor,
            yaw: 0.0,
            pitch: 0.0,
        };
        let id = self.identity_with(self.seed).save_identity();
        let stats = self
            .world
            .save_sections(path, &meta, &id, sim.as_ref(), &sections)
            .map_err(|e| NetError::Snapshot(e.to_string()))?;
        log::info!(
            "saved {} edited chunks ({} bytes) to {}",
            stats.chunks,
            stats.bytes,
            path.display()
        );
        Ok(())
    }

    /// Replace the world with the save `bytes` (a file's or a server's
    /// snapshot): the generator and streamer switched to its seed, a
    /// fresh simulation continuing its hash, the players taken over.
    pub fn load_bytes(&mut self, bytes: &[u8]) -> Result<(), NetError> {
        let fail = |e: lithium_core::SaveError| NetError::Snapshot(e.to_string());
        let mut save = self
            .world
            .read_save_bytes(bytes, SaveLayout::Content)
            .map_err(fail)?;
        let seed = save.meta().seed;
        if seed != self.seed {
            let generator = Arc::new(self.generator.with_seed(seed));
            self.streamer = Self::streamer(&generator, &self.world, self.config.stream_threads)?;
            self.generator = generator;
            self.seed = seed;
            self.world.config.fracture_seed = WorldConfig::fracture_seed_of(seed);
        }
        save.check_identity(&self.identity_with(seed).save_identity())
            .map_err(fail)?;
        let rules = match self.session.ticks_as::<Simulation>() {
            Some(s) => s.rule_table(),
            None => {
                let growth = Arc::new(self.pack.growth(self.generator.clone()));
                self.pack.rules(growth).map_err(setup)?.table()
            }
        };
        save.map_rules(&rules).map_err(fail)?;
        let (tps, hash) = save.sim().map_or((None, 0), |s| (Some(s.tps), s.hash));
        let water = save.sim().map(|s| s.water.clone()).unwrap_or_default();
        let heat = save.sim().map(|s| s.heat.clone()).unwrap_or_default();
        let players = save.section(ENTITY_SECTION).map(<[u8]>::to_vec);
        if let Some(e) = self.session.entities_as::<EntitySystem>() {
            e.check_section(players.as_deref())
                .map_err(|e| NetError::Snapshot(e.to_string()))?;
        }
        let (meta, _) = self.world.apply_save(save).map_err(fail)?;
        if let Some(e) = self.session.entities_as_mut::<EntitySystem>() {
            e.load_section(&mut self.world, players.as_deref())
                .map_err(|e| NetError::Snapshot(e.to_string()))?;
        }
        self.streamer.invalidate();
        self.session.reset_pacing();
        self.anchor = meta.camera_position;
        // The window first: the water's bodies are found again from the
        // world as the record is restored, so they must see the terrain
        // the saving world had (networking.md §8).
        let at = self.anchor;
        if !self.stream_in(at, Duration::from_secs(60)) {
            log::warn!("load: the window did not finish streaming in");
        }
        self.install_sim(tps)?;
        let world = &mut self.world;
        if let Some(s) = self.session.ticks_as_mut::<Simulation>() {
            s.reset(world, hash);
            s.load_water(world, &water);
            s.load_heat(world, &heat);
        }
        Ok(())
    }

    /// Load the save file at `path` (a dedicated server's `--load`).
    pub fn load_file(&mut self, path: &Path) -> Result<(), NetError> {
        let bytes = std::fs::read(path).map_err(setup)?;
        self.load_bytes(&bytes)
    }
}

/// Turn `session` into a replay that keeps its simulation, players and
/// settings (a client's session: networking.md §3).
pub fn into_replay(session: &mut Session) {
    if session.is_replay() {
        return;
    }
    let mut r = Session::replay(session.physics.settings, Vec::new());
    r.ticks = session.ticks.take();
    r.entities = session.entities.take();
    r.hash_steps = session.hash_steps;
    r.pacer = session.pacer.clone();
    *session = r;
}

impl NetWorld for HeadlessWorld {
    fn parts(&mut self) -> (&mut World, &mut Session) {
        (&mut self.world, &mut self.session)
    }
}

impl NetHost for HeadlessWorld {
    fn identity(&self) -> NetIdentity {
        self.identity_with(self.seed)
    }

    fn seed(&self) -> u64 {
        self.seed
    }

    fn spawn_point(&mut self) -> DVec3 {
        // On the ground near the window's centre.
        let at = self.anchor.as_vec3().xz();
        self.generator
            .safe_landing(Vec2::new(at.x, at.y), spawn_ceiling(&self.pack))
            .map_or(self.anchor, |p| p.as_dvec3())
    }

    fn save_due(&self, step: u64) -> bool {
        self.autosave
            .as_ref()
            .is_some_and(|(_, every)| step >= self.last_save + every)
    }

    fn at_checkpoint(&mut self, step: u64) -> bool {
        if !self.save_due(step) {
            return false;
        }
        let Some((path, _)) = self.autosave.clone() else {
            return false;
        };
        self.last_save = step;
        match self.save_to(&path) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("autosave: {e}");
                false
            }
        }
    }
}

impl NetPeer for HeadlessWorld {
    fn identity_for(&mut self, seed: u64) -> Result<NetIdentity, String> {
        Ok(self.identity_with(seed))
    }

    fn load_snapshot(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.load_bytes(bytes).map_err(|e| e.to_string())?;
        into_replay(&mut self.session);
        // The client's window around its spawn, blocking briefly, so the
        // stream's first commands find their terrain.
        let at = self.anchor;
        self.stream_in(at, Duration::from_secs(30));
        Ok(())
    }
}
