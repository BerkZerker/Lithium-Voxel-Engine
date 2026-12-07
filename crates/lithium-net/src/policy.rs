//! What a client may ask the server to do (networking.md §7): a
//! [`CommandPolicy`] decides per request; [`DefaultPolicy`] is the
//! engine's, a game replaces it (permissions per player, its own tools'
//! reach, an admin who may set the time or the weather).

use glam::DVec3;
use lithium_core::command::fixed::dvec_m;
use lithium_core::object::carry::CarrySettings;
use lithium_core::{ClientId, CommandKind, Edit, World};
use lithium_entity::carry::{CARRY_SCALE, decode_carry};
use lithium_entity::player::PLAYER_INPUT;
use lithium_entity::{CARRY_OBJECT, EntityId, Holding};

/// What the policy knows about the request's sender.
#[derive(Debug, Clone, Copy)]
pub struct Sender<'a> {
    /// The client.
    pub client: ClientId,
    /// Its player entity, if it has one.
    pub player: Option<EntityId>,
    /// Its player's feet on the server, if it has a player.
    pub feet: Option<DVec3>,
    /// The server's world.
    pub world: &'a World,
    /// The pack's `[carry]` (`ServerConfig::carry`).
    pub carry: &'a CarrySettings,
}

/// Decides which client requests the server applies.
pub trait CommandPolicy: Send {
    /// `Ok` to apply `kind` for `sender`, or the reason to refuse it.
    fn check(&mut self, sender: &Sender<'_>, kind: &CommandKind) -> Result<(), String>;
    /// Whether `sender` may undo and redo its own steps.
    fn may_undo(&mut self, _sender: &Sender<'_>) -> bool {
        true
    }
}

/// The engine's policy (networking.md §7; provisional numbers).
#[derive(Debug, Clone)]
pub struct DefaultPolicy {
    /// How far from its player's eye a client may change the world, m.
    pub reach_m: f64,
    /// Largest brush radius or half extent a client may use, m.
    pub max_brush_m: f64,
    /// Clients may set the time of day and the day length.
    pub allow_time: bool,
    /// Clients may set the weather (`/weather`).
    pub allow_weather: bool,
    /// Game commands (custom command names) clients may send besides
    /// their own player's input.
    pub custom: Vec<String>,
}

impl Default for DefaultPolicy {
    fn default() -> Self {
        Self {
            // The single-player pick distance (64 m) and slack for the
            // player moving while the request travels.
            reach_m: 72.0,
            max_brush_m: 8.0,
            allow_time: false,
            allow_weather: false,
            custom: Vec::new(),
        }
    }
}

/// Eye height above the feet the reach is measured from, m.
const EYE_M: f64 = 1.6;

/// A representative point of `kind` (metres) and its size (a brush's
/// radius or half extent), for the reach and size checks; `None` for
/// kinds without a place.
pub fn command_point(kind: &CommandKind) -> Option<(DVec3, f64)> {
    let edit_point = |e: &Edit| match *e {
        Edit::Sphere { center, radius, .. } => (center, radius as f64),
        Edit::Cylinder {
            center,
            radius,
            half_height,
            ..
        } => (center, radius.max(half_height) as f64),
        Edit::Box { min, max, .. } => ((min + max) * 0.5, (max - min).max_element() * 0.5),
    };
    let voxel =
        |v: glam::IVec3| (v.as_dvec3() + 0.5) / lithium_core::consts::VOXELS_PER_METER as f64;
    Some(match kind {
        CommandKind::Edit(e) => edit_point(&e.to_edit()),
        CommandKind::Cut(c) => edit_point(&c.region.to_edit()),
        CommandKind::Spawn(s) => (s.state.pose.position_m(), 0.0),
        CommandKind::Destroy(d) => (voxel(d.origin), 0.0),
        // The anchor is in 1/256 voxel.
        CommandKind::Place(p) => (
            p.anchor.as_dvec3() / (256.0 * lithium_core::consts::VOXELS_PER_METER as f64),
            0.0,
        ),
        CommandKind::RemovePiece(r) => (voxel(r.voxel), 0.0),
        // A gust reaches past its centre by design: only the centre counts.
        CommandKind::Gust(g) => (dvec_m(g.centre), 0.0),
        _ => return None,
    })
}

impl DefaultPolicy {
    /// A carry order within the pack's `[carry]`: a hold names an object
    /// in reach the pack lets a player carry, no further away than the
    /// pack holds it; a throw is no faster than the pack's fastest.
    fn check_carry(&self, sender: &Sender<'_>, payload: &[u8]) -> Result<(), String> {
        let (_, order) = decode_carry(payload).map_err(|e| e.to_string())?;
        // One quantum of the payload's 1/4096 units.
        let slack = 1.0 / CARRY_SCALE;
        match order {
            Holding::Object { object, distance } => {
                let o = sender.world.object(object).ok_or("carry: no such object")?;
                sender
                    .carry
                    .allows(o)
                    .map_err(|why| format!("carry: {why}"))?;
                let distance_m = distance as f32 / CARRY_SCALE;
                let most = sender.carry.distance_m(o);
                if distance_m > most + slack {
                    return Err(format!(
                        "carry: held {distance_m:.1} m away, the pack holds it {most:.1} m away"
                    ));
                }
                let feet = sender.feet.ok_or("no player to reach from")?;
                let away = o.state.position.distance(feet + DVec3::Y * EYE_M);
                if away > self.reach_m {
                    return Err(format!(
                        "carry: out of reach ({away:.1} m, the server allows {:.1} m)",
                        self.reach_m
                    ));
                }
            }
            Holding::Releasing { speed, .. } => {
                let speed_m_s = speed as f32 / CARRY_SCALE;
                if speed_m_s > sender.carry.max_throw_m_s + slack {
                    return Err(format!(
                        "carry: a throw at {speed_m_s:.1} m/s, the pack allows {:.1} m/s",
                        sender.carry.max_throw_m_s
                    ));
                }
            }
            Holding::Nothing => {}
        }
        Ok(())
    }
}

impl CommandPolicy for DefaultPolicy {
    fn check(&mut self, sender: &Sender<'_>, kind: &CommandKind) -> Result<(), String> {
        match kind {
            CommandKind::Edit(_)
            | CommandKind::Cut(_)
            | CommandKind::Spawn(_)
            | CommandKind::Destroy(_)
            | CommandKind::Place(_)
            | CommandKind::RemovePiece(_)
            | CommandKind::Gust(_) => {}
            CommandKind::SetTime { .. } | CommandKind::SetDayLength { .. } => {
                return if self.allow_time {
                    Ok(())
                } else {
                    Err("only the host sets the time of day".into())
                };
            }
            CommandKind::SetWeather(_) => {
                return if self.allow_weather {
                    Ok(())
                } else {
                    Err("only the host sets the weather".into())
                };
            }
            CommandKind::SetSea(_) => {
                return if self.allow_weather {
                    Ok(())
                } else {
                    Err("only the host sets the sea".into())
                };
            }
            CommandKind::Custom(c) => {
                let name = sender
                    .world
                    .commands
                    .get(c.kind)
                    .map(|h| h.name().to_owned())
                    .ok_or("an unknown game command")?;
                // A player's own input and carry orders: the payload
                // starts with the player's serial.
                if name == PLAYER_INPUT || name == CARRY_OBJECT {
                    let mine = sender.player.map(|p| p.0);
                    let serial = c
                        .payload
                        .get(..8)
                        .map(|b| u64::from_le_bytes(b.try_into().expect("an 8-byte slice")));
                    if serial.is_none() || serial != mine {
                        return Err("input for another player".into());
                    }
                    if name == CARRY_OBJECT {
                        return self.check_carry(sender, &c.payload);
                    }
                    return Ok(());
                }
                return if self.custom.contains(&name) {
                    Ok(())
                } else {
                    Err(format!("{name} is not allowed from a client"))
                };
            }
            // Only the authority issues these (readiness §11.4).
            CommandKind::Stamp { .. }
            | CommandKind::Despawn { .. }
            | CommandKind::Shed { .. }
            | CommandKind::Restore(_)
            | CommandKind::Settle(_)
            | CommandKind::CheckLoad(_)
            | CommandKind::CheckFoliage(_)
            | CommandKind::Deposit(_) => {
                return Err("only the server issues this command".into());
            }
        }
        let Some((at, size)) = command_point(kind) else {
            return Ok(());
        };
        if size > self.max_brush_m + 0.01 {
            return Err(format!(
                "brush of {size:.1} m, the server allows {:.1} m",
                self.max_brush_m
            ));
        }
        let Some(feet) = sender.feet else {
            return Err("no player to reach from".into());
        };
        let eye = feet + DVec3::Y * EYE_M;
        if at.distance(eye) > self.reach_m + size {
            return Err(format!(
                "out of reach ({:.1} m, the server allows {:.1} m)",
                at.distance(eye),
                self.reach_m
            ));
        }
        Ok(())
    }
}
