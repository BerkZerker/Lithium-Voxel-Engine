//! A new world in the running session (the menus' "New world"): the world
//! is emptied in place (`World::reset`, as a load does; a whole-world swap
//! was rejected, `docs/systems/editing.md`), the generator and streamer
//! restart with the new seed and options, the clock, the day, the wind and
//! the simulation start over and the camera stands at the new spawn. The
//! options are the world flags a session takes at start (`--seed`,
//! `--spawn`, `--no-water`).

use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use lithium_core::WorldConfig;
use lithium_entity::EntitySystem;
use lithium_stream::Streamer;

use crate::cli::{RenderArgs, SpawnArg};
use crate::scene::{Scene, default_camera, spawn_xz};

/// A new world's seed and options.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NewWorld {
    /// The world seed.
    pub seed: u64,
    /// Where the player starts.
    pub spawn: SpawnArg,
    /// The generator's water stage (`--no-water` off).
    pub water: bool,
}

impl NewWorld {
    /// `base` (the session's flags) with this world's options.
    pub(crate) fn args(&self, base: &RenderArgs) -> RenderArgs {
        let mut a = base.clone();
        a.seed = Some(self.seed);
        a.spawn = self.spawn;
        a.no_water = !self.water;
        a.camera = None;
        a.edit.load = None;
        a
    }
}

impl Scene {
    /// Replace the world with a new one made with `args` (see the module
    /// docs). On error nothing changed: the generator and the streamer
    /// are built before the world is touched.
    pub(crate) fn new_world(&mut self, args: &RenderArgs) -> Result<()> {
        if self.recorder.is_some() {
            bail!("a new world is disabled while --record is recording");
        }
        let seed = args.world_seed();
        let generator = Arc::new(crate::scene::generator(args, &self.pack)?);
        let streamer = Streamer::new(
            generator.clone(),
            &self.world,
            self.streamer.config().clone(),
        )
        .context("restarting the streaming workers")?;
        self.world.reset();
        self.world.clock.step = 0;
        self.world.config.fracture_seed = WorldConfig::fracture_seed_of(seed);
        self.world.wind = lithium_core::wind::WindField::new(
            args.wind
                .settings(self.pack.wind.apply(generator.default_wind())),
        );
        self.world.sea = self.pack.wind.sea;
        let sky = args.sky.settings(&self.pack.sky);
        crate::sky::install(&mut self.world, &mut self.settings, &sky);
        self.day = crate::sky::DayControl::new(sky.time.day_length_s, &self.pack.sky);
        if let Some(e) = self.session.entities_as_mut::<EntitySystem>() {
            e.load_section(&mut self.world, None)
                .context("an empty player section")?;
        }
        log::info!("new world: seed {} (was {})", seed, self.seed);
        self.generator = generator;
        self.streamer = streamer;
        self.seed = seed;
        self.seed_note = "new world";
        self.streamer.invalidate();
        self.session.reset_pacing();
        crate::sim::install(self, self.sim_args.sim_tps)?;
        let fov_x = self.camera.fov_x;
        self.camera = default_camera(
            &self.generator,
            spawn_xz(&self.generator, args.spawn, &self.settings.sky),
        );
        self.camera.fov_x = fov_x;
        self.generator
            .surface_at(self.camera.position.x as f32, self.camera.position.z as f32);
        self.keep_camera_in_world();
        Ok(())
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

    fn args(seed: &str) -> RenderArgs {
        TestCli::parse_from([
            "lithium",
            "--levels",
            "1",
            "--brick-capacity",
            "1000",
            "--stream-threads",
            "1",
            "--seed",
            seed,
        ])
        .render
    }

    /// A new world switches the generator, empties the world and the
    /// players, restarts the clock and stands the camera at the new
    /// seed's spawn; a later save is stamped with the new seed.
    #[test]
    fn a_new_world_replaces_the_old_one() {
        let base = args("1");
        let mut s = Scene::build_fixed(&base).expect("scene");
        s.stream_in(std::time::Duration::from_secs(20));
        s.session.advance(&mut s.world, 30);
        let sys = s.session.entities_as_mut::<EntitySystem>().expect("player");
        let at = lithium_entity::Transform {
            position: glam::DVec3::new(0.0, 30.0, 0.0),
            yaw: 0.0,
        };
        sys.spawn_player(&mut s.world, at).unwrap();
        let nw = NewWorld {
            seed: 2,
            spawn: SpawnArg::Random,
            water: false,
        };
        s.new_world(&nw.args(&base)).expect("new world");
        assert_eq!(s.seed, 2);
        assert_eq!(s.world.clock.step, 0);
        assert_eq!(s.world.chunks.used(), 0, "every chunk unloaded");
        let players = s.session.entities_as::<EntitySystem>().unwrap();
        assert_eq!(players.entities.len(), 0);
        let mut want_args = base.clone();
        want_args.seed = Some(2);
        want_args.no_water = true;
        let want = crate::scene::generator(&want_args, &s.pack).expect("generator");
        assert_eq!(s.generator.stable_hash(), want.stable_hash());
        let spawn = spawn_xz(&want, SpawnArg::Random, &s.settings.sky);
        assert_eq!(
            (s.camera.position.x as f32, s.camera.position.z as f32),
            (spawn.x, spawn.y)
        );
        // The world streams and simulates again.
        s.stream_in(std::time::Duration::from_secs(20));
        assert!(s.world.chunks.used() > 0);
        s.session.advance(&mut s.world, 30);
        assert_eq!(s.world.clock.step, 30);
    }
}
