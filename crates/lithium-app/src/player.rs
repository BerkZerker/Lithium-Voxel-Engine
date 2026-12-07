//! The player in the app (characters.md §8): the entity system
//! installed for the pack's `player.toml`, the player entity spawned
//! through the command when the session starts (or found in a loaded
//! save), its input sent as the `lithium.player_input` command whenever
//! the keys or the look change, and the camera placed from it each
//! frame: at the eye, interpolated between physics steps and eased over
//! steps up and down (the player's "step smoothing"). Walking,
//! swimming and flying are the entity's controller
//! (`lithium_entity::Walker`), so a recording replays the walk.

use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result};
use glam::{DVec3, IVec3, Vec3};
use lithium_core::World;
use lithium_core::command::CommandError;
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::materials::{FLAG_BLADE, FLAG_FOLIAGE};
use lithium_entity::command::{GLIDER_TUNE, glider_tune_payload};
use lithium_entity::player::PLAYER_INPUT;
use lithium_entity::{EntityId, EntitySystem, MoveMode, PlayerInput, PlayerState, Transform};

use crate::cli::DemoPlayer;
use crate::fly::FlyController;
use crate::glider::GliderView;
use crate::scene::Scene;

/// How far above a point the ground search starts, and how far down it
/// goes, metres.
const SEARCH_UP_M: f32 = 16.0;
const SEARCH_DOWN_M: f32 = 128.0;
/// Default time constant of the eye following a step up or down, seconds
/// (Settings > Camera "step smoothing").
pub(crate) const DEFAULT_EYE_SMOOTHING: f32 = 0.1;

/// Install the entity system for the pack's player in the session and
/// register its commands in the world (before the first step).
pub(crate) fn install(scene: &mut Scene) -> Result<()> {
    let system = EntitySystem::new(scene.pack.player.clone())?;
    system
        .register_commands(&mut scene.world)
        .context("registering the entity commands")?;
    scene.session.entities = Some(Box::new(system));
    Ok(())
}

/// The top of the first solid voxel of no plant or tree at or below `at`
/// (searched from 16 m above it), metres; `None` if none is loaded
/// within 128 m.
pub(crate) fn ground_below(world: &World, at: Vec3) -> Option<f64> {
    let vpm = VOXELS_PER_METER as f32;
    let mut v = ((at + Vec3::Y * SEARCH_UP_M) * vpm).floor().as_ivec3();
    let plant = FLAG_FOLIAGE | FLAG_BLADE;
    for _ in 0..((SEARCH_UP_M + SEARCH_DOWN_M) * vpm) as i32 {
        let m = world.get_voxel(0, v);
        if world.materials.solid(m) && world.materials.get(m).flags & plant == 0 {
            return Some((v.y + 1) as f64 / vpm as f64);
        }
        v -= IVec3::Y;
    }
    None
}

/// The player as the app sees it (presentation state; the entity is the
/// simulation's).
#[derive(Debug)]
pub(crate) struct PlayerView {
    /// The player entity, once spawned or found.
    pub id: Option<EntityId>,
    /// Time constant (s) of the eye height following a step up or down
    /// while walking on the ground; 0 snaps.
    pub eye_smoothing: f32,
    /// The input last sent (a new one is sent only when it changes).
    sent: Option<PlayerInput>,
    /// The eased eye height (world metres) last placed.
    eye: Option<f64>,
    /// The glider's mouse and camera.
    pub glider: GliderView,
    /// A client's prediction of this player (`crate::net`), used in place
    /// of the entity's confirmed state while set.
    pub predicted: Option<(PlayerState, Transform)>,
    /// The wind at the eye when the camera was last placed.
    wind: glam::Vec3,
    /// The feet at the player's last steps, for a camera placed behind
    /// the newest two.
    trail: Trail,
    /// The eye's height above the feet when the camera was last placed
    /// with the world.
    eye_above: f64,
    /// Whether the camera follows the trail (not a client's prediction).
    trailing: bool,
    /// What the simulation thread publishes of the player for frames
    /// drawn without the world ([`PlayerView::publisher`]).
    shown: Arc<Mutex<Shown>>,
}

/// The player's feet at the world's last step, published by the
/// simulation thread.
#[derive(Debug, Default)]
struct Shown {
    /// The player to publish (the frames set it).
    id: Option<EntityId>,
    /// The step and the feet there.
    at: Option<(u64, DVec3)>,
}

/// The feet at up to four of a player's last steps `(step, feet)`,
/// oldest first. The world's own state holds the last two; a camera
/// that shows a moment before them (the slack for a step that ran late,
/// `App::frame`) reads the older ones here.
#[derive(Debug, Clone, Copy, Default)]
struct Trail {
    at: [(u64, DVec3); 4],
    len: usize,
}

impl Trail {
    /// The feet at `step`, replacing what was noted for it and for any
    /// later step (a load went back).
    fn note(&mut self, step: u64, feet: DVec3) {
        while self.len > 0 && self.at[self.len - 1].0 >= step {
            self.len -= 1;
        }
        if self.len == self.at.len() {
            self.at.copy_within(1.., 0);
            self.len -= 1;
        }
        self.at[self.len] = (step, feet);
        self.len += 1;
    }

    /// The newest step noted.
    fn newest(&self) -> Option<u64> {
        self.at[..self.len].last().map(|s| s.0)
    }

    /// The feet `alpha` steps after the step before the newest (0: that
    /// step, 1 and more: the newest, below 0: older ones, as far as they
    /// are known), straight between the steps noted; `None` when empty.
    fn feet(&self, alpha: f64) -> Option<DVec3> {
        let at = &self.at[..self.len];
        let &(newest, position) = at.last()?;
        if alpha >= 1.0 {
            return Some(position);
        }
        // Steps relative to the one before the newest.
        let rel = |step: u64| 1.0 - (newest - step) as f64;
        for pair in at.windows(2).rev() {
            let (a, b) = (pair[0], pair[1]);
            if alpha >= rel(a.0) {
                let t = (alpha - rel(a.0)) / (rel(b.0) - rel(a.0));
                return Some(a.1.lerp(b.1, t));
            }
        }
        at.first().map(|s| s.1)
    }
}

impl Default for PlayerView {
    fn default() -> Self {
        Self {
            id: None,
            eye_smoothing: DEFAULT_EYE_SMOOTHING,
            sent: None,
            eye: None,
            glider: GliderView::default(),
            predicted: None,
            wind: glam::Vec3::ZERO,
            trail: Trail::default(),
            eye_above: 0.0,
            trailing: false,
            shown: Arc::default(),
        }
    }
}

impl PlayerView {
    /// A view whose eye eases over steps with time constant `seconds`.
    pub(crate) fn with_smoothing(seconds: f32) -> Self {
        Self {
            eye_smoothing: seconds,
            ..Self::default()
        }
    }

    /// Take over the player of a loaded save, or spawn one through the
    /// command with its feet `eye_m` below the camera (walking puts it on
    /// the ground at its first step; flying it hovers). Nothing for a
    /// pack without a player.
    pub(crate) fn attach(&mut self, scene: &mut Scene) -> Result<()> {
        self.sent = None;
        self.eye = None;
        self.trail = Trail::default();
        let camera = scene.camera;
        let world = &mut scene.world;
        let Some(sys) = scene.session.entities_as_mut::<EntitySystem>() else {
            self.id = None;
            return Ok(());
        };
        let eye_m = sys.config().walker.eye_m as f64;
        let found = sys.entities.players().next();
        self.id = match found {
            Some(id) => Some(id),
            None => {
                let at = Transform {
                    position: camera.position - DVec3::Y * eye_m,
                    yaw: (camera.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU),
                };
                let id = sys.spawn_player(world, at).context("spawning the player")?;
                log::info!("player entity {} at {:.2}", id.0, at.position);
                Some(id)
            }
        };
        Ok(())
    }

    /// The player's state and transform.
    pub(crate) fn state(&self, scene: &Scene) -> Option<(PlayerState, Transform)> {
        if self.predicted.is_some() {
            return self.predicted;
        }
        let sys = scene.session.entities_as::<EntitySystem>()?;
        let id = self.id?;
        Some((*sys.entities.player(id)?, *sys.entities.transform(id)?))
    }

    /// Where the feet are, and whether they are on the ground (walking).
    pub(crate) fn feet(&self, scene: &Scene) -> Option<(DVec3, bool)> {
        let (p, t) = self.state(scene)?;
        (p.mode == MoveMode::Walk).then_some((t.position, p.on_ground))
    }

    /// The walking body for the sound: feet, ground contact, speeds and
    /// the glider's airspeed.
    pub(crate) fn walker(&self, scene: &Scene) -> Option<lithium_audio::engine_events::Walker> {
        let (p, t) = self.state(scene)?;
        (p.mode == MoveMode::Walk).then_some(lithium_audio::engine_events::Walker {
            feet: t.position,
            on_ground: p.on_ground,
            speed: p.velocity.x.hypot(p.velocity.z),
            vertical_speed: p.velocity.y,
            airspeed: if p.glider.open {
                let time_s = crate::wind::presentation_time(&scene.world, scene.ahead);
                (p.glider.velocity - scene.world.wind.sample(t.position, time_s)).length()
            } else {
                0.0
            },
        })
    }

    /// Send the held keys and the camera's look as the player's input if
    /// they changed (applies from the player's next step on).
    pub(crate) fn send(&mut self, scene: &mut Scene, keys: &FlyController, walking: bool) {
        let live = scene.glider_live;
        if self.id.is_some() && live.tuned {
            scene.glider_live.tuned = false;
            let payload = glider_tune_payload(&live.params);
            if let Err(e) = issue_entity(scene, GLIDER_TUNE, payload) {
                log::warn!("glider tune: {e}");
            }
        }
        let (Some(id), Some(input)) = (self.id, self.input(scene, keys, walking)) else {
            return;
        };
        if self.sent == Some(input) {
            return;
        }
        match issue_entity(scene, PLAYER_INPUT, input.encode(id.0)) {
            Ok(()) => self.sent = Some(input),
            Err(e) => log::warn!("player input: {e}"),
        }
    }

    /// The held keys and the camera's look as the player's input
    /// (quantised); `None` without a player.
    pub(crate) fn input(
        &self,
        scene: &Scene,
        keys: &FlyController,
        walking: bool,
    ) -> Option<PlayerInput> {
        self.id?;
        let (forward, right, up, down, sprint) = keys.axes();
        let live = scene.glider_live;
        let (yaw, pitch) = match self.glider.open {
            Some(lithium_entity::Steering::Aim) => (self.glider.aim.x, self.glider.aim.y),
            _ => (scene.camera.yaw, scene.camera.pitch),
        };
        let input = PlayerInput {
            forward,
            right,
            up,
            down,
            sprint,
            mode: if walking {
                MoveMode::Walk
            } else {
                MoveMode::Fly
            },
            yaw,
            pitch,
            steering: live.steering,
            stick: self.glider.stick_input(),
        }
        .quantised();
        Some(input)
    }

    /// Put the camera at the player's eye for this frame: the feet
    /// `alpha` steps after the step before the world's last (0 to 1
    /// between the last two steps; below 0 a moment before them, from
    /// the trail), the eye height above them, eased over steps up and
    /// down by `dt` (seconds since the last frame) while walking on the
    /// ground and never more than one step behind. The camera's angles
    /// are the look. The world must be home.
    pub(crate) fn place_camera(&mut self, scene: &mut Scene, dt: f32, alpha: f64) {
        let Some((p, t)) = self.state(scene) else {
            return;
        };
        let Some(sys) = scene.session.entities_as::<EntitySystem>() else {
            return;
        };
        let walker = sys.config().walker;
        self.trailing = self.predicted.is_none();
        let feet = if self.trailing {
            let step = scene.world.clock.step;
            self.trail.note(step.saturating_sub(1), p.previous);
            self.trail.note(step, t.position);
            self.trail.feet(alpha).unwrap_or(t.position)
        } else {
            // A client's prediction is made for this frame, not a step.
            p.previous.lerp(t.position, alpha.clamp(0.0, 1.0))
        };
        lock(&self.shown).id = self.id;
        let rest = feet.y + walker.eye_m as f64;
        let lag = walker.step_m as f64;
        // Only a step on the ground eases: jumps, falls and flight follow
        // the feet, so the eye never trails a fall.
        let eye_y = match self.eye {
            Some(y) if self.eye_smoothing > 0.0 && p.mode == MoveMode::Walk && p.on_ground => {
                let k = 1.0 - (-(dt as f64) / self.eye_smoothing as f64).exp();
                (y + (rest - y) * k).clamp(rest - lag, rest + lag)
            }
            _ => rest,
        };
        self.eye = Some(eye_y);
        self.eye_above = eye_y - feet.y;
        scene.camera.position = DVec3::new(feet.x, eye_y, feet.z);
        let time_s = crate::wind::presentation_time(&scene.world, scene.ahead);
        self.wind = scene.world.wind.sample(scene.camera.position, time_s);
        let live = scene.glider_live;
        self.glider.place(
            &mut scene.camera,
            &p.glider,
            &live,
            self.wind,
            dt,
            alpha.clamp(0.0, 1.0) as f32,
        );
    }
}

impl PlayerView {
    /// What the simulation thread runs after its steps
    /// (`lithium_core::Host::start`): it publishes where the player
    /// stands, for [`PlayerView::follow_held`].
    pub(crate) fn publisher(
        &self,
    ) -> impl FnMut(&lithium_core::World, &lithium_core::Session) + Send + 'static {
        let shown = Arc::clone(&self.shown);
        move |world, session| {
            let mut shown = lock(&shown);
            shown.at = shown
                .id
                .and_then(|id| {
                    session
                        .entities_as::<EntitySystem>()?
                        .entities
                        .transform(id)
                })
                .map(|t| (world.clock.step, t.position));
        }
    }

    /// [`PlayerView::place_camera`] for a frame drawn without the world
    /// (a long step holds it): the camera goes on along the player's
    /// path as far as the simulation thread has published it. `step` is
    /// the world's last step and `alpha` as there.
    pub(crate) fn follow_held(
        &mut self,
        camera: &mut lithium_render::Camera,
        step: u64,
        alpha: f64,
    ) {
        if !self.trailing {
            return;
        }
        if let Some((at, feet)) = lock(&self.shown).at
            && self.trail.newest().is_some_and(|n| at > n)
        {
            self.trail.note(at, feet);
        }
        let Some(newest) = self.trail.newest() else {
            return;
        };
        // The trail may be a run of steps ahead of the beat read.
        let alpha = alpha - (newest as f64 - step as f64);
        if let Some(feet) = self.trail.feet(alpha) {
            camera.position = DVec3::new(feet.x, feet.y + self.eye_above, feet.z);
        }
    }
}

/// The published state, also after a panic elsewhere while it was held
/// (it is whole at every unlock).
fn lock(shown: &Mutex<Shown>) -> std::sync::MutexGuard<'_, Shown> {
    shown
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Issue entity command `name` (`payload`): it applies at the world's
/// current step, so the players take it in at their next one.
pub(crate) fn issue_entity(
    scene: &mut Scene,
    name: &'static str,
    payload: Vec<u8>,
) -> Result<(), CommandError> {
    let kind = scene
        .world
        .commands
        .command(name, payload)
        .ok_or(CommandError::Invalid("entity command not registered"))?;
    scene.world.issue(kind).map(|_| ())
}

#[cfg(test)]
mod tests;

/// The scripted input at `t` seconds for a camera heading `yaw`.
fn demo_input(mode: DemoPlayer, t: f32, yaw: f32) -> PlayerInput {
    // Looking a little down.
    let base = PlayerInput {
        yaw,
        pitch: -0.25,
        ..Default::default()
    };
    match mode {
        DemoPlayer::Stand => base,
        DemoPlayer::Walk => PlayerInput {
            forward: (t >= 0.3) as i8,
            up: (2.2..2.3).contains(&t),
            yaw: if t >= 1.5 { yaw + 0.5 } else { yaw },
            ..base
        },
        DemoPlayer::Glide => PlayerInput {
            up: (0.4..0.45).contains(&t),
            sprint: (0.6..0.65).contains(&t),
            right: -((0.8..1.1).contains(&t) as i8),
            steering: lithium_entity::Steering::Bank,
            pitch: -0.2,
            ..base
        },
        DemoPlayer::Fly => PlayerInput {
            mode: MoveMode::Fly,
            forward: (t >= 0.2) as i8,
            up: (1.2..1.8).contains(&t),
            pitch: 0.15,
            yaw: if t >= 1.8 { yaw + 0.6 } else { yaw },
            ..base
        },
    }
    .quantised()
}

/// `--demo-player`: spawn the player on the ground under the camera (in
/// the air at the camera for `fly` and `glide`), send the scripted inputs step by
/// step for `seconds`, then put the camera at its eye.
pub(crate) fn demo_player(scene: &mut Scene, mode: DemoPlayer, seconds: f32) -> Result<()> {
    let cam = scene.camera;
    if !matches!(mode, DemoPlayer::Fly | DemoPlayer::Glide) {
        let at = cam.position.as_vec3();
        let ground = ground_below(&scene.world, at)
            .with_context(|| format!("--demo-player: no ground under {at}"))?;
        let eye_m = scene
            .session
            .entities_as::<EntitySystem>()
            .map(|s| s.config().walker.eye_m)
            .context("--demo-player: the content pack has no player.toml")?;
        scene.camera.position.y = ground + eye_m as f64;
    }
    let mut view = PlayerView::default();
    view.attach(scene)?;
    let id = view
        .id
        .context("--demo-player: the content pack has no player.toml")?;
    let steps = lithium_core::clock::steps_from_seconds(seconds.max(0.0));
    let start = std::time::Instant::now();
    let mut sent = None;
    for k in 0..steps {
        let t = k as f32 / lithium_core::clock::STEPS_PER_SECOND as f32;
        let input = demo_input(mode, t, cam.yaw);
        if sent != Some(input) {
            let world = &mut scene.world;
            let sys = scene
                .session
                .entities_as_mut::<EntitySystem>()
                .context("entity system")?;
            sys.send_input(world, id, &input)
                .context("--demo-player: sending the input")?;
            sent = Some(input);
        }
        scene.session.advance(&mut scene.world, 1);
        scene.note_anchor();
    }
    let input = sent.unwrap_or_else(|| demo_input(mode, 0.0, cam.yaw));
    scene.camera.yaw = input.yaw;
    scene.camera.pitch = input.pitch;
    view.place_camera(scene, 0.0, 1.0);
    scene.keep_camera_in_world();
    if let Some((p, t)) = view.state(scene) {
        log::info!(
            "demo player: {steps} steps in {:.1} ms, feet {:.2}, {:?}, on ground {}",
            start.elapsed().as_secs_f64() * 1000.0,
            t.position,
            p.mode,
            p.on_ground
        );
    }
    Ok(())
}
