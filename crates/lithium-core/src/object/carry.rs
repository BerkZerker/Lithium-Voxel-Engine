//! Carrying objects (`docs/systems/objects-physics.md`, "Carrying"): a
//! player holds an object in front of its eye, throws it or drops it.
//!
//! Who holds what is the players' state (`lithium-entity`, the
//! `lithium.carry_object` command): at every step a carrying player puts
//! a [`Push::Hold`] with the point in front of its eye, and letting go a
//! [`Push::Release`] with the launch velocity. The session applies them
//! at that step before physics ([`World::apply_push`]), so the object is
//! driven by the same numbers in the authority, a replay and every peer.
//!
//! The drive is a velocity servo, not a teleport: each step the object's
//! velocity is set toward the one that closes the gap to the target in
//! [`CARRY_TAU_S`] (at most [`CARRY_MAX_SPEED_M_S`], the change at most
//! [`CARRY_MAX_ACCEL_M_S2`] over a step), gravity cancelled, its spin
//! damped. Contacts are solved after it as usual, so a held object
//! pushes other objects, stops at walls and slides over the ground. A
//! held object never falls asleep, so it is never stamped.
//!
//! Which objects may be carried, and how hard a throw is, is the
//! authority's choice ([`CarrySettings`], `tools.toml` `[carry]`): the
//! command carries the distance and the throw speed, so a replay needs
//! no settings.

use glam::{DVec3, Vec3};
use serde::{Deserialize, Serialize};

use super::VoxelObject;
use crate::clock::STEP_SECONDS;
use crate::consts::VOXELS_PER_METER;
use crate::session::Push;
use crate::world::World;

/// Time constant of the drive closing the gap to the target, seconds.
pub const CARRY_TAU_S: f32 = 0.06;
/// Fastest the drive moves a held object, m/s.
pub const CARRY_MAX_SPEED_M_S: f32 = 15.0;
/// Largest velocity change the drive makes per second, m/s^2 (on top of
/// cancelling gravity).
pub const CARRY_MAX_ACCEL_M_S2: f32 = 120.0;
/// Time constant of a held object's spin dying away, seconds.
pub const CARRY_SPIN_TAU_S: f32 = 0.1;

/// `tools.toml` `[carry]`: what the objects item may carry and how it
/// throws (the authority's choice; the commands carry the results).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CarrySettings {
    /// Heaviest object that can be carried, kg.
    pub max_mass_kg: f32,
    /// Longest side of an object that can be carried, metres.
    pub max_size_m: f32,
    /// Gap between the eye and a held object's near side, metres (its
    /// centre is held half its longest side further).
    pub gap_m: f32,
    /// Kinetic energy a throw gives, joules: a light object flies fast, a
    /// heavy one is shoved.
    pub throw_energy_j: f32,
    /// Slowest throw, m/s.
    pub min_throw_m_s: f32,
    /// Fastest throw, m/s.
    pub max_throw_m_s: f32,
}

impl Default for CarrySettings {
    fn default() -> Self {
        Self {
            max_mass_kg: 6000.0,
            max_size_m: 3.0,
            gap_m: 1.0,
            throw_energy_j: 6000.0,
            min_throw_m_s: 3.0,
            max_throw_m_s: 20.0,
        }
    }
}

/// Why an object cannot be carried.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CarryRefusal {
    /// Heavier than [`CarrySettings::max_mass_kg`] (its mass, kg).
    TooHeavy(f32),
    /// Longer than [`CarrySettings::max_size_m`] (its longest side, m).
    TooLarge(f32),
}

impl std::fmt::Display for CarryRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CarryRefusal::TooHeavy(kg) => write!(f, "too heavy to carry ({kg:.0} kg)"),
            CarryRefusal::TooLarge(m) => write!(f, "too large to carry ({m:.1} m)"),
        }
    }
}

impl CarrySettings {
    /// Whether every number is usable.
    pub fn check(&self) -> Result<(), String> {
        let all = [
            self.max_mass_kg,
            self.max_size_m,
            self.gap_m,
            self.throw_energy_j,
            self.min_throw_m_s,
            self.max_throw_m_s,
        ];
        if !all.iter().all(|v| v.is_finite() && *v >= 0.0) {
            return Err("carry numbers must be finite and not negative".into());
        }
        if self.min_throw_m_s > self.max_throw_m_s {
            return Err("carry: min_throw_m_s above max_throw_m_s".into());
        }
        Ok(())
    }

    /// Whether `o` may be carried.
    pub fn allows(&self, o: &VoxelObject) -> Result<(), CarryRefusal> {
        let size = longest_side_m(o);
        if size > self.max_size_m {
            return Err(CarryRefusal::TooLarge(size));
        }
        if o.mass > self.max_mass_kg {
            return Err(CarryRefusal::TooHeavy(o.mass));
        }
        Ok(())
    }

    /// How far in front of the eye `o`'s centre is held, metres.
    pub fn distance_m(&self, o: &VoxelObject) -> f32 {
        self.gap_m + 0.5 * longest_side_m(o)
    }

    /// The speed a throw gives an object of `mass_kg`, m/s: the throw's
    /// energy as its speed, within the limits.
    pub fn throw_speed(&self, mass_kg: f32) -> f32 {
        let v = (2.0 * self.throw_energy_j / mass_kg.max(1e-3)).sqrt();
        v.clamp(self.min_throw_m_s, self.max_throw_m_s)
    }
}

/// The longest side of `o`'s solid voxels, metres.
pub fn longest_side_m(o: &VoxelObject) -> f32 {
    let size = (o.shape.local_max - o.shape.local_min).as_vec3() / VOXELS_PER_METER as f32;
    size.max_element()
}

/// The velocity the drive gives an object at `position` moving at
/// `velocity` held toward `target`, before physics adds `gravity` over
/// the step (see the module docs).
pub fn drive_velocity(position: DVec3, velocity: Vec3, target: DVec3, gravity: Vec3) -> Vec3 {
    let dt = STEP_SECONDS;
    let gap = (target - position).as_vec3();
    let want = (gap / CARRY_TAU_S).clamp_length_max(CARRY_MAX_SPEED_M_S);
    // Physics adds gravity * dt after this: start that much above.
    let change = (want - velocity).clamp_length_max(CARRY_MAX_ACCEL_M_S2 * dt) - gravity * dt;
    velocity + change
}

impl World {
    /// Apply what a player did to an object in this step ([`Push`]; the
    /// session calls it before physics, with physics' `gravity`).
    /// Objects that are gone (or parked outside the window) are skipped.
    pub fn apply_push(&mut self, push: &Push, gravity: Vec3) {
        match *push {
            Push::Impulse {
                serial,
                impulse,
                point,
            } => {
                self.apply_impulse(serial, impulse, point);
            }
            Push::Hold { serial, target } => {
                if self.drive_carried(serial, target, gravity) {
                    self.carried.push((serial, target));
                }
            }
            Push::Release { serial, velocity } => self.release_carried(serial, velocity),
        }
    }

    /// Drive object `serial` toward `target` for this step (awake, spin
    /// damped); false when there is no such object.
    fn drive_carried(&mut self, serial: u64, target: DVec3, gravity: Vec3) -> bool {
        let Some(o) = self
            .objects
            .find(serial)
            .and_then(|id| self.objects.get_mut(id))
        else {
            return false;
        };
        o.state.velocity = drive_velocity(o.state.position, o.state.velocity, target, gravity);
        o.state.angular_velocity *= 1.0 / (1.0 + STEP_SECONDS / CARRY_SPIN_TAU_S);
        o.sleeping = false;
        o.still_steps = 0;
        o.rest_steps = 0;
        true
    }

    /// Let go of object `serial` with `velocity` (m/s; zero drops it at
    /// rest): it falls under gravity from here.
    fn release_carried(&mut self, serial: u64, velocity: Vec3) {
        let Some(o) = self
            .objects
            .find(serial)
            .and_then(|id| self.objects.get_mut(id))
        else {
            return;
        };
        o.state.velocity = velocity;
        o.sleeping = false;
        o.still_steps = 0;
        o.rest_steps = 0;
    }

    /// Where the last step held carried object `serial` (presentation).
    pub fn carry_target(&self, serial: u64) -> Option<DVec3> {
        self.carried
            .iter()
            .find(|(s, _)| *s == serial)
            .map(|(_, t)| *t)
    }
}
