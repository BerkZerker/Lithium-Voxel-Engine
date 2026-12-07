//! The glider (gliding wings; `docs/systems/characters.md` "Gliding"):
//! Space while falling opens them, Space again or Ctrl closes them, Shift
//! held thrusts along the nose. The flight is a wing with lift and drag
//! from its angle of attack (a stall past `stall_deg`), flown through the
//! world's wind, with an attitude the controls turn at a rate: the camera
//! shows that attitude, roll included. Three steerings ([`Steering`])
//! read the same input differently. Runs inside the [`crate::Walker`]'s
//! step, so a replay glides the same path.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use glam::{DVec3, Quat, Vec3};
use lithium_core::clock::STEPS_PER_SECOND;
use lithium_core::sweep::{SweepOptions, sweep_aabb};
use serde::Deserialize;

use crate::player::{Control, DT, PlayerInput, PlayerState};
use crate::walker::{in_liquid, push};

/// How the player steers the glider (the A/B panel's "glider steering").
/// Every input carries it, so a replay steers the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Steering {
    /// The mouse aims and the glider banks and pitches to follow it; A
    /// and D bank harder, W and S pitch.
    #[default]
    Aim,
    /// A and D roll and the bank turns; mouse Y, W and S pitch.
    Bank,
    /// The mouse is a stick (X rolls, Y pitches); A and D yaw (the
    /// rudder), W and S pitch.
    Stick,
}

impl Steering {
    /// Every steering, in the A/B panel's order.
    pub const ALL: [Self; 3] = [Self::Aim, Self::Bank, Self::Stick];

    /// Display name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Aim => "mouse aims",
            Self::Bank => "A/D bank",
            Self::Stick => "mouse stick",
        }
    }

    pub(crate) fn bits(self) -> u8 {
        self as u8
    }

    pub(crate) fn from_bits(b: u8) -> Option<Self> {
        Self::ALL.get(b as usize).copied()
    }
}

/// The glider's numbers (`player.toml`'s `[glider]`). The wing follows
/// from the first four: a 10:1 glide at 18 m/s that stalls below 9 m/s
/// dives to about 80 m/s.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GliderParams {
    /// Best glide ratio: distance flown over height lost.
    pub glide_ratio: f32,
    /// Airspeed of the best glide, m/s.
    pub best_mps: f32,
    /// Slowest airspeed that holds level flight (the stall), m/s.
    pub stall_mps: f32,
    /// Angle of attack at the stall, degrees.
    pub stall_deg: f32,
    /// Thrust of the boost (Shift held) along the nose, m/s^2.
    pub boost_mps2: f32,
    /// Airspeed along the nose where the boost's thrust has faded to
    /// nothing (full until 10 m/s under it), m/s.
    pub boost_top_mps: f32,
    /// Speed into a surface, along its normal, that closes the wings
    /// (slower hits slide along it), m/s.
    pub crash_mps: f32,
    /// Fastest roll at the best glide speed, degrees per second.
    pub roll_dps: f32,
    /// Fastest yaw from the rudder (stick steering), degrees per second.
    pub rudder_dps: f32,
    /// Steepest bank the aim steering flies, degrees.
    pub max_bank_deg: f32,
    /// Time constant of the controls' response, s.
    pub response_s: f32,
    /// Time constant of the horizontal speed kept after the wings close
    /// (the falling body's drag), s.
    pub carry_tau_s: f32,
    /// The camera's shake in a 10 m/s wind at the best glide speed,
    /// radians (0: none); a stronger wind shakes no more. Presentation
    /// only: the app's camera reads it, the flight never does, so it is
    /// not in [`GliderParams::to_array`] (the tune command's payload).
    pub shake_rad: f32,
}

/// Largest [`GliderParams::shake_rad`].
pub const MAX_GLIDER_SHAKE_RAD: f32 = 0.05;

impl Default for GliderParams {
    fn default() -> Self {
        Self {
            glide_ratio: 10.0,
            best_mps: 18.0,
            stall_mps: 9.0,
            stall_deg: 14.0,
            boost_mps2: 30.0,
            boost_top_mps: 45.0,
            crash_mps: 12.0,
            roll_dps: 150.0,
            rudder_dps: 40.0,
            max_bank_deg: 60.0,
            response_s: 0.08,
            carry_tau_s: 1.5,
            shake_rad: 0.006,
        }
    }
}

impl GliderParams {
    /// Every number, in declaration order (the tune command's payload).
    pub fn to_array(&self) -> [f32; 12] {
        [
            self.glide_ratio,
            self.best_mps,
            self.stall_mps,
            self.stall_deg,
            self.boost_mps2,
            self.boost_top_mps,
            self.crash_mps,
            self.roll_dps,
            self.rudder_dps,
            self.max_bank_deg,
            self.response_s,
            self.carry_tau_s,
        ]
    }

    /// [`GliderParams::to_array`] read back (the shake the default's).
    pub fn from_array(a: [f32; 12]) -> Self {
        let [
            glide_ratio,
            best_mps,
            stall_mps,
            stall_deg,
            boost_mps2,
            boost_top_mps,
            crash_mps,
            roll_dps,
            rudder_dps,
            max_bank_deg,
            response_s,
            carry_tau_s,
        ] = a;
        Self {
            glide_ratio,
            best_mps,
            stall_mps,
            stall_deg,
            boost_mps2,
            boost_top_mps,
            crash_mps,
            roll_dps,
            rudder_dps,
            max_bank_deg,
            response_s,
            carry_tau_s,
            ..Self::default()
        }
    }

    /// Refuse numbers that cannot fly.
    pub fn validate(&self) -> Result<(), String> {
        if self.to_array().iter().any(|v| !(v.is_finite() && *v > 0.0)) {
            return Err("glider numbers must be finite and positive".into());
        }
        if self.glide_ratio <= 1.0 {
            return Err("glider glide_ratio must be over 1".into());
        }
        if self.stall_mps >= self.best_mps {
            return Err("glider stall_mps must be under best_mps".into());
        }
        if !(2.0..=40.0).contains(&self.stall_deg) {
            return Err("glider stall_deg must be 2 to 40".into());
        }
        if !(0.0..=MAX_GLIDER_SHAKE_RAD).contains(&self.shake_rad) {
            return Err(format!(
                "glider shake_rad must be 0 to {MAX_GLIDER_SHAKE_RAD}"
            ));
        }
        Ok(())
    }
}

/// The glider's state: simulation state, saved with the player and
/// hashed (characters-math §3).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GliderState {
    /// The wings are open.
    pub open: bool,
    /// Body to world: the nose is -z, the back +y, the right wing +x.
    pub attitude: Quat,
    /// The attitude before the last step (presentation interpolates; not
    /// hashed).
    pub previous_attitude: Quat,
    /// Body angular velocity, rad/s: x pitches up, y yaws left, z rolls
    /// left.
    pub spin: Vec3,
    /// Velocity while open, m/s.
    pub velocity: Vec3,
    /// Horizontal velocity kept after the wings closed in the air, m/s
    /// (it fades with `carry_tau_s` and stops on the ground).
    pub carry: Vec3,
    /// Space (1) at the last step, for presses.
    pub held: u8,
}

/// Lift coefficient at the stall.
const CL_MAX: f32 = 1.4;
/// Past the stall the lift falls to a flat plate's over this, radians.
const STALL_FALL: f32 = 8.0 * PI / 180.0;
/// Drag coefficient of air across the body (sideslip).
const SIDE_DRAG: f32 = 0.6;
/// Below this airspeed the wing gives nothing, m/s.
const MIN_AIR: f32 = 0.05;
/// Fastest the glider moves, m/s.
const MAX_SPEED: f32 = 150.0;
/// How hard the pitch chases its angle of attack, 1/s.
const PITCH_GAIN: f32 = 10.0;
/// Fastest pitch, rad/s.
const PITCH_MAX: f32 = 2.0;
/// How hard the nose turns into the airflow, 1/s.
const YAW_GAIN: f32 = 6.0;
/// Full pitch up: this past the stall angle, radians.
const PULL_PAST_STALL: f32 = 4.0 * PI / 180.0;
/// Full pitch down: this under the trim angle, radians.
const PUSH_UNDER_TRIM: f32 = 8.0 * PI / 180.0;
/// The boost thrusts fully until this under its top speed, then fades
/// to nothing at it, m/s.
const BOOST_FADE_MPS: f32 = 10.0;
/// W and S as a share of full pitch.
const KEY_PITCH: f32 = 0.6;
/// Aim steering: bank per radian of heading error.
const AIM_BANK_GAIN: f32 = 1.1;
/// Aim steering: roll rate per radian of bank error, 1/s.
const AIM_ROLL_GAIN: f32 = 6.0;
/// Aim steering: pitch command per radian of pitch error.
const AIM_PITCH_GAIN: f32 = 2.5;
/// Aim steering: the bank A and D add, radians.
const AIM_EXTRA_BANK: f32 = 20.0 * PI / 180.0;

/// The wing that `p` describes under gravity `g`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wing {
    /// Lift coefficient per radian of angle of attack (attached flow).
    slope: f32,
    /// Stall angle, radians.
    stall: f32,
    /// Zero-lift drag coefficient.
    cd0: f32,
    /// Induced drag factor: `cd0 + k * cl^2`.
    k: f32,
    /// Acceleration per coefficient per (m/s)^2: `rho S / 2m`.
    unit: f32,
    /// Angle of attack of the best glide, radians.
    trim: f32,
}

impl Wing {
    pub(crate) fn new(p: &GliderParams, g: f32) -> Self {
        let cl_best = CL_MAX * (p.stall_mps / p.best_mps).powi(2);
        let cd0 = cl_best / (2.0 * p.glide_ratio);
        let stall = p.stall_deg.to_radians();
        let slope = CL_MAX / stall;
        Self {
            slope,
            stall,
            cd0,
            k: cd0 / (cl_best * cl_best),
            unit: g / (p.best_mps * p.best_mps * cl_best),
            trim: cl_best / slope,
        }
    }

    /// Lift and drag coefficients at angle of attack `alpha` (radians):
    /// linear lift to the stall, then a flat plate's.
    pub(crate) fn coefficients(&self, alpha: f32) -> (f32, f32) {
        let a = alpha.abs().min(PI - alpha.abs());
        let attached = (a * self.slope).min(CL_MAX);
        let plate = 0.9 * (2.0 * a).sin();
        let t = ((a - self.stall) / STALL_FALL).clamp(0.0, 1.0);
        let stalled = t * t * (3.0 - 2.0 * t);
        let cl = (attached + (plate - attached) * stalled) * alpha.signum();
        let cd = self.cd0 + self.k * cl * cl + stalled * 1.2 * a.sin().powi(2);
        (cl, cd)
    }
}

/// Whether Space was pressed since the last step (and remember whether
/// it is held for the next).
pub(crate) fn space_pressed(player: &mut PlayerState) -> bool {
    let up = player.input.up;
    let pressed = up && player.glider.held & 1 == 0;
    player.glider.held = up as u8;
    pressed
}

/// Whether a Space press opens the wings: walking, in the air, falling,
/// not swimming.
pub(crate) fn can_open(player: &PlayerState) -> bool {
    !player.glider.open
        && player.body.is_some()
        && !player.on_ground
        && !player.in_liquid
        && player.vertical_speed < 0.0
}

/// Open the wings facing the look, moving as the body moved.
pub(crate) fn open(player: &mut PlayerState) {
    let i = player.input;
    let g = &mut player.glider;
    g.open = true;
    g.attitude = Quat::from_rotation_y(i.yaw) * Quat::from_rotation_x(i.pitch);
    g.previous_attitude = g.attitude;
    g.spin = Vec3::ZERO;
    g.velocity = Vec3::new(player.velocity.x, player.vertical_speed, player.velocity.z);
    g.carry = Vec3::ZERO;
}

/// Close the wings: the body falls on with the glider's speed (its
/// horizontal part as `carry`), or with none after a crash.
pub(crate) fn close(player: &mut PlayerState, crashed: bool) {
    let g = &mut player.glider;
    g.open = false;
    g.spin = Vec3::ZERO;
    if crashed {
        g.carry = Vec3::ZERO;
        player.vertical_speed = g.velocity.y.min(0.0);
    } else {
        g.carry = Vec3::new(g.velocity.x, 0.0, g.velocity.z);
        player.vertical_speed = g.velocity.y;
    }
    g.velocity = Vec3::ZERO;
}

/// The walker's air drag on `carry` for one step; gone on the ground or
/// in a liquid, and along an axis a wall stopped.
pub(crate) fn fade_carry(player: &mut PlayerState, tau_s: f32, blocked: [bool; 3]) {
    let c = &mut player.glider.carry;
    if player.on_ground || player.in_liquid {
        *c = Vec3::ZERO;
        return;
    }
    *c *= (-DT / tau_s).exp();
    for (axis, stop) in blocked.into_iter().enumerate() {
        if stop {
            c[axis] = 0.0;
        }
    }
}

fn wrap_pi(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

/// The pilot's commands from the input: pitch in [-1, 1] (+ nose up),
/// roll rate and rudder yaw rate, rad/s (+ left).
fn controls(p: &GliderParams, i: &PlayerInput, q: Quat) -> (f32, f32, f32) {
    let (nose, up, right) = (q * Vec3::NEG_Z, q * Vec3::Y, q * Vec3::X);
    let keys = -(i.forward as f32) * KEY_PITCH;
    let stick_x = i.stick[0] as f32 / 127.0;
    let stick_y = i.stick[1] as f32 / 127.0;
    let roll_max = p.roll_dps.to_radians();
    match i.steering {
        Steering::Aim => {
            let turn = if nose.x.hypot(nose.z) > 0.05 {
                wrap_pi(i.yaw - (-nose.x).atan2(-nose.z))
            } else {
                0.0
            };
            let max_bank = p.max_bank_deg.to_radians();
            let want =
                (AIM_BANK_GAIN * turn).clamp(-max_bank, max_bank) - i.right as f32 * AIM_EXTRA_BANK;
            let bank = right.y.atan2(up.y);
            let roll = (AIM_ROLL_GAIN * wrap_pi(want - bank)).clamp(-roll_max, roll_max);
            let pitch = nose.y.clamp(-1.0, 1.0).asin();
            let cmd = AIM_PITCH_GAIN * (i.pitch.clamp(-FRAC_PI_2, FRAC_PI_2) - pitch) + keys;
            (cmd.clamp(-1.0, 1.0), roll, 0.0)
        }
        Steering::Bank => (
            (stick_y + keys).clamp(-1.0, 1.0),
            -(i.right as f32) * roll_max,
            0.0,
        ),
        Steering::Stick => (
            (stick_y + keys).clamp(-1.0, 1.0),
            -stick_x * roll_max,
            -(i.right as f32) * p.rudder_dps.to_radians(),
        ),
    }
}

/// One step of flight in free air for `s` under gravity `g`, in wind
/// `wind`: the controls turn the attitude at a rate the airspeed lends
/// them; gravity, the wing's lift and drag in the relative wind and the
/// boost (Shift held) change the velocity.
pub(crate) fn fly(
    s: &mut GliderState,
    p: &GliderParams,
    g: f32,
    i: &PlayerInput,
    wind: Vec3,
    boost: bool,
) {
    let wing = Wing::new(p, g);
    let air = s.velocity - wind;
    let speed = air.length();
    let q = s.attitude;
    let (nose, up, right) = (q * Vec3::NEG_Z, q * Vec3::Y, q * Vec3::X);
    let (alpha, side) = if speed > MIN_AIR {
        ((-air.dot(up)).atan2(air.dot(nose)), air.dot(right) / speed)
    } else {
        (0.0, 0.0)
    };

    let (pitch, roll, rudder) = controls(p, i, q);
    let alpha_target = if pitch >= 0.0 {
        wing.trim + pitch * (wing.stall + PULL_PAST_STALL - wing.trim)
    } else {
        wing.trim + pitch * (wing.trim + PUSH_UNDER_TRIM)
    };
    let authority = (speed / p.best_mps).clamp(0.2, 1.3);
    let target = Vec3::new(
        (PITCH_GAIN * (alpha_target - alpha)).clamp(-PITCH_MAX, PITCH_MAX),
        rudder - YAW_GAIN * side.clamp(-1.0, 1.0).asin(),
        roll,
    ) * authority;
    s.spin += (target - s.spin) * (1.0 - (-DT / p.response_s).exp());
    s.attitude = (q * Quat::from_scaled_axis(s.spin * DT)).normalize();

    let mut accel = Vec3::NEG_Y * g;
    if speed > MIN_AIR {
        let dir = air / speed;
        let (cl, cd) = wing.coefficients(alpha);
        let cd = cd + SIDE_DRAG * side * side;
        let lift = (up - dir * up.dot(dir)).normalize_or_zero();
        accel += (lift * cl - dir * cd) * wing.unit * speed * speed;
    }
    if boost {
        let fade = ((p.boost_top_mps - air.dot(nose)) / BOOST_FADE_MPS).clamp(0.0, 1.0);
        accel += nose * (p.boost_mps2 * fade);
    }
    s.velocity = (s.velocity + accel * DT).clamp_length_max(MAX_SPEED);
}

/// One step with the wings open: [`fly`] in the world's wind, then the
/// box sweeps through the voxels: a hit slides along the surface; a hit
/// faster than `crash_mps` into it, landing or water closes the wings.
/// Holds still while a level 0 chunk the move touches is not loaded.
pub(crate) fn glide(c: &mut Control<'_>, boost: bool) {
    let p = c.config.glider;
    let walker = c.config.walker;
    let Some(body) = c.player.body else {
        close(c.player, false);
        return;
    };
    let mut s = c.player.glider;
    s.previous_attitude = s.attitude;
    let time_s = c.world.clock.step as f64 / STEPS_PER_SECOND as f64;
    let chest = c.transform.position + DVec3::Y * (walker.eye_m as f64 * 0.5);
    let wind = c.world.wind.sample(chest, time_s);
    fly(
        &mut s,
        &p,
        walker.gravity_mps2,
        &c.player.input,
        wind,
        boost,
    );

    let motion = s.velocity * DT;
    let options = SweepOptions {
        step_height: 0.0,
        objects: true,
    };
    if sweep_aabb(c.world, body, motion, options, c.sweep).is_err() {
        c.player.glider.previous_attitude = c.player.glider.attitude;
        return;
    }
    let landed = c.sweep.landed(motion);
    let mut crashed = false;
    for axis in 0..3 {
        if c.sweep.blocked[axis] {
            crashed |= s.velocity[axis].abs() > p.crash_mps;
            s.velocity[axis] = 0.0;
        }
    }
    let b = c.sweep.aabb.reanchored();
    c.player.body = Some(b);
    c.player.on_ground = landed;
    c.player.in_liquid = in_liquid(c.world, &b);
    c.player.vertical_speed = s.velocity.y;
    c.transform.position = b.feet_world();
    c.player.glider = s;
    push(c, motion / DT, walker.push_n);
    if landed || crashed || c.player.in_liquid {
        close(c.player, crashed);
    }
}

#[cfg(test)]
mod tests;
