//! The entity save section (characters.md §6): the players, the entity
//! serial counter and the players' digest, written into the world's save
//! as the opaque [`SaveSection`] [`ENTITY_SECTION`] and read back by
//! [`crate::EntitySystem`].
//!
//! Motion is state, so a loaded world must continue exactly where the
//! saved one stood: every float is written as its bits, and the world's
//! entity digest as the last step left it (a spawn queued since joins it
//! at the next step, as in the saving world). Format (little endian,
//! version 6; older versions are refused):
//!
//! ```text
//! version     u32 6
//! next serial u64
//! hash        u64 `World::entity_hash` when saved (the last step's digest)
//! count       u32, then per entity in serial order:
//!   serial u64,
//!   transform 3 x f64 position, f32 yaw,
//!   player    the input (i8 forward, i8 right, u8 up/down/sprint bits,
//!             u8 mode, f32 yaw, f32 pitch, u8 steering, 2 x i8 stick),
//!             u8 mode, u8 box present + 3 x i32 anchor, 3 x f32 min,
//!             3 x f32 max, f32 vertical speed, u8 on ground, u8 in
//!             liquid, 3 x f32 water, 3 x f32 velocity, 3 x f64
//!             previous feet,
//!   glider    u8 open, 4 x f32 attitude, 4 x f32 previous attitude,
//!             3 x f32 spin, 3 x f32 velocity, 3 x f32 carry, u8 held
//!   holding   u8 (0 nothing, 1 an object, 2 letting go), u64 object
//!             serial, u32 distance or speed (1/4096 m, m/s)
//! ```

use glam::{DVec3, IVec3, Quat, Vec3};
use lithium_core::SaveSection;
use lithium_core::sweep::Aabb;

use crate::carry::Holding;
use crate::glider::{GliderState, Steering};
use crate::player::{MoveMode, PlayerInput, PlayerState};
use crate::store::{EntityId, Transform};

/// The section's name in a save.
pub const ENTITY_SECTION: &str = "lithium.entities";
const VERSION: u32 = 7;

/// Why an entity section could not be read.
#[derive(Debug, thiserror::Error)]
pub enum EntitySaveError {
    /// The bytes end early, run on, or hold an impossible value.
    #[error("corrupt entity section: {0}")]
    Corrupt(&'static str),
    /// Written by another format version.
    #[error("entity section version {0}, this build reads {VERSION}")]
    Version(u32),
}

/// Little-endian writer.
#[derive(Default)]
pub(crate) struct Out(pub Vec<u8>);

impl Out {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }
    pub fn f64(&mut self, v: f64) {
        self.u64(v.to_bits());
    }
    pub fn dvec3(&mut self, v: DVec3) {
        for c in v.to_array() {
            self.f64(c);
        }
    }
    pub fn vec3(&mut self, v: Vec3) {
        for c in v.to_array() {
            self.f32(c);
        }
    }
    pub fn quat(&mut self, q: Quat) {
        for c in q.to_array() {
            self.f32(c);
        }
    }
}

/// Little-endian reader over a section.
pub(crate) struct In<'a>(pub &'a [u8]);

type R<T> = Result<T, EntitySaveError>;

impl In<'_> {
    fn take<const N: usize>(&mut self) -> R<[u8; N]> {
        if self.0.len() < N {
            return Err(EntitySaveError::Corrupt("truncated"));
        }
        let (a, b) = self.0.split_at(N);
        self.0 = b;
        Ok(a.try_into().expect("split at N"))
    }
    pub fn u8(&mut self) -> R<u8> {
        Ok(self.take::<1>()?[0])
    }
    pub fn bool(&mut self) -> R<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(EntitySaveError::Corrupt("flag not 0 or 1")),
        }
    }
    pub fn u32(&mut self) -> R<u32> {
        self.take().map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> R<u64> {
        self.take().map(u64::from_le_bytes)
    }
    pub fn f32(&mut self) -> R<f32> {
        self.u32().map(f32::from_bits)
    }
    pub fn f64(&mut self) -> R<f64> {
        self.u64().map(f64::from_bits)
    }
    pub fn dvec3(&mut self) -> R<DVec3> {
        Ok(DVec3::new(self.f64()?, self.f64()?, self.f64()?))
    }
    pub fn vec3(&mut self) -> R<Vec3> {
        Ok(Vec3::new(self.f32()?, self.f32()?, self.f32()?))
    }
    pub fn quat(&mut self) -> R<Quat> {
        Ok(Quat::from_xyzw(
            self.f32()?,
            self.f32()?,
            self.f32()?,
            self.f32()?,
        ))
    }
    /// A count whose items take at least `min_bytes` each (a corrupt
    /// count cannot reserve more than the section holds).
    pub fn count(&mut self, min_bytes: usize) -> R<usize> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min_bytes.max(1)) > self.0.len() {
            return Err(EntitySaveError::Corrupt("count past the end"));
        }
        Ok(n)
    }
}

/// One entity as the section holds it.
pub(crate) struct SavedEntity {
    pub id: EntityId,
    pub transform: Transform,
    pub player: PlayerState,
}

/// The section's contents.
pub(crate) struct SectionData {
    pub next_serial: u64,
    /// `World::entity_hash` when saved (the digest of the last step,
    /// before any spawn queued since).
    pub entity_hash: u64,
    pub entities: Vec<SavedEntity>,
}

/// Write the header; the caller writes the entities with
/// [`write_entity`] after [`Out::u32`] of their count.
pub(crate) fn begin(out: &mut Out, next_serial: u64, entity_hash: u64) {
    out.u32(VERSION);
    out.u64(next_serial);
    out.u64(entity_hash);
}

/// Write one entity.
pub(crate) fn write_entity(o: &mut Out, id: EntityId, t: &Transform, p: &PlayerState) {
    o.u64(id.0);
    o.dvec3(t.position);
    o.f32(t.yaw);
    write_player(o, p);
}

fn write_input(o: &mut Out, i: &PlayerInput) {
    o.u8(i.forward as u8);
    o.u8(i.right as u8);
    o.u8(i.up as u8 | (i.down as u8) << 1 | (i.sprint as u8) << 2);
    o.u8(mode_byte(i.mode));
    o.f32(i.yaw);
    o.f32(i.pitch);
    o.u8(i.steering.bits());
    o.u8(i.stick[0] as u8);
    o.u8(i.stick[1] as u8);
}

fn write_glider(o: &mut Out, g: &GliderState) {
    o.u8(g.open as u8);
    o.quat(g.attitude);
    o.quat(g.previous_attitude);
    o.vec3(g.spin);
    o.vec3(g.velocity);
    o.vec3(g.carry);
    o.u8(g.held);
}

fn read_glider(r: &mut In<'_>) -> R<GliderState> {
    let g = GliderState {
        open: r.bool()?,
        attitude: r.quat()?,
        previous_attitude: r.quat()?,
        spin: r.vec3()?,
        velocity: r.vec3()?,
        carry: r.vec3()?,
        held: r.u8()?,
    };
    if g.held > 1 {
        return Err(EntitySaveError::Corrupt("glider keys"));
    }
    Ok(g)
}

fn mode_byte(m: MoveMode) -> u8 {
    match m {
        MoveMode::Walk => 0,
        MoveMode::Fly => 1,
    }
}

fn write_player(o: &mut Out, p: &PlayerState) {
    write_input(o, &p.input);
    o.u8(mode_byte(p.mode));
    match &p.body {
        None => o.u8(0),
        Some(b) => {
            o.u8(1);
            for c in b.anchor.to_array() {
                o.u32(c as u32);
            }
            o.vec3(b.min);
            o.vec3(b.max);
        }
    }
    o.f32(p.vertical_speed);
    o.u8(p.on_ground as u8);
    o.u8(p.in_liquid as u8);
    o.vec3(p.water);
    o.vec3(p.velocity);
    o.dvec3(p.previous);
    write_glider(o, &p.glider);
    let (tag, object, value) = match p.holding {
        Holding::Nothing => (0, 0, 0),
        Holding::Object { object, distance } => (1, object, distance),
        Holding::Releasing { object, speed } => (2, object, speed),
    };
    o.u8(tag);
    o.u64(object);
    o.u32(value);
}

fn read_holding(r: &mut In<'_>) -> R<Holding> {
    let (tag, object, value) = (r.u8()?, r.u64()?, r.u32()?);
    Ok(match tag {
        0 if object == 0 && value == 0 => Holding::Nothing,
        1 => Holding::Object {
            object,
            distance: value,
        },
        2 => Holding::Releasing {
            object,
            speed: value,
        },
        _ => return Err(EntitySaveError::Corrupt("holding")),
    })
}

fn read_mode(r: &mut In<'_>) -> R<MoveMode> {
    match r.u8()? {
        0 => Ok(MoveMode::Walk),
        1 => Ok(MoveMode::Fly),
        _ => Err(EntitySaveError::Corrupt("unknown move mode")),
    }
}

fn read_player(r: &mut In<'_>) -> R<PlayerState> {
    let axis = |b: u8| match b as i8 {
        v @ -1..=1 => Ok(v),
        _ => Err(EntitySaveError::Corrupt("input axis")),
    };
    let forward = axis(r.u8()?)?;
    let right = axis(r.u8()?)?;
    let flags = r.u8()?;
    if flags > 0x07 {
        return Err(EntitySaveError::Corrupt("input flags"));
    }
    let input = PlayerInput {
        forward,
        right,
        up: flags & 1 != 0,
        down: flags & 2 != 0,
        sprint: flags & 4 != 0,
        mode: read_mode(r)?,
        yaw: r.f32()?,
        pitch: r.f32()?,
        steering: Steering::from_bits(r.u8()?)
            .ok_or(EntitySaveError::Corrupt("glider steering"))?,
        stick: [r.u8()? as i8, r.u8()? as i8],
    };
    let mode = read_mode(r)?;
    let body = if r.bool()? {
        let anchor = IVec3::new(r.u32()? as i32, r.u32()? as i32, r.u32()? as i32);
        Some(Aabb {
            anchor,
            min: r.vec3()?,
            max: r.vec3()?,
        })
    } else {
        None
    };
    Ok(PlayerState {
        input,
        mode,
        body,
        vertical_speed: r.f32()?,
        on_ground: r.bool()?,
        in_liquid: r.bool()?,
        water: r.vec3()?,
        velocity: r.vec3()?,
        previous: r.dvec3()?,
        glider: read_glider(r)?,
        holding: read_holding(r)?,
    })
}

/// Read a whole section (see the module docs).
pub(crate) fn read(bytes: &[u8]) -> R<SectionData> {
    let mut r = In(bytes);
    let version = r.u32()?;
    if version != VERSION {
        return Err(EntitySaveError::Version(version));
    }
    let next_serial = r.u64()?;
    let entity_hash = r.u64()?;
    let n = r.count(8)?;
    let mut entities: Vec<SavedEntity> = Vec::with_capacity(n);
    for _ in 0..n {
        let e = read_entity(&mut r)?;
        if entities.last().is_some_and(|p| p.id >= e.id) {
            return Err(EntitySaveError::Corrupt("entities out of serial order"));
        }
        if e.id.0 >= next_serial {
            return Err(EntitySaveError::Corrupt("entity serial past the counter"));
        }
        entities.push(e);
    }
    if !r.0.is_empty() {
        return Err(EntitySaveError::Corrupt("bytes after the last entity"));
    }
    Ok(SectionData {
        next_serial,
        entity_hash,
        entities,
    })
}

/// One entity's record alone (a `lithium.player_state` correction's
/// payload, `crate::correct`): what [`write_entity`] writes.
pub(crate) fn entity_record(id: EntityId, t: &Transform, p: &PlayerState) -> Vec<u8> {
    let mut o = Out(Vec::new());
    write_entity(&mut o, id, t, p);
    o.0
}

/// Read a record [`entity_record`] wrote; the bytes must hold exactly one.
pub(crate) fn read_entity_record(bytes: &[u8]) -> R<(EntityId, Transform, PlayerState)> {
    let mut r = In(bytes);
    let e = read_entity(&mut r)?;
    if !r.0.is_empty() {
        return Err(EntitySaveError::Corrupt("bytes after the entity"));
    }
    Ok((e.id, e.transform, e.player))
}

fn read_entity(r: &mut In<'_>) -> R<SavedEntity> {
    let id = EntityId(r.u64()?);
    let transform = Transform {
        position: r.dvec3()?,
        yaw: r.f32()?,
    };
    let player = read_player(r)?;
    Ok(SavedEntity {
        id,
        transform,
        player,
    })
}

/// The section as a [`SaveSection`].
pub(crate) fn section(out: Out) -> SaveSection {
    SaveSection {
        name: ENTITY_SECTION.into(),
        bytes: out.0,
    }
}
