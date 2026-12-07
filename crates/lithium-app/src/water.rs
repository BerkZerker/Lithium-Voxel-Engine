//! The water CLI flags (`docs/systems/water.md`): `--water-steps` and
//! `--water-set` override the pack's `[water]` settings and the core's
//! fluid settings (`crate::water_core`), `--water-report` runs the core's
//! reference dam break on 1, 2, 4 and 8 threads without a window or GPU
//! and prints its 600-tick digest (cross-platform determinism check), and
//! `--water-spray` / `--water-spray-cap` configure the spray look.

use anyhow::{Result, bail};
use clap::Args;
use lithium_sim::water::WaterConfig;

/// Water flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Args)]
pub struct WaterArgs {
    /// The water core's water steps per second (a divisor of 120 from 5;
    /// its default is 30).
    #[arg(long)]
    pub water_steps: Option<u32>,
    /// Override one field of the pack's `[water]` table, `NAME=VALUE`
    /// (repeatable; the names of `rules.toml`, e.g.
    /// `blast_reach_cm=150`), or with `fluid.NAME=VALUE` one of the
    /// core's water settings (e.g. `fluid.cfl_per_mille=500`).
    #[arg(long, value_name = "NAME=VALUE")]
    pub water_set: Vec<String>,
    /// Run the water core's reference dam break on 1, 2, 4 and 8 threads,
    /// print its 600-tick digest and timings, and exit (no window, no
    /// GPU).
    #[arg(long)]
    pub water_report: bool,
    /// Offscreen with `--simulate`: print the moving water each world
    /// second (bodies, tiles, streams, ms per tick), the slowest ticks by
    /// stage and when it came to rest, then exit without rendering (no
    /// GPU).
    #[arg(long)]
    pub water_trace: bool,
    /// The water's GPU visual spray: `on` (the default) or `off`.
    #[arg(long, default_value = "on", value_parser = parse_on_off, action = clap::ArgAction::Set)]
    pub water_spray: bool,
    /// Drops the GPU spray keeps alive at most (its ring's slots, 8192 to
    /// 40960). Default 40960.
    #[arg(long)]
    pub water_spray_cap: Option<u32>,
}

fn parse_on_off(s: &str) -> Result<bool, String> {
    match s {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("{s:?}: on or off")),
    }
}

/// The walker's ripple rings (presentation only): one where the body
/// crosses a liquid surface each time it has moved [`RING_STRIDE_M`].
#[derive(Debug, Default)]
pub(crate) struct PlayerRings {
    /// Where the last ring started (metres) and the rings (x, z in
    /// voxels, start time, strength).
    last: Option<glam::DVec3>,
    rings: std::collections::VecDeque<lithium_render::renderer::WaveRing>,
}

/// Distance the walker moves between rings, metres.
const RING_STRIDE_M: f64 = 0.4;
/// Walker rings kept.
const PLAYER_RINGS: usize = 8;
/// Body height searched for a liquid surface, metres (`walk::HEIGHT`).
const BODY_M: f64 = 1.8;

impl PlayerRings {
    /// Note the walker's feet at `feet` (metres) at wave time `time`.
    fn update(&mut self, world: &lithium_core::World, feet: glam::DVec3, time: f64) {
        let vpm = lithium_core::consts::VOXELS_PER_METER as f64;
        if self.last.is_some_and(|l| l.distance(feet) < RING_STRIDE_M) {
            return;
        }
        let base = (feet * vpm).floor().as_ivec3();
        let top = (BODY_M * vpm) as i32;
        let liquid = |y: i32| {
            let m = world.get_voxel(0, glam::IVec3::new(base.x, base.y + y, base.z));
            m != 0 && world.materials.flows(m)
        };
        if !(0..top).any(|y| liquid(y) && !liquid(y + 1)) {
            self.last = None;
            return;
        }
        if self.last.is_none() {
            self.last = Some(feet);
            return;
        }
        self.last = Some(feet);
        if self.rings.len() == PLAYER_RINGS {
            self.rings.pop_front();
        }
        self.rings.push_back(lithium_render::renderer::WaveRing {
            centre: glam::DVec2::new(base.x as f64 + 0.5, base.z as f64 + 0.5),
            start: time,
            strength: 0.5,
        });
    }
}

/// `c` with the `[water]` field `name` set to `value` (TOML syntax).
fn set_field(c: WaterConfig, assignment: &str) -> Result<WaterConfig> {
    let Some((name, value)) = assignment.split_once('=') else {
        bail!("--water-set {assignment:?}: expected NAME=VALUE");
    };
    let mut table = toml::Table::try_from(c)?;
    let value: toml::Value = toml::from_str::<toml::Table>(&format!("v = {}", value.trim()))
        .map_err(|e| anyhow::anyhow!("--water-set {assignment:?}: {e}"))?
        .remove("v")
        .ok_or_else(|| anyhow::anyhow!("--water-set {assignment:?}: no value"))?;
    let name = name.trim();
    if !table.contains_key(name) {
        bail!("--water-set: no water setting {name:?}");
    }
    table.insert(name.to_string(), value);
    table
        .try_into()
        .map_err(|e| anyhow::anyhow!("--water-set {assignment:?}: {e}"))
}

impl WaterArgs {
    /// `base` with the `--water-set` overrides of `[water]` fields and
    /// `--water-steps` and the `fluid.` entries over the pack's `[water.fluid]`
    /// settings.
    pub(crate) fn apply(&self, base: WaterConfig) -> Result<WaterConfig> {
        let mut c = base;
        // `fluid.` entries are the core's settings (`fluid_params`).
        for a in self
            .water_set
            .iter()
            .filter(|a| !a.starts_with(crate::water_core::FLUID))
        {
            c = set_field(c, a)?;
        }
        c.fluid = self.fluid_params(c.fluid)?;
        Ok(c)
    }
}

/// `--water-report`: the core's reference dam break on 1, 2, 4 and 8
/// threads.
pub(crate) fn report(args: &WaterArgs) -> Result<()> {
    crate::water_core::report(args)
}

/// Hand this frame's water and particles to the renderer (presentation
/// only): the simulation's moving water voxels and spray events, the
/// particles (remnants, leaves, dust) flown `dt` seconds
/// (`crate::particles`), and the still-water waves at presentation time
/// `time_s`.
pub(crate) fn present(
    scene: &mut crate::scene::Scene,
    renderer: &mut lithium_render::renderer::Renderer,
    dt: f32,
    time_s: f64,
    feet: Option<glam::DVec3>,
) {
    scene.water_live.write_renderer(renderer);
    if let Some(f) = feet {
        scene.player_rings.update(&scene.world, f, time_s);
    }
    let input = renderer.water_input();
    let camera = scene.camera.position;
    input.anchor = lithium_core::particle::presentation_anchor(camera);
    let (session, world, particles) = (&mut scene.session, &mut scene.world, &mut scene.particles);
    let live = &mut scene.water_live;
    let waves = &mut input.waves;
    waves.ripples.clear();
    waves.waves = true;
    waves.rings = true;
    // The world's sea at this frame's hold (`wind.toml` `[sea]`): the
    // parameters the simulation's sea takes for the same steps, so the
    // waves drawn are the ones that push. The white of the crests follows
    // the sea's wind, the storms without the slow cycle.
    let step = lithium_core::wind::step_of(time_s);
    waves.sea = world
        .sea
        .params(&world.wind, lithium_core::sea::Sea::hold_of(step));
    waves.wind = world.wind.sea_speed(time_s);
    waves.time = time_s;
    // A camera in a trough stands in voxels the world holds as water,
    // over the waves: the sea at the frame's time says so (the world's
    // own while the frame is in its hold, else the view's).
    let on_clock = lithium_core::sea::Sea::hold_of(step)
        == lithium_core::sea::Sea::hold_of(world.clock.step)
        && *world.waves.params() == waves.sea;
    if !on_clock {
        scene.view_sea.prepare_for(&waves.sea, step);
    }
    let sea = if on_clock {
        &world.waves
    } else {
        &scene.view_sea
    };
    waves.over_m = sea.trough_over(world, camera);
    match session.ticks_as_mut::<lithium_sim::Simulation>() {
        Some(s) => {
            live.sync_sim(s);
            s.water_present(&mut input.moving);
            // The GPU drops and white rings, on the world's clock (the core
            // runs in real time).
            input.spray_fresh =
                s.water_spray_events(&mut input.spray_seen, &mut input.spray_events);
            input.time_scale = 1.0;
            crate::particles::present(particles, world, camera, dt, time_s, &mut input.spray);
            let tick_s = s.state().config().steps_per_tick() as f64
                / lithium_core::clock::STEPS_PER_SECOND as f64;
            input.tick_s = tick_s;
            // Ring start times on the wave clock, so a ring's age is the
            // simulation's (the offscreen wave clock may hold still).
            let offset = time_s - world.clock.seconds();
            waves.ripples.extend(
                s.water()
                    .ripples()
                    .map(|r| lithium_render::renderer::WaveRing {
                        centre: glam::DVec2::new(r.pos.x, r.pos.z),
                        start: r.tick as f64 * tick_s + offset,
                        strength: r.strength,
                    }),
            );
        }
        None => {
            input.moving.clear();
            input.spray_events.clear();
            crate::particles::present(particles, world, camera, dt, time_s, &mut input.spray);
        }
    }
    let room = lithium_render::water::MAX_RIPPLES.saturating_sub(scene.player_rings.rings.len());
    if waves.ripples.len() > room {
        waves.ripples.drain(..waves.ripples.len() - room);
    }
    waves
        .ripples
        .extend(scene.player_rings.rings.iter().copied());
}
