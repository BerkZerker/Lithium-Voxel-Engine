//! Save (F5) and load (F9, `--load`) of the world (ARCHITECTURE §9
//! "Save/load"; save format 3). The file holds the edited chunks, the
//! objects, the clock, the tick simulation's pending work, the generator
//! seed, the camera and the players (`lithium_core::save`, the entity
//! section), stamped with the generator version, the terrain config hash
//! and the content pack: a save from another generator or pack is refused.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use lithium_core::stats::MIB;
use lithium_core::{SaveIdentity, SaveMeta, SaveStats};
use lithium_entity::{ENTITY_SECTION, EntitySystem};
use lithium_gen::GENERATOR_VERSION;
use lithium_render::Camera;
use lithium_stream::Streamer;

use crate::scene::Scene;

/// Where F5 saves and F9 loads.
pub(crate) const DEFAULT_SAVE_PATH: &str = "saves/world.lith";

impl Scene {
    /// What this run's saves and recordings are stamped with, for a world
    /// of `seed`.
    pub(crate) fn identity(&self, seed: u64) -> SaveIdentity {
        SaveIdentity {
            generator_version: GENERATOR_VERSION,
            terrain_hash: self.generator.with_seed(seed).stable_hash(),
            pack_name: self.pack.id.name.clone(),
            pack_version: self.pack.id.version.clone(),
            ..Default::default()
        }
        .with_registries(&self.world)
    }

    /// Write the world (see the module docs) to `path`. Moving water is
    /// settled first, by the simulation's save data (water.md "Saves":
    /// it resumes settled).
    pub(crate) fn save_to(&mut self, path: &Path) -> Result<SaveStats> {
        let t = Instant::now();
        let (meta, sim, sections) = self.save_parts();
        let stats = self
            .world
            .save_sections(
                path,
                &meta,
                &self.identity(self.seed),
                sim.as_ref(),
                &sections,
            )
            .with_context(|| format!("saving {}", path.display()))?;
        log::info!(
            "saved {} edited chunks ({} bricks, {:.2} MB) to {} in {:.1} ms",
            stats.chunks,
            stats.bricks,
            stats.bytes as f64 / MIB,
            path.display(),
            t.elapsed().as_secs_f64() * 1000.0
        );
        Ok(stats)
    }

    /// [`Scene::save_to`] into memory: the save file's bytes.
    pub(crate) fn save_bytes(&mut self) -> Result<Vec<u8>> {
        let (meta, sim, sections) = self.save_parts();
        let (bytes, _) = self
            .world
            .save_to_bytes(&meta, &self.identity(self.seed), sim.as_ref(), &sections)
            .context("saving the world to memory")?;
        Ok(bytes)
    }

    /// What a save holds besides the world: the camera and seed, the
    /// simulation's data and the players' section.
    fn save_parts(
        &mut self,
    ) -> (
        SaveMeta,
        Option<lithium_core::SimSave>,
        Vec<lithium_core::SaveSection>,
    ) {
        let c = &self.camera;
        let meta = SaveMeta {
            seed: self.seed,
            camera_position: c.position,
            yaw: c.yaw,
            pitch: c.pitch,
        };
        let sim = crate::sim::save_data(self);
        // The players: their store rides as a section.
        let sections = self
            .session
            .entities_as_mut::<EntitySystem>()
            .map(|e| e.save_section(&self.world))
            .into_iter()
            .collect();
        (meta, sim, sections)
    }

    /// Replace the world with the save at `path`: everything is unloaded, the
    /// saved chunks wait in the edited store, the generator and streamer are
    /// restarted with the save's seed if it differs and the streamer rescans.
    /// Unless `keep_camera`, the camera moves to the saved one; the window around
    /// it streams in before the simulation is restored. On error nothing changed:
    /// the file is read and checked and the new streamer started before the world
    /// is touched.
    pub(crate) fn load_from(&mut self, path: &Path, keep_camera: bool) -> Result<SaveStats> {
        let save = self
            .world
            .read_save(path)
            .with_context(|| format!("loading {}", path.display()))?;
        self.load_save(save, keep_camera, &path.display().to_string())
    }

    /// Replace the world with a save read into memory (a server's join
    /// snapshot, networking.md §8): its layout need not match this
    /// machine's windows. As [`Scene::load_from`] otherwise.
    pub(crate) fn load_bytes(&mut self, bytes: &[u8], what: &str) -> Result<SaveStats> {
        let save = self
            .world
            .read_save_bytes(bytes, lithium_core::SaveLayout::Content)
            .with_context(|| format!("loading {what}"))?;
        self.load_save(save, false, what)
    }

    /// [`Scene::load_from`] of a save already read (`what` names it in
    /// messages).
    fn load_save(
        &mut self,
        mut save: lithium_core::LoadedSave,
        keep_camera: bool,
        what: &str,
    ) -> Result<SaveStats> {
        // A load replaces the world without a command, so a recording
        // that spans it could not be replayed.
        if self.recorder.is_some() {
            anyhow::bail!("loading is disabled while --record is recording");
        }
        let t = Instant::now();
        let seed = save.meta().seed;
        let rules = crate::sim::rule_table(self)?;
        save.check_identity(&self.identity(seed))
            .and_then(|()| save.map_rules(&rules))
            .with_context(|| format!("loading {what}"))?;
        let (tps, hash) = save.sim().map_or((None, 0), |s| (Some(s.tps), s.hash));
        let water = save.sim().map(|s| s.water.clone()).unwrap_or_default();
        let heat = save.sim().map(|s| s.heat.clone()).unwrap_or_default();
        let players = save.section(ENTITY_SECTION).map(<[u8]>::to_vec);
        if let Some(e) = self.session.entities_as::<EntitySystem>() {
            e.check_section(players.as_deref())
                .with_context(|| format!("loading {what}"))?;
        } else if players.is_some() {
            anyhow::bail!(
                "loading {what}: the save has players and this content pack has no player.toml"
            );
        }
        let restarted = if seed != self.seed {
            let generator = Arc::new(self.generator.with_seed(seed));
            let streamer = Streamer::new(
                generator.clone(),
                &self.world,
                self.streamer.config().clone(),
            )
            .context("restarting the streaming workers")?;
            Some((generator, streamer))
        } else {
            None
        };
        let (meta, stats) = self
            .world
            .apply_save(save)
            .with_context(|| format!("loading {what}"))?;
        if let Some((generator, streamer)) = restarted {
            log::info!("load: generator seed {} -> {}", self.seed, seed);
            self.generator = generator;
            self.streamer = streamer;
            self.seed = seed;
            self.seed_note = "from the save";
            // Destruction's Voronoi cells follow the seed too.
            self.world.config.fracture_seed = lithium_core::WorldConfig::fracture_seed_of(seed);
        }
        if let Some(e) = self.session.entities_as_mut::<EntitySystem>() {
            e.load_section(&mut self.world, players.as_deref())
                .context("checked before the world was replaced")?;
        }
        self.streamer.invalidate();
        self.session.reset_pacing();
        if !keep_camera {
            self.camera = Camera {
                position: meta.camera_position,
                yaw: meta.yaw,
                pitch: meta.pitch,
                ..self.camera
            };
            self.keep_camera_in_world();
            let p = self.camera.position;
            log::info!(
                "load: camera at {:.1},{:.1},{:.1} yaw {:.0} pitch {:.0}",
                p.x,
                p.y,
                p.z,
                self.camera.yaw.to_degrees(),
                self.camera.pitch.to_degrees()
            );
        }
        // The window streams in before the simulation is restored, so the
        // water's bodies see the terrain the save had (networking.md §8).
        if !self.stream_in(std::time::Duration::from_secs(20)) {
            log::warn!("load: the window did not finish streaming in");
        }
        crate::sim::after_load(self, tps, hash, &water, &heat)?;
        log::info!(
            "loaded {} edited chunks ({} bricks, {:.2} MB) from {what} in {:.1} ms",
            stats.chunks,
            stats.bricks,
            stats.bytes as f64 / MIB,
            t.elapsed().as_secs_f64() * 1000.0
        );
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::RenderArgs;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        render: RenderArgs,
    }

    fn scene(seed: &str) -> Scene {
        scene_with(seed, &["--brick-capacity", "1000"])
    }

    fn scene_with(seed: &str, more: &[&str]) -> Scene {
        let args = TestCli::parse_from(
            [
                "lithium",
                "--levels",
                "1",
                "--stream-threads",
                "1",
                "--seed",
                seed,
            ]
            .iter()
            .chain(more),
        )
        .render;
        Scene::build_fixed(&args).expect("scene")
    }

    /// Loading a save made with another seed switches the generator the
    /// scene uses for terrain heights, not only the streamer's.
    #[test]
    fn load_switches_the_generator_to_the_saved_seed() {
        let dir = std::env::temp_dir().join(format!("lithium-persist-{}", std::process::id()));
        let path = dir.join("seed1.lith");
        scene("1").save_to(&path).expect("save");
        let mut s = scene("2");
        s.load_from(&path, true).expect("load");
        assert_eq!(s.seed, 1);
        // And the fracture seed.
        assert_eq!(
            s.world.config.fracture_seed,
            lithium_core::WorldConfig::fracture_seed_of(1)
        );
        let want = lithium_content::ContentPack::builtin()
            .pipeline(1, &lithium_gen::GeneratorRegistry::new())
            .expect("pipeline");
        for (x, z) in [(0.0, 0.0), (37.0, -120.0), (-300.0, 45.0)] {
            assert_eq!(s.generator.height_at(x, z), want.height_at(x, z));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// What two worlds must agree on to go on alike: the clock, the
    /// simulation's and the players' hashes and every chunk either has
    /// edited (a loaded world does not count a chunk edited back to its
    /// generated content as edited, so `World::state_hash` is not it).
    fn content_state(w: &lithium_core::World, other: &lithium_core::World) -> Vec<u64> {
        let mut cs: Vec<(i32, i32, i32)> = [w, other]
            .iter()
            .flat_map(|x| x.edited_level0_chunks())
            .map(|c| (c.z, c.y, c.x))
            .collect();
        cs.sort_unstable();
        cs.dedup();
        let mut out = vec![w.clock.step, w.sim_hash, w.entity_hash];
        for (z, y, x) in cs {
            out.push(w.chunk_hash(0, glam::IVec3::new(x, y, z)).unwrap_or(0));
        }
        out
    }

    /// A small window (8 chunks, nothing simulated past it) with room
    /// for every brick in it.
    const WATER_SCENE: &[&str] = &[
        "--lod-window",
        "8",
        "--sim-distance",
        "0",
        "--brick-capacity",
        "200000",
    ];

    /// A loaded save steps on as the saved world does, with water moving:
    /// the window streams in before the simulation's water is restored, so
    /// the water finds its terrain.
    #[test]
    fn a_loaded_world_steps_on_as_the_saved_one() {
        use lithium_core::{CommandKind, Edit, FixedEdit};
        let dir = std::env::temp_dir().join(format!("lithium-persist-w-{}", std::process::id()));
        let path = dir.join("water.lith");
        let _ = env_logger::builder().is_test(true).try_init();
        let mut a = scene_with("1", WATER_SCENE);
        // Above the ground at the origin.
        let at = glam::DVec3::new(0.0, a.generator.height_at(0.0, 0.0) as f64 + 3.0, 0.0);
        a.camera.position = at;
        assert!(a.stream_in(std::time::Duration::from_secs(120)));
        let water = a.world.materials.id_of("water").expect("water");
        let eye = a.camera.position;
        let ground = crate::player::ground_below(&a.world, eye.as_vec3()).expect("ground");
        let feet = glam::DVec3::new(eye.x, ground, eye.z);
        a.world
            .issue(CommandKind::Edit(
                FixedEdit::from_edit(&Edit::Sphere {
                    center: feet + glam::DVec3::new(0.0, 2.5, 3.0),
                    radius: 0.7,
                    material: water,
                })
                .replacing(),
            ))
            .expect("the pour");
        a.session.advance(&mut a.world, 24);
        a.save_to(&path).expect("save");
        let mut b = scene_with("1", WATER_SCENE);
        b.camera.position = at;
        b.load_from(&path, true).expect("load");
        for k in 0..120 {
            a.session.advance(&mut a.world, 1);
            b.session.advance(&mut b.world, 1);
            assert_eq!(
                content_state(&b.world, &a.world),
                content_state(&a.world, &b.world),
                "step {k} after the load"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The settings' Apply of a view or simulation distance makes the world
    /// again at the new size; its edits, clock and simulation come back as
    /// from a save, and it steps on.
    #[test]
    fn a_resized_world_keeps_its_edits_and_steps_on() {
        use lithium_core::{CommandKind, Edit, FixedEdit, LevelConfig, WorldConfig};
        let _ = env_logger::builder().is_test(true).try_init();
        let mut s = scene_with("1", WATER_SCENE);
        let ground = s.generator.height_at(0.0, 0.0) as f64;
        s.camera.position = glam::DVec3::new(0.0, ground + 3.0, 0.0);
        assert!(s.stream_in(std::time::Duration::from_secs(120)));
        let stone = s.world.materials.id_of("stone").expect("stone");
        let centre = glam::DVec3::new(1.0, ground + 4.0, 2.0);
        s.world
            .issue(CommandKind::Edit(
                FixedEdit::from_edit(&Edit::Sphere {
                    center: centre,
                    radius: 0.5,
                    material: stone,
                })
                .replacing(),
            ))
            .expect("the edit");
        s.session.advance(&mut s.world, 24);
        let voxel = (centre * lithium_core::consts::VOXELS_PER_METER as f64)
            .floor()
            .as_ivec3();
        assert_eq!(s.world.get_voxel(0, voxel), stone);
        let (step, camera) = (s.world.clock.step, s.camera.position);
        let mut config = WorldConfig::from_levels(LevelConfig::cubes(2, 8)).with_sim_margin(1);
        config.brick_pool_capacity = 400_000;
        s.resize_world(&config).expect("resize");
        assert_eq!(s.world.levels.len(), 2);
        assert_eq!(s.world.levels[0].dims, glam::UVec3::new(10, 8, 10));
        assert_eq!(s.world.bricks.capacity(), 400_000);
        assert_eq!((s.world.clock.step, s.camera.position), (step, camera));
        assert_eq!(s.world.get_voxel(0, voxel), stone, "the edit came back");
        assert!(s.streamer.stats().fully_loaded(), "both levels streamed in");
        s.session.advance(&mut s.world, 24);
        assert_eq!(s.world.clock.step, step + 24);
        // A size that cannot build a world changes nothing.
        let bad = WorldConfig::from_levels(Vec::new());
        assert!(s.resize_world(&bad).is_err());
        assert_eq!(s.world.levels.len(), 2);
        assert_eq!(s.world.get_voxel(0, voxel), stone);
    }

    /// A walking player is saved and loaded with the world and walks on
    /// exactly as it would have.
    #[test]
    fn players_ride_the_save() {
        use lithium_entity::{PlayerInput, Transform};
        let dir = std::env::temp_dir().join(format!("lithium-persist-e-{}", std::process::id()));
        let path = dir.join("walker.lith");
        // A load streams the window in: so does the saved world.
        let mut a = scene_with("1", WATER_SCENE);
        assert!(a.stream_in(std::time::Duration::from_secs(120)));
        let sys = a
            .session
            .entities_as_mut::<EntitySystem>()
            .expect("player.toml");
        let at = Transform {
            position: glam::DVec3::new(1.0, 20.0, -2.0),
            yaw: 0.5,
        };
        let id = sys.spawn_player(&mut a.world, at).unwrap();
        let walk = PlayerInput {
            forward: 1,
            yaw: 0.5,
            ..Default::default()
        };
        sys.send_input(&mut a.world, id, &walk).unwrap();
        a.session.advance(&mut a.world, 90);
        a.save_to(&path).expect("save");
        let mut b = scene_with("1", WATER_SCENE);
        b.load_from(&path, true).expect("load");
        assert_eq!(b.world.state_hash(), a.world.state_hash());
        a.session.advance(&mut a.world, 90);
        b.session.advance(&mut b.world, 90);
        assert_eq!(b.world.state_hash(), a.world.state_hash());
        let e = |s: &Scene| {
            s.session
                .entities_as::<EntitySystem>()
                .unwrap()
                .entities
                .len()
        };
        assert_eq!((e(&a), e(&b)), (1, 1));
        std::fs::remove_dir_all(&dir).ok();
    }
}
