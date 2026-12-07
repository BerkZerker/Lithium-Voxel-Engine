//! Player existence as commands (characters.md §5):
//! `lithium.spawn_entity`, `lithium.despawn_entity`,
//! `lithium.teleport_entity`, `lithium.player_input`,
//! `lithium.carry_object` (`crate::carry`) and `lithium.glider_tune` (the
//! glider's numbers, from the A/B panel), game-defined commands
//! ([`lithium_core::command::custom`]) so they are logged, recorded and
//! replayed like every world change.
//!
//! The handlers queue the change for the [`crate::EntitySystem`] sharing
//! their [`Shared`] state, which takes it in at its next step, in the
//! authority and in a replay alike. The spawn command carries the
//! transform quantised (1/4096 m, 2^-16 turns), so the authority's player
//! stands exactly where a replay's does.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use glam::{DVec3, IVec3};
use lithium_core::World;
use lithium_core::command::CommandError;
use lithium_core::command::custom::{CommandHandler, Payload, PayloadReader};

use crate::glider::GliderParams;
use crate::player::{PLAYER_INPUT, PlayerInput};
use crate::store::{EntityId, Transform};

/// Name of the spawn command.
pub const SPAWN_ENTITY: &str = "lithium.spawn_entity";
/// Name of the despawn command.
pub const DESPAWN_ENTITY: &str = "lithium.despawn_entity";
/// Name of the teleport command.
pub const TELEPORT_ENTITY: &str = "lithium.teleport_entity";
/// Name of the glider tuning command.
pub const GLIDER_TUNE: &str = "lithium.glider_tune";

const POS_SCALE: f64 = 4096.0;
const YAW_SCALE: f64 = 65536.0 / std::f64::consts::TAU;

/// What `lithium.spawn_entity` creates: a player.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnEntity {
    /// The entity's serial.
    pub serial: EntityId,
    /// Where it stands (quantised by the encoding).
    pub transform: Transform,
}

fn quantise(p: DVec3) -> IVec3 {
    (p * POS_SCALE).round().as_ivec3()
}

fn dequantise(v: IVec3) -> DVec3 {
    v.as_dvec3() / POS_SCALE
}

fn u64_pair(p: Payload, v: u64) -> Payload {
    p.u32(v as u32).u32((v >> 32) as u32)
}

fn read_u64(r: &mut PayloadReader) -> Result<u64, CommandError> {
    Ok(r.u32()? as u64 | (r.u32()? as u64) << 32)
}

impl SpawnEntity {
    /// The command's payload: the serial, the position and the yaw.
    pub fn encode(&self) -> Vec<u8> {
        let p = u64_pair(Payload::new(), self.serial.0);
        let yaw = (self.transform.yaw as f64 * YAW_SCALE).round() as i32;
        p.ivec3(quantise(self.transform.position)).i32(yaw).finish()
    }

    /// Read a payload; the values come back quantised.
    pub fn decode(bytes: &[u8]) -> Result<Self, CommandError> {
        let mut r = PayloadReader::new(bytes);
        let serial = EntityId(read_u64(&mut r)?);
        let position = dequantise(r.ivec3()?);
        let yaw = (r.i32()? as f64 / YAW_SCALE) as f32;
        if !r.is_empty() {
            return Err(CommandError::Invalid("spawn_entity payload"));
        }
        Ok(Self {
            serial,
            transform: Transform { position, yaw },
        })
    }
}

/// A change the entity system takes in at its next step.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Event {
    Spawn(SpawnEntity),
    Despawn(EntityId),
    Teleport(EntityId, DVec3),
    Input(EntityId, PlayerInput),
    Tune(GliderParams),
    /// A correction (`crate::correct`): the transform and movement state,
    /// the input kept.
    State(EntityId, Transform, Box<crate::player::PlayerState>),
    /// A carry order (`crate::carry`): a hold, or a release of what is held.
    Carry(EntityId, crate::carry::Holding),
}

/// State the command handlers and the entity system share: the queue of
/// applied commands and which entities exist.
#[derive(Debug, Default)]
pub struct Shared {
    pub(crate) events: Vec<Event>,
    /// Live entity serials (sorted).
    pub(crate) live: BTreeSet<u64>,
    /// The next entity serial the authority hands out.
    pub(crate) next_serial: u64,
}

/// [`Shared`] behind a lock (the handlers live in the world, the system
/// in the session).
pub type SharedState = Arc<Mutex<Shared>>;

pub(crate) fn lock(s: &SharedState) -> std::sync::MutexGuard<'_, Shared> {
    s.lock()
        .expect("entity shared state: no thread panics while holding it")
}

/// Allocate an entity serial (the authority's counter).
pub(crate) fn allocate_serial(s: &SharedState) -> EntityId {
    let mut g = lock(s);
    let id = g.next_serial;
    g.next_serial += 1;
    EntityId(id)
}

/// The next entity serial the authority would hand out.
pub(crate) fn next_serial(s: &SharedState) -> u64 {
    lock(s).next_serial
}

/// Replace the live entities and the counter with a save's (no queued
/// events survive a load).
pub(crate) fn restore(s: &SharedState, live: BTreeSet<u64>, next_serial: u64) {
    let mut g = lock(s);
    g.events.clear();
    g.live = live;
    g.next_serial = next_serial;
}

/// Take the queued events.
pub(crate) fn take_events(s: &SharedState, out: &mut Vec<Event>) {
    out.append(&mut lock(s).events);
}

/// Queue `event` for live entity `id`; refused when it does not exist.
pub(crate) fn queue_event(
    s: &SharedState,
    id: EntityId,
    event: Event,
) -> Result<u64, CommandError> {
    let mut g = lock(s);
    if !g.live.contains(&id.0) {
        return Err(CommandError::Invalid("no such entity"));
    }
    g.events.push(event);
    Ok(id.0)
}

/// `lithium.spawn_entity`.
pub struct SpawnEntityHandler {
    shared: SharedState,
}

impl SpawnEntityHandler {
    /// A handler queueing into `shared`.
    pub fn new(shared: SharedState) -> Self {
        Self { shared }
    }
}

impl CommandHandler for SpawnEntityHandler {
    fn name(&self) -> &str {
        SPAWN_ENTITY
    }

    fn apply(&self, _world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        let cmd = SpawnEntity::decode(payload)?;
        let mut g = lock(&self.shared);
        if !g.live.insert(cmd.serial.0) {
            return Err(CommandError::Invalid("spawn_entity: serial in use"));
        }
        g.next_serial = g.next_serial.max(cmd.serial.0 + 1);
        let id = cmd.serial.0;
        g.events.push(Event::Spawn(cmd));
        Ok(id)
    }
}

/// `lithium.despawn_entity`: payload the entity serial (two `u32`s).
pub struct DespawnEntityHandler {
    shared: SharedState,
}

impl DespawnEntityHandler {
    /// A handler queueing into `shared`.
    pub fn new(shared: SharedState) -> Self {
        Self { shared }
    }
}

/// The payload of `lithium.despawn_entity` for `id`.
pub fn despawn_payload(id: EntityId) -> Vec<u8> {
    u64_pair(Payload::new(), id.0).finish()
}

impl CommandHandler for DespawnEntityHandler {
    fn name(&self) -> &str {
        DESPAWN_ENTITY
    }

    fn apply(&self, _world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        queue_despawn(&self.shared, payload)
    }
}

fn queue_despawn(shared: &SharedState, payload: &[u8]) -> Result<u64, CommandError> {
    let mut r = PayloadReader::new(payload);
    let serial = read_u64(&mut r)?;
    if !r.is_empty() {
        return Err(CommandError::Invalid("despawn_entity payload"));
    }
    let mut g = lock(shared);
    if !g.live.remove(&serial) {
        return Err(CommandError::Invalid("despawn_entity: no such entity"));
    }
    g.events.push(Event::Despawn(EntityId(serial)));
    Ok(serial)
}

/// The payload of `lithium.teleport_entity`: the serial and the feet's
/// new position (1/4096 m as three `i64`, so any point of the world
/// fits; the encoding quantises it).
pub fn teleport_payload(id: EntityId, feet: DVec3) -> Vec<u8> {
    let mut p = u64_pair(Payload::new(), id.0);
    for c in (feet * POS_SCALE).round().to_array() {
        p = u64_pair(p, c as i64 as u64);
    }
    p.finish()
}

/// `lithium.teleport_entity`: put an entity's feet at a point (the
/// console's `/tp`, a game's portal). Its heading and input stay; its
/// speeds are cleared and its box is put down again at the next step.
pub struct TeleportEntityHandler {
    shared: SharedState,
}

impl TeleportEntityHandler {
    /// A handler queueing into `shared`.
    pub fn new(shared: SharedState) -> Self {
        Self { shared }
    }
}

impl CommandHandler for TeleportEntityHandler {
    fn name(&self) -> &str {
        TELEPORT_ENTITY
    }

    fn apply(&self, _world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        queue_teleport(&self.shared, payload)
    }
}

fn queue_teleport(shared: &SharedState, payload: &[u8]) -> Result<u64, CommandError> {
    let mut r = PayloadReader::new(payload);
    let serial = read_u64(&mut r)?;
    let mut feet = [0.0; 3];
    for c in &mut feet {
        *c = read_u64(&mut r)? as i64 as f64 / POS_SCALE;
    }
    let feet = DVec3::from_array(feet);
    if !r.is_empty() {
        return Err(CommandError::Invalid("teleport_entity payload"));
    }
    if !lithium_core::coords::inside_world(feet) {
        return Err(CommandError::OutsideWorld);
    }
    let mut g = lock(shared);
    if !g.live.contains(&serial) {
        return Err(CommandError::Invalid("teleport_entity: no such entity"));
    }
    g.events.push(Event::Teleport(EntityId(serial), feet));
    Ok(serial)
}

/// `lithium.player_input`: one player's input from this step on (payload
/// [`PlayerInput::encode`]). It changes no voxel or object: the entity
/// system takes it in at its next step, in the authority and in a
/// replay, so the recording carries the player's path (characters.md
/// §5).
pub struct PlayerInputHandler {
    shared: SharedState,
}

impl PlayerInputHandler {
    /// A handler queueing into `shared`.
    pub fn new(shared: SharedState) -> Self {
        Self { shared }
    }
}

impl CommandHandler for PlayerInputHandler {
    fn name(&self) -> &str {
        PLAYER_INPUT
    }

    fn apply(&self, _world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        queue_input(&self.shared, payload)
    }
}

fn queue_input(shared: &SharedState, payload: &[u8]) -> Result<u64, CommandError> {
    let (serial, input) =
        PlayerInput::decode(payload).ok_or(CommandError::Invalid("player_input payload"))?;
    let mut g = lock(shared);
    if !g.live.contains(&serial) {
        return Err(CommandError::Invalid("player_input: no such entity"));
    }
    g.events.push(Event::Input(EntityId(serial), input));
    Ok(serial)
}

/// The `lithium.glider_tune` payload: every number of `p` as its bits.
pub fn glider_tune_payload(p: &GliderParams) -> Vec<u8> {
    p.to_array()
        .iter()
        .fold(Payload::new(), |out, v| out.u32(v.to_bits()))
        .finish()
}

/// `lithium.glider_tune`: replace the glider's numbers for every player
/// from the next step on (live tuning; the save keeps `player.toml`'s).
pub struct GliderTuneHandler {
    shared: SharedState,
}

impl GliderTuneHandler {
    /// A handler queueing into `shared`.
    pub fn new(shared: SharedState) -> Self {
        Self { shared }
    }
}

impl CommandHandler for GliderTuneHandler {
    fn name(&self) -> &str {
        GLIDER_TUNE
    }

    fn apply(&self, _world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        queue_tune(&self.shared, payload)
    }
}

fn queue_tune(shared: &SharedState, payload: &[u8]) -> Result<u64, CommandError> {
    let mut r = PayloadReader::new(payload);
    let mut a = [0.0; 12];
    for v in &mut a {
        *v = f32::from_bits(r.u32()?);
    }
    if !r.is_empty() {
        return Err(CommandError::Invalid("glider_tune payload"));
    }
    let p = GliderParams::from_array(a);
    p.validate()
        .map_err(|_| CommandError::Invalid("glider_tune: numbers out of range"))?;
    lock(shared).events.push(Event::Tune(p));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use glam::DVec3;

    use super::SpawnEntity;
    use crate::store::{EntityId, Transform};

    /// The payload round-trips (quantised) and refuses junk.
    #[test]
    fn payload_round_trip() {
        let c = SpawnEntity {
            serial: EntityId(1 << 40 | 7),
            transform: Transform {
                position: DVec3::new(-12.25, 3.5, 7.0),
                yaw: 1.25,
            },
        };
        let d = SpawnEntity::decode(&c.encode()).unwrap();
        assert_eq!(d.serial, c.serial);
        assert_eq!(d.transform.position, c.transform.position);
        assert!((d.transform.yaw - 1.25).abs() < 1e-4);
        assert_eq!(SpawnEntity::decode(&d.encode()).unwrap(), d, "stable");
        let bytes = c.encode();
        for n in 0..bytes.len() {
            assert!(
                SpawnEntity::decode(&bytes[..n]).is_err(),
                "truncated at {n}"
            );
        }
        let mut long = bytes.clone();
        long.push(0);
        assert!(SpawnEntity::decode(&long).is_err());
    }
}
