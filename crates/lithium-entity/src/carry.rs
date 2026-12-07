//! A player carrying an object (`docs/systems/objects-physics.md`,
//! "Carrying"; characters.md): the `lithium.carry_object` command picks an
//! object up, throws it or drops it, and while it is held every step of
//! the player puts a hold on it at the point in front of the eye
//! ([`Push::Hold`], driven by `lithium_core::object::carry`).
//!
//! What a player holds is its state ([`Holding`], in [`PlayerState`]:
//! saved and hashed), changed only by the command. The hold's target
//! comes from the player's own step (its feet, eye height and look), so a
//! replay and every peer drive the object along the same path. Objects
//! are named by their serial.

use glam::{DVec3, Quat, Vec3};
use lithium_core::World;
use lithium_core::command::CommandError;
use lithium_core::command::custom::{CommandHandler, Payload, PayloadReader};
use lithium_core::session::Push;

use crate::command::{Event, SharedState};
use crate::config::PlayerConfig;
use crate::player::PlayerState;
use crate::store::{EntityId, Transform};

/// Name of the carry command.
pub const CARRY_OBJECT: &str = "lithium.carry_object";

/// Fixed point of the distance and the speed in the command and the
/// state: 1/4096 m and 1/4096 m/s.
pub const CARRY_SCALE: f32 = 4096.0;
/// Farthest an object is held, metres.
pub const MAX_CARRY_DISTANCE_M: f32 = 16.0;
/// Fastest throw, m/s.
pub const MAX_THROW_M_S: f32 = 64.0;
/// The look's pitch is held within these while carrying, radians: an
/// object held at the feet would stand where the player stands.
const HOLD_PITCH: (f32, f32) = (-0.87, 1.22);

/// What a player holds (saved and hashed with the player).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Holding {
    /// Nothing.
    #[default]
    Nothing,
    /// Object `object`, its centre `distance` (1/4096 m) in front of the
    /// eye.
    Object {
        /// The object's serial.
        object: u64,
        /// 1/4096 m.
        distance: u32,
    },
    /// Letting go of `object` at the next step at `speed` (1/4096 m/s)
    /// along the look; 0 drops it at rest.
    Releasing {
        /// The object's serial.
        object: u64,
        /// 1/4096 m/s.
        speed: u32,
    },
}

impl Holding {
    /// The object held (or being let go of).
    pub fn object(&self) -> Option<u64> {
        match *self {
            Holding::Nothing => None,
            Holding::Object { object, .. } | Holding::Releasing { object, .. } => Some(object),
        }
    }
}

/// What `lithium.carry_object` asks of a player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CarryOrder {
    /// Pick up object `object` and hold it `distance_m` in front of the
    /// eye (replacing anything held).
    Hold {
        /// The object's serial.
        object: u64,
        /// Metres (quantised to 1/4096).
        distance_m: f32,
    },
    /// Let go of what is held at `speed_m_s` along the look (0: drop it
    /// at rest).
    Release {
        /// m/s (quantised to 1/4096).
        speed_m_s: f32,
    },
}

fn q(v: f32, max: f32) -> u32 {
    (v.clamp(0.0, max) * CARRY_SCALE).round() as u32
}

/// The payload of `lithium.carry_object`: the entity serial, the order
/// (0 hold, 1 release), the object serial (0 for a release) and the
/// distance or speed in 1/4096 units, as `u32`s.
pub fn carry_payload(entity: EntityId, order: CarryOrder) -> Vec<u8> {
    let (op, object, value) = match order {
        CarryOrder::Hold { object, distance_m } => (0, object, q(distance_m, MAX_CARRY_DISTANCE_M)),
        CarryOrder::Release { speed_m_s } => (1, 0, q(speed_m_s, MAX_THROW_M_S)),
    };
    Payload::new()
        .u32(entity.0 as u32)
        .u32((entity.0 >> 32) as u32)
        .u32(op)
        .u32(object as u32)
        .u32((object >> 32) as u32)
        .u32(value)
        .finish()
}

/// Read a payload: the entity and the order (values quantised).
pub fn decode_carry(payload: &[u8]) -> Result<(EntityId, Holding), CommandError> {
    let bad = CommandError::Invalid("carry_object payload");
    let mut r = PayloadReader::new(payload);
    let entity = r.u32()? as u64 | (r.u32()? as u64) << 32;
    let op = r.u32()?;
    let object = r.u32()? as u64 | (r.u32()? as u64) << 32;
    let value = r.u32()?;
    if !r.is_empty() {
        return Err(bad);
    }
    let order = match op {
        0 if value <= q(MAX_CARRY_DISTANCE_M, MAX_CARRY_DISTANCE_M) => Holding::Object {
            object,
            distance: value,
        },
        // A release names no object: it lets go of what is held.
        1 if object == 0 && value <= q(MAX_THROW_M_S, MAX_THROW_M_S) => Holding::Releasing {
            object: 0,
            speed: value,
        },
        _ => return Err(bad),
    };
    Ok((EntityId(entity), order))
}

/// `lithium.carry_object` (see the module docs).
pub struct CarryObjectHandler {
    shared: SharedState,
}

impl CarryObjectHandler {
    /// A handler queueing into `shared`.
    pub fn new(shared: SharedState) -> Self {
        Self { shared }
    }
}

impl CommandHandler for CarryObjectHandler {
    fn name(&self) -> &str {
        CARRY_OBJECT
    }

    fn apply(&self, _world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        queue_carry(&self.shared, payload)
    }
}

/// The handler's work, and `EntitySystem::queue`'s while the players run
/// ahead of the world.
pub(crate) fn queue_carry(shared: &SharedState, payload: &[u8]) -> Result<u64, CommandError> {
    let (id, order) = decode_carry(payload)?;
    let mut g = crate::command::lock(shared);
    if !g.live.contains(&id.0) {
        return Err(CommandError::Invalid("carry_object: no such entity"));
    }
    g.events.push(Event::Carry(id, order));
    Ok(id.0)
}

/// Take in a carry order: a hold replaces what is held; a release lets go
/// of the held object at the next step (nothing when nothing is held).
pub(crate) fn take_order(player: &mut PlayerState, order: Holding) {
    player.holding = match (order, player.holding) {
        (Holding::Object { .. }, _) => order,
        (Holding::Releasing { speed, .. }, Holding::Object { object, .. }) => {
            Holding::Releasing { object, speed }
        }
        (Holding::Releasing { .. }, held) => held,
        (Holding::Nothing, _) => Holding::Nothing,
    };
}

/// Where a player holds an object `distance_m` away: in front of the eye
/// along the look, its pitch kept off the feet ([`HOLD_PITCH`]).
pub fn hold_target(
    config: &PlayerConfig,
    transform: &Transform,
    player: &PlayerState,
    distance_m: f32,
) -> DVec3 {
    let eye = transform.position + DVec3::Y * config.walker.eye_m as f64;
    eye + (hold_look(player.input.yaw, player.input.pitch) * distance_m).as_dvec3()
}

/// The look a held object follows: the input's, its pitch clamped.
pub fn hold_look(yaw: f32, pitch: f32) -> Vec3 {
    let pitch = pitch.clamp(HOLD_PITCH.0, HOLD_PITCH.1);
    Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch) * Vec3::NEG_Z
}

/// After a player's step: its hold on what it carries, or the release.
pub(crate) fn step(
    config: &PlayerConfig,
    transform: &Transform,
    player: &mut PlayerState,
    pushes: &mut Vec<Push>,
) {
    match player.holding {
        Holding::Nothing => {}
        Holding::Object { object, distance } => pushes.push(Push::Hold {
            serial: object,
            target: hold_target(config, transform, player, distance as f32 / CARRY_SCALE),
        }),
        Holding::Releasing { object, speed } => {
            let look = player.input.look();
            pushes.push(Push::Release {
                serial: object,
                velocity: look * (speed as f32 / CARRY_SCALE),
            });
            player.holding = Holding::Nothing;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads_round_trip_and_refuse_junk() {
        let id = EntityId(1 << 40 | 3);
        let hold = carry_payload(
            id,
            CarryOrder::Hold {
                object: 1 << 33 | 9,
                distance_m: 1.75,
            },
        );
        assert_eq!(
            decode_carry(&hold).unwrap(),
            (
                id,
                Holding::Object {
                    object: 1 << 33 | 9,
                    distance: 7168
                }
            )
        );
        let throw = carry_payload(id, CarryOrder::Release { speed_m_s: 12.5 });
        assert_eq!(
            decode_carry(&throw).unwrap(),
            (
                id,
                Holding::Releasing {
                    object: 0,
                    speed: 51200
                }
            )
        );
        for n in 0..hold.len() {
            assert!(decode_carry(&hold[..n]).is_err(), "truncated at {n}");
        }
        let mut long = hold.clone();
        long.push(0);
        assert!(decode_carry(&long).is_err());
        let mut op = hold.clone();
        op[8] = 7;
        assert!(decode_carry(&op).is_err(), "unknown order");
    }

    #[test]
    fn orders_hold_release_and_ignore_a_release_of_nothing() {
        let mut p = PlayerState::default();
        take_order(
            &mut p,
            Holding::Releasing {
                object: 0,
                speed: 5,
            },
        );
        assert_eq!(p.holding, Holding::Nothing);
        let held = Holding::Object {
            object: 4,
            distance: 4096,
        };
        take_order(&mut p, held);
        assert_eq!(p.holding, held);
        take_order(
            &mut p,
            Holding::Releasing {
                object: 0,
                speed: 9,
            },
        );
        assert_eq!(
            p.holding,
            Holding::Releasing {
                object: 4,
                speed: 9
            }
        );
        let mut pushes = Vec::new();
        step(
            &PlayerConfig::default(),
            &Transform {
                position: DVec3::ZERO,
                yaw: 0.0,
            },
            &mut p,
            &mut pushes,
        );
        assert_eq!(p.holding, Holding::Nothing, "let go after one step");
        assert!(matches!(pushes[..], [Push::Release { serial: 4, .. }]));
    }

    #[test]
    fn the_hold_stays_off_the_feet() {
        let c = PlayerConfig::default();
        let t = Transform {
            position: DVec3::ZERO,
            yaw: 0.0,
        };
        let mut p = PlayerState::default();
        p.input.pitch = -std::f32::consts::FRAC_PI_2;
        let target = hold_target(&c, &t, &p, 1.5);
        let horizontal = (target.x * target.x + target.z * target.z).sqrt();
        assert!(horizontal > 0.9, "looking straight down: {target}");
        assert!(target.y > 0.0, "above the feet: {target}");
    }
}
