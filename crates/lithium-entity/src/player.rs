//! The player as an entity (unit c, characters.md §4): the per-step input
//! a player sends ([`PlayerInput`], recorded as the
//! `lithium.player_input` command), the movement state it drives
//! ([`PlayerState`], saved and hashed), and the [`Controller`] that turns
//! one into the other, looked up by name in a [`ControllerRegistry`] so a
//! game can replace it. The default is [`Walker`]: walking with gravity,
//! jumps, step climbing and object pushes as a box swept through the
//! voxels, swimming in liquids, and free flight.
//!
//! The controller runs inside the entity step at the fixed physics step
//! (1/120 s), in the authority and in a replay alike, so a recorded
//! session walks the same path bit for bit. The camera is presentation:
//! the app puts it at the eye, interpolated between steps.

use std::collections::BTreeMap;
use std::f32::consts::TAU;
use std::sync::Arc;

use glam::{DVec3, Quat, Vec3};
use lithium_core::World;
use lithium_core::clock::STEPS_PER_SECOND;
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::sweep::{Aabb, Sweep};
use serde::Deserialize;

use crate::config::PlayerConfig;
use crate::glider::{GliderState, Steering};
use crate::store::Transform;
use crate::walker::Walker;

/// Name of the input command.
pub const PLAYER_INPUT: &str = "lithium.player_input";
/// Name of the default controller.
pub const WALKER: &str = "walker";

pub(crate) const DT: f32 = 1.0 / STEPS_PER_SECOND as f32;
pub(crate) const VPM: f32 = VOXELS_PER_METER as f32;
const ANGLE_SCALE: f32 = 65536.0 / TAU;
/// Bytes of a `lithium.player_input` payload.
const PAYLOAD_LEN: usize = 17;

/// How the player moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MoveMode {
    /// On foot (swimming in a liquid).
    #[default]
    Walk,
    /// Free flight through everything.
    Fly,
}

/// What a player holds down and where it looks, as one step's input.
/// Angles are quantised to 2^-16 turns ([`PlayerInput::quantised`]), as
/// the command carries them, so the authority moves by the same numbers
/// a replay reads.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlayerInput {
    /// Forward minus back: -1, 0 or 1.
    pub forward: i8,
    /// Right minus left: -1, 0 or 1.
    pub right: i8,
    /// Space: jump, rise in a liquid, climb in flight.
    pub up: bool,
    /// Ctrl: dive in a liquid, sink in flight.
    pub down: bool,
    /// Shift.
    pub sprint: bool,
    /// Walking or flying.
    pub mode: MoveMode,
    /// Look heading, radians (the camera's yaw: 0 looks along -z).
    pub yaw: f32,
    /// Look pitch, radians (+ up).
    pub pitch: f32,
    /// How the glider reads the input.
    pub steering: Steering,
    /// The mouse as a stick for the glider (x right, y up), -127..=127.
    pub stick: [i8; 2],
}

fn quantise_angle(a: f32) -> i32 {
    (a.rem_euclid(TAU) * ANGLE_SCALE).round() as i32 & 0xffff
}

fn angle(q: i32) -> f32 {
    q as f32 / ANGLE_SCALE
}

fn signed_angle(q: i32) -> f32 {
    let q = if q >= 0x8000 { q - 0x10000 } else { q };
    angle(q)
}

impl PlayerInput {
    /// The input as the command carries it: axes clamped to -1..=1,
    /// angles rounded to 2^-16 turns (yaw in [0, 2π), pitch in (-π, π]).
    pub fn quantised(self) -> Self {
        Self {
            forward: self.forward.clamp(-1, 1),
            right: self.right.clamp(-1, 1),
            stick: self.stick.map(|v| v.max(-127)),
            yaw: angle(quantise_angle(self.yaw)),
            pitch: signed_angle(quantise_angle(self.pitch)),
            ..self
        }
    }

    /// The command payload for entity `serial`: the serial, a flags byte
    /// (up, down, sprint, fly, two bits of steering), the two axes, the
    /// two angles and the stick.
    pub fn encode(&self, serial: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(PAYLOAD_LEN);
        out.extend_from_slice(&serial.to_le_bytes());
        let flags = self.up as u8
            | (self.down as u8) << 1
            | (self.sprint as u8) << 2
            | ((self.mode == MoveMode::Fly) as u8) << 3
            | self.steering.bits() << 4;
        out.push(flags);
        out.push(self.forward.clamp(-1, 1) as u8);
        out.push(self.right.clamp(-1, 1) as u8);
        out.extend_from_slice(&(quantise_angle(self.yaw) as u16).to_le_bytes());
        out.extend_from_slice(&(quantise_angle(self.pitch) as u16).to_le_bytes());
        out.extend(self.stick.map(|v| v.max(-127) as u8));
        out
    }

    /// Read a payload: the entity serial and the (quantised) input.
    pub fn decode(bytes: &[u8]) -> Option<(u64, Self)> {
        if bytes.len() != PAYLOAD_LEN {
            return None;
        }
        let serial = u64::from_le_bytes(bytes[..8].try_into().ok()?);
        let flags = bytes[8];
        if flags > 0x3f {
            return None;
        }
        let steering = Steering::from_bits(flags >> 4)?;
        let stick = |b: u8| (b as i8 != i8::MIN).then_some(b as i8);
        let axis = |b: u8| match b as i8 {
            v @ -1..=1 => Some(v),
            _ => None,
        };
        let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]) as i32;
        Some((
            serial,
            Self {
                forward: axis(bytes[9])?,
                right: axis(bytes[10])?,
                up: flags & 1 != 0,
                down: flags & 2 != 0,
                sprint: flags & 4 != 0,
                mode: if flags & 8 != 0 {
                    MoveMode::Fly
                } else {
                    MoveMode::Walk
                },
                yaw: angle(u16_at(11)),
                pitch: signed_angle(u16_at(13)),
                steering,
                stick: [stick(bytes[15])?, stick(bytes[16])?],
            },
        ))
    }

    /// The look direction (unit).
    pub fn look(&self) -> Vec3 {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch) * Vec3::NEG_Z
    }
}

/// A player's movement state: simulation state, saved with the entity
/// and hashed (characters-math §3).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PlayerState {
    /// The input last received (it holds until the next command).
    pub input: PlayerInput,
    /// The mode the body moves in (follows the input's at each step).
    pub mode: MoveMode,
    /// The walking box, anchored (None while flying, or until the first
    /// walking step puts it down).
    pub body: Option<Aabb>,
    /// Vertical speed, m/s (walking and swimming).
    pub vertical_speed: f32,
    /// The feet rested on a voxel or an object at the last step.
    pub on_ground: bool,
    /// The box's chest was in a liquid at the last step (swimming).
    pub in_liquid: bool,
    /// The water's velocity carrying the swimmer, m/s: eased toward the
    /// flow's and the waves' at the chest, fading once out of the water.
    pub water: Vec3,
    /// Velocity over the last step, m/s.
    pub velocity: Vec3,
    /// The feet before the last step (presentation interpolates between
    /// it and the transform; not hashed).
    pub previous: DVec3,
    /// The glider (walking only).
    pub glider: GliderState,
    /// The object it carries, if any (`crate::carry`; changed only by
    /// the `lithium.carry_object` command).
    pub holding: crate::carry::Holding,
}

impl PlayerState {
    /// A player standing at `feet`.
    pub fn new(feet: DVec3) -> Self {
        Self {
            previous: feet,
            ..Default::default()
        }
    }
}

/// The [`Walker`]'s numbers (`player.toml`'s `[walker]`): the default
/// walking, swimming and flying feel.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WalkerParams {
    /// Walking speed, m/s.
    pub speed_mps: f32,
    /// Sprint multiplier.
    pub sprint_factor: f32,
    /// Take-off speed of a jump, m/s.
    pub jump_mps: f32,
    /// Gravity, m/s^2.
    pub gravity_mps2: f32,
    /// Fastest fall, m/s.
    pub max_fall_mps: f32,
    /// Highest automatic step, metres (whole voxels).
    pub step_m: f32,
    /// Eye height over the feet, metres (the first-person camera).
    pub eye_m: f32,
    /// Most force the player pushes objects with, N (0 never pushes).
    pub push_n: f32,
    /// Mass, kg: standing on an object, the player weighs on it (mass
    /// times 9.81 m/s^2 at the contact). 0 weighs nothing.
    pub mass_kg: f32,
    /// Flying speed, m/s.
    pub fly_mps: f32,
    /// Flying sprint multiplier.
    pub fly_sprint_factor: f32,
    /// Swimming speed, m/s.
    pub swim_mps: f32,
    /// Rising (Space) and diving (Ctrl) speed in a liquid, m/s.
    pub swim_up_mps: f32,
    /// Sinking speed in a liquid with neither held, m/s (buoyancy just
    /// short of floating).
    pub sink_mps: f32,
    /// Time constant of the vertical speed in a liquid (its drag), s:
    /// also how fast the water's own motion takes a swimmer along.
    pub swim_tau_s: f32,
    /// The share of the water's velocity (a river's flow, the waves'
    /// motion) that carries a swimmer (0: none; 1: all of it).
    pub water_carry: f32,
}

impl Default for WalkerParams {
    fn default() -> Self {
        Self {
            speed_mps: 4.5,
            sprint_factor: 2.0,
            jump_mps: 6.5,
            gravity_mps2: 20.0,
            max_fall_mps: 50.0,
            step_m: 0.5,
            eye_m: 1.62,
            push_n: 2000.0,
            mass_kg: 75.0,
            fly_mps: 6.0,
            fly_sprint_factor: 6.0,
            swim_mps: 2.5,
            swim_up_mps: 2.5,
            sink_mps: 0.4,
            swim_tau_s: 0.25,
            water_carry: 1.0,
        }
    }
}

impl WalkerParams {
    /// Refuse numbers that cannot move a body sensibly.
    pub fn validate(&self) -> Result<(), String> {
        let all = [
            self.speed_mps,
            self.sprint_factor,
            self.jump_mps,
            self.gravity_mps2,
            self.max_fall_mps,
            self.step_m,
            self.eye_m,
            self.push_n,
            self.mass_kg,
            self.fly_mps,
            self.fly_sprint_factor,
            self.swim_mps,
            self.swim_up_mps,
            self.sink_mps,
            self.water_carry,
        ];
        if all.iter().any(|v| !(v.is_finite() && *v >= 0.0)) {
            return Err("walker numbers must be finite and not negative".into());
        }
        if !(self.swim_tau_s.is_finite() && self.swim_tau_s > 0.0) {
            return Err("walker swim_tau_s must be positive".into());
        }
        Ok(())
    }

    /// The step height in whole voxels.
    pub fn step_voxels(&self) -> i32 {
        (self.step_m * VPM).floor() as i32
    }
}

/// What a [`Controller`] works on for one player at one step.
pub struct Control<'a> {
    /// The world the entity reads, at this step.
    pub world: &'a World,
    /// What it pushes on objects this step (the session applies them).
    pub pushes: &'a mut Vec<lithium_core::session::Push>,
    /// The entity's transform: the feet and the body's heading.
    pub transform: &'a mut Transform,
    /// Its movement state.
    pub player: &'a mut PlayerState,
    /// The pack's player (the box, the walker's numbers `walker`).
    pub config: &'a PlayerConfig,
    /// The entity's serial.
    pub serial: u64,
    /// Scratch for sweeps (reused, so a step allocates nothing).
    pub sweep: &'a mut Sweep,
}

/// Turns a player's input into motion at each physics step. A game
/// registers its own (wall climbing, vehicles, a different feel) and
/// names it in `player.toml` (`controller = "NAME"`).
pub trait Controller: Send + Sync {
    /// Advance one physics step (1/120 s): move `c.transform` from
    /// `c.player.input`, update `c.player`. Must depend only on its
    /// arguments (it runs in the authority and every replay).
    fn step(&self, c: &mut Control<'_>);
}

/// Controllers by name (`walker` built in).
#[derive(Clone)]
pub struct ControllerRegistry {
    by_name: BTreeMap<String, Arc<dyn Controller>>,
}

impl Default for ControllerRegistry {
    fn default() -> Self {
        let mut r = Self {
            by_name: BTreeMap::new(),
        };
        r.register(WALKER, Arc::new(Walker));
        r
    }
}

impl std::fmt::Debug for ControllerRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.by_name.keys()).finish()
    }
}

impl ControllerRegistry {
    /// Add or replace controller `name`.
    pub fn register(&mut self, name: &str, controller: Arc<dyn Controller>) {
        self.by_name.insert(name.to_string(), controller);
    }

    /// Controller `name`.
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Controller>> {
        self.by_name.get(name)
    }
}

#[cfg(test)]
mod tests;
