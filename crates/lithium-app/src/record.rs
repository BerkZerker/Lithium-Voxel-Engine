//! `--record`, `--replay` and `--sim-checksum` (ARCHITECTURE §4.5
//! "Commands"): write the session's command log to a file, play one back
//! into a fresh world and check that it ends in the same state.
//!
//! A recording holds the generator seed, the commands with the steps they applied
//! at, the *anchor track* (where the camera, and with it the level windows, was
//! whenever its level 0 chunk changed), the *load track* (every change of the
//! loaded level 0 set, by step: `lithium_core::residency`) and the state hash at
//! the end (`lithium_core::command::codec::Recording`). A replay anchors the
//! simulation along the anchor track, moves level 0's window at the steps the
//! load track says it moved (streaming everything in, offscreen, blocking), and
//! steps a replaying `Session` through the recorded steps, its world answering
//! "is this chunk loaded?" from the load track. So the player, objects and the
//! tick simulation hold still wherever the original run had not streamed in yet,
//! and the replay matches however far the original's streaming got.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use glam::{DVec3, IVec3, UVec3};
use lithium_core::command::codec::Recording;
use lithium_core::coords::world_to_chunk;
use lithium_core::object::physics::PhysicsReport;
use lithium_core::{Anchor, SaveIdentity, Session, World};

use crate::scene::Scene;

/// Collects the anchor track while the world's log records.
#[derive(Debug)]
pub(crate) struct Recorder {
    path: PathBuf,
    start_step: u64,
    start_day: lithium_core::DayCycle,
    wind: lithium_core::WindSettings,
    sea: lithium_core::sea::SeaSettings,
    anchors: Vec<(u64, Anchor)>,
    /// Level 0's window ([`Recording::level0_window`]).
    window: UVec3,
    /// The level 0 chunk and radius of the last note.
    last: Option<(IVec3, f32)>,
}

impl Recorder {
    /// Start recording `world`'s commands; the file is written by
    /// [`Recorder::finish`].
    pub(crate) fn start(world: &mut World, path: &Path) -> Self {
        world.log.start();
        world.residency.record();
        log::info!(
            "recording commands to {} from step {}",
            path.display(),
            world.clock.step
        );
        Self {
            path: path.to_path_buf(),
            start_step: world.clock.step,
            start_day: world.clock.day,
            wind: world.wind.settings,
            sea: world.sea,
            anchors: Vec::new(),
            window: world.levels[0].dims,
            last: None,
        }
    }

    /// Note where the windows are centred now (the camera), with
    /// `radius` (metres; a replay waits for the terrain within it), if
    /// its level 0 chunk or the radius changed since the last note.
    pub(crate) fn note_anchor(&mut self, world: &World, pos: DVec3, radius: f32) {
        let chunk = world_to_chunk(pos.as_vec3(), 0);
        if self.last != Some((chunk, radius)) {
            self.last = Some((chunk, radius));
            self.anchors
                .push((world.clock.step, Anchor::new(pos, radius)));
        }
    }

    /// Stop recording and write the file: seed, identity (generator
    /// pipeline hash and content pack), log, anchors, load track, the
    /// custom command table and the state hash now.
    pub(crate) fn finish(self, world: &mut World, seed: u64, id: &SaveIdentity) -> Result<()> {
        world.log.stop();
        let residency = world.residency.take_recording();
        let rec = Recording {
            seed,
            generator_version: lithium_gen::GENERATOR_VERSION,
            terrain_hash: id.terrain_hash,
            pack_name: id.pack_name.clone(),
            pack_version: id.pack_version.clone(),
            custom_commands: world.commands.table(),
            patterns: world.patterns.table(),
            level0_window: self.window,
            start_step: self.start_step,
            day: self.start_day,
            wind: Some(self.wind),
            sea: Some(self.sea),
            end_step: world.clock.step,
            end_hash: Some(world.state_hash()),
            anchors: self.anchors,
            residency,
            commands: world.log.take(),
        };
        rec.save(&self.path)
            .with_context(|| format!("writing {}", self.path.display()))?;
        println!(
            "recorded {} commands over steps {}..{} to {} (state hash {:#018x})",
            rec.commands.len(),
            rec.start_step,
            rec.end_step,
            self.path.display(),
            rec.end_hash.unwrap_or(0)
        );
        Ok(())
    }
}

/// Install a recording's wind and sea in `world` (none: the run's stay).
fn apply_wind(world: &mut World, rec: &Recording) {
    if let Some(wind) = rec.wind {
        world.wind.settings = wind;
    }
    if let Some(sea) = rec.sea {
        world.sea = sea;
    }
}

/// Print and clear the step hashes the session collected
/// (`--sim-checksum`).
pub(crate) fn print_step_hashes(session: &mut Session) {
    for (step, hash) in session.step_hashes.drain(..) {
        println!("step {step} hash {hash:#018x}");
    }
}

/// `--replay PATH` (offscreen): play the recording into the scene's
/// fresh world, then put the camera back where it was. Fails if the
/// seed differs, a replayed command is refused, or the final state hash
/// differs from the recorded one.
pub(crate) fn replay(
    scene: &mut Scene,
    path: &Path,
    checksum: bool,
    timeout: Duration,
) -> Result<()> {
    let rec = Recording::load(path).map_err(|e| match e {
        lithium_core::SaveError::UnsupportedVersion(v) => anyhow::anyhow!(
            "{} is recording format {v}; this build reads only format {} (record it again)",
            path.display(),
            lithium_core::command::codec::RECORDING_VERSION
        ),
        e => anyhow::Error::new(e).context(format!("reading {}", path.display())),
    })?;
    if rec.seed != scene.seed {
        bail!(
            "{} was recorded with --seed {} (this run uses {})",
            path.display(),
            rec.seed,
            scene.seed
        );
    }
    // A recording replays only into the world it was made in (no shims).
    let id = scene.identity(scene.seed);
    if rec.generator_version != lithium_gen::GENERATOR_VERSION
        || rec.terrain_hash != id.terrain_hash
    {
        bail!(
            "{} was recorded with generator version {} and terrain {:#018x}; this run has {} and {:#018x}",
            path.display(),
            rec.generator_version,
            rec.terrain_hash,
            lithium_gen::GENERATOR_VERSION,
            id.terrain_hash
        );
    }
    if (rec.pack_name.as_str(), rec.pack_version.as_str())
        != (id.pack_name.as_str(), id.pack_version.as_str())
    {
        bail!(
            "{} was recorded with content pack {:?} {:?}; this run uses {:?} {:?}",
            path.display(),
            rec.pack_name,
            rec.pack_version,
            id.pack_name,
            id.pack_version
        );
    }
    // The simulation runs in level 0's window (widened by the simulation
    // margin): another window simulates another world.
    let window = scene.world.levels[0].dims;
    let first = rec.level0_window;
    if first != window {
        bail!(
            "{} was recorded with a level 0 window of {first} chunks; this run has {window} (use the same --lod-window and --sim-distance)",
            path.display(),
        );
    }
    let mut rec = rec;
    scene
        .world
        .commands
        .map_recorded(&rec.custom_commands, &mut rec.commands)
        .map_err(|name| {
            anyhow::anyhow!(
                "{} uses custom command {name}, which this run lacks",
                path.display()
            )
        })?;
    scene
        .world
        .patterns
        .map_recorded(&rec.patterns, &mut rec.commands)
        .map_err(|name| {
            anyhow::anyhow!(
                "{} uses placement pattern {name}, which this run lacks",
                path.display()
            )
        })?;
    // The recording's session settings.
    scene.world.config.fracture_seed = lithium_core::WorldConfig::fracture_seed_of(rec.seed);
    let render_camera = scene.camera;
    let commands = rec.commands.len();
    scene.world.clock = lithium_core::WorldClock {
        step: rec.start_step,
        day: rec.day,
    };
    // The recording's wind, not the flags'.
    apply_wind(&mut scene.world, &rec);
    // Loaded where the original was loaded, not where this replay's
    // blocking streaming got.
    scene
        .world
        .residency
        .replay(std::mem::take(&mut rec.residency.changes));
    let mut session = Session::replay(scene.session.physics.settings, rec.commands);
    session.hash_steps = checksum;
    // The tick simulation and the characters replay too (their motion
    // is state, not in the log).
    session.ticks = scene.session.ticks.take();
    session.entities = scene.session.entities.take();
    let mut anchors = rec.anchors.iter().peekable();
    let mut moves = rec.residency.windows.iter().peekable();
    let mut anchor = None;
    let mut report = PhysicsReport::default();
    // The anchors anchor the simulation; level 0's window moves (and the
    // terrain streams in) at the steps the recording's window moved.
    let mut follow = |scene: &mut Scene, session: &mut Session, step: u64| -> Result<()> {
        while let Some((_, a)) = anchors.next_if(|(s, _)| *s <= step) {
            anchor = Some(*a);
            if let Some(sim) = session.ticks_as_mut::<lithium_sim::Simulation>() {
                sim.set_anchors(&[*a]);
            }
        }
        while let Some(&(s, origin)) = moves.next_if(|(s, _)| *s <= step) {
            let dims = scene.world.levels[0].dims;
            let centre = origin + (dims / 2).as_ivec3();
            let chunk_m = f64::from(lithium_core::consts::CHUNK_SIZE)
                / f64::from(lithium_core::consts::VOXELS_PER_METER);
            scene.camera.position = (centre.as_dvec3() + 0.5) * chunk_m;
            scene.stream_in(timeout);
            // Streaming anchored the simulation at the camera.
            if let (Some(a), Some(sim)) =
                (anchor, session.ticks_as_mut::<lithium_sim::Simulation>())
            {
                sim.set_anchors(&[a]);
            }
            let now = scene.world.levels[0].origin;
            if now != origin {
                bail!(
                    "replay: at step {s} level 0's window is at {now}, the recording's at {origin}"
                );
            }
        }
        Ok(())
    };
    let (mut unmet_steps, mut unmet_most) = (0, 0);
    for step in rec.start_step..rec.end_step {
        follow(scene, &mut session, step)?;
        session.step(&mut scene.world, &mut report);
        let unmet = scene.world.residency.unmet(&scene.world);
        if unmet > 0 {
            if unmet_steps == 0 {
                log::warn!(
                    "replay: step {step}: {unmet} chunks the recording had loaded are not loaded here"
                );
            }
            unmet_steps += 1;
            unmet_most = unmet_most.max(unmet);
        }
        if checksum {
            print_step_hashes(&mut session);
        }
    }
    follow(scene, &mut session, rec.end_step)?;
    session.apply_due(&mut scene.world);
    scene.world.residency = Default::default();
    scene.session.ticks = session.ticks.take();
    scene.session.entities = session.entities.take();
    let hash = scene.world.state_hash();
    let matches = rec.end_hash.is_none_or(|h| h == hash);
    println!(
        "replayed {commands} commands over steps {}..{}: state hash {hash:#018x}, recorded {}{}",
        rec.start_step,
        rec.end_step,
        rec.end_hash
            .map_or_else(|| "none".to_string(), |h| format!("{h:#018x}")),
        if matches { " (match)" } else { " (MISMATCH)" }
    );
    if unmet_steps > 0 {
        println!(
            "replay: at {unmet_steps} steps chunks the recording had loaded were not loaded here (at most {unmet_most})"
        );
    }
    if session.replay_errors > 0 {
        bail!("{} replayed commands were refused", session.replay_errors);
    }
    if !matches {
        bail!("the replay ended in a different state than the recording");
    }
    scene.camera = render_camera;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::WindSettings;
    use lithium_core::config::WorldConfig;

    fn wind(direction_deg: f32) -> WindSettings {
        WindSettings {
            direction_deg,
            speed: 6.0,
            gust: 2.0,
            ..Default::default()
        }
    }

    /// A distance changed in the A/B panel is noted where the camera
    /// stands, so a replay changes it at the same step.
    #[test]
    fn a_new_distance_is_noted_without_moving() {
        let mut world = World::new(WorldConfig::default());
        let mut r = Recorder::start(&mut world, Path::new("unwritten.rec"));
        let pos = DVec3::new(1.0, 2.0, 3.0);
        for radius in [48.0, 48.0, 32.0] {
            r.note_anchor(&world, pos, radius);
        }
        let radii: Vec<f32> = r.anchors.iter().map(|(_, a)| a.radius).collect();
        assert_eq!(radii, [48.0, 32.0]);
    }

    /// A recording made under one wind replays under it, whatever wind the
    /// replay's flags gave.
    #[test]
    fn replay_takes_the_recorded_wind() {
        let mut recorded = World::new(WorldConfig::default());
        recorded.wind.settings = wind(90.0);
        let rec = Recording {
            wind: Some(recorded.wind.settings),
            ..Default::default()
        };
        let mut replay = World::new(WorldConfig::default());
        replay.wind.settings = wind(270.0);
        apply_wind(&mut replay, &rec);
        assert_eq!(replay.wind.settings, wind(90.0));
        assert_eq!(replay.wind.prevailing(), recorded.wind.prevailing());

        // A recording without a wind keeps the run's wind.
        apply_wind(&mut replay, &Recording::default());
        assert_eq!(replay.wind.settings, wind(90.0));
    }
}
