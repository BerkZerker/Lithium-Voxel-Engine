//! The objects section of a save: each object's serial, state, still and
//! rest steps, bricks, further chunks and structure pages, live and
//! parked ones alike. Serials are kept, so commands recorded against a
//! world name the same objects after a load.

use std::io::{Read, Write};

use glam::{DVec3, IVec3, Quat, Vec3};

use super::{Reader, SaveError, Writer, read_bricks, write_bricks};
use crate::materials::MaterialRegistry;
use crate::object::far::FarObject;
use crate::object::{MAX_OBJECTS, ObjectShape, ObjectState, measure};
use crate::packed::PackedChunk;
use crate::world::World;

/// One object read from a save, measured (so installing it cannot fail
/// for its contents).
pub(crate) struct SavedObject {
    pub(crate) serial: u64,
    pub(crate) packed: PackedChunk,
    pub(crate) shape: ObjectShape,
    pub(crate) state: ObjectState,
    pub(crate) sleeping: bool,
    /// [`crate::object::VoxelObject::still_steps`].
    pub(crate) still_steps: u32,
    /// [`crate::object::VoxelObject::rest_steps`].
    pub(crate) rest_steps: u32,
}

/// Most objects a save may hold (live and parked): a guard against a
/// corrupt count, far above what a session makes.
const MAX_SAVED_OBJECTS: usize = 1 << 16;

/// Write the object count and every object, live and parked, in serial
/// order; returns (objects, mixed bricks).
pub(crate) fn write_objects<W: Write>(
    w: &mut Writer<W>,
    world: &World,
) -> std::io::Result<(usize, usize)> {
    let mut ids = world.objects.ids();
    ids.sort_unstable_by_key(|&id| world.objects.get(id).map_or(0, |o| o.serial));
    let count = ids.len() + world.far_objects.len();
    w.u32(count as u32)?;
    let mut bricks = 0;
    let mut live = ids.into_iter().peekable();
    let mut far = world.far_objects.iter().peekable();
    loop {
        let live_serial = live
            .peek()
            .and_then(|&id| world.objects.get(id).map(|o| o.serial));
        let take_live = match (live_serial, far.peek()) {
            (Some(a), Some(&(b, _))) => a < b,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if take_live {
            let Some(id) = live.next() else { break };
            let (Some((packed, s)), Some(o)) = (world.pack_object(id), world.objects.get(id))
            else {
                continue;
            };
            let flags = o.sleeping as u8;
            write_record(
                w,
                o.serial,
                &packed,
                &s,
                flags,
                (o.still_steps, o.rest_steps),
            )?;
            bricks += packed.mixed.len();
        } else if let Some((serial, o)) = far.next() {
            let flags = o.sleeping as u8;
            let rest = (o.still_steps, o.rest_steps);
            write_record(w, serial, &o.packed, &o.state, flags, rest)?;
            bricks += o.packed.mixed.len();
        }
    }
    Ok((count, bricks))
}

/// One object record: serial, state, flags (bit 0 asleep), the
/// (still, rest) steps, bricks, structure pages.
fn write_record<W: Write>(
    w: &mut Writer<W>,
    serial: u64,
    packed: &PackedChunk,
    s: &ObjectState,
    flags: u8,
    (still, rest): (u32, u32),
) -> std::io::Result<()> {
    w.u64(serial)?;
    for c in s.position.to_array() {
        w.f64(c)?;
    }
    for c in s.rotation.to_array() {
        w.f32(c)?;
    }
    for c in s
        .velocity
        .to_array()
        .into_iter()
        .chain(s.angular_velocity.to_array())
    {
        w.f32(c)?;
    }
    for c in s.voxel_origin.to_array() {
        w.i32(c)?;
    }
    w.u8(flags)?;
    w.u32(still)?;
    w.u32(rest)?;
    write_object_voxels(w, packed)
}

/// An object's voxels: its first chunk's bricks, its further chunks
/// (`u8 n` + `n` x `(3 x u8 chunk offset, bricks)`; save format 20,
/// recording format 17), then its structure pages keyed by object brick key.
pub(crate) fn write_object_voxels<W: Write>(
    w: &mut Writer<W>,
    packed: &PackedChunk,
) -> std::io::Result<()> {
    write_bricks(w, packed)?;
    w.u8(packed.parts.len() as u8)?;
    for p in &packed.parts {
        for c in p.offset.to_array() {
            w.u8(c as u8)?;
        }
        super::write_table(w, &p.data, &p.mixed)?;
    }
    super::structure::write_structure(w, &packed.structure)
}

/// [`write_object_voxels`]'s record, checked.
pub(crate) fn read_object_voxels<R: Read>(
    r: &mut Reader<R>,
    what: &str,
) -> Result<PackedChunk, SaveError> {
    let mut packed = read_bricks(r, what)?;
    let n = r.u8()? as usize;
    let max = crate::object::grid::OBJECT_BRICK_KEYS / crate::consts::CHUNK_BRICK_COUNT;
    if n >= max {
        return Err(SaveError::Corrupt(format!("{what}: {n} chunks")));
    }
    for _ in 0..n {
        let offset = IVec3::new(r.u8()? as i32, r.u8()? as i32, r.u8()? as i32);
        let ok = offset != IVec3::ZERO
            && crate::object::grid::in_grid(offset * crate::object::OBJECT_GRID)
            && packed.parts.last().is_none_or(|q| {
                (q.offset.z, q.offset.y, q.offset.x) < (offset.z, offset.y, offset.x)
            });
        if !ok {
            return Err(SaveError::Corrupt(format!(
                "{what}: chunk offset {offset} out of order or range"
            )));
        }
        let p = read_bricks(r, what)?;
        packed.parts.push(crate::packed::PackedPart {
            offset,
            data: p.data,
            mixed: p.mixed,
        });
    }
    packed.structure = super::structure::read_object_structure(r, &packed, what)?;
    Ok(packed)
}

/// Read the objects section, checking values.
pub(crate) fn read_objects<R: Read>(
    r: &mut Reader<R>,
    materials: &MaterialRegistry,
    map: Option<&[u8; 256]>,
) -> Result<Vec<SavedObject>, SaveError> {
    let count = r.u32()? as usize;
    if count > MAX_SAVED_OBJECTS {
        return Err(SaveError::Corrupt(format!(
            "{count} objects (at most {MAX_SAVED_OBJECTS})"
        )));
    }
    let mut out = Vec::with_capacity(count);
    let mut last = None;
    for i in 0..count {
        let serial = r.u64()?;
        if last.is_some_and(|l| serial <= l) {
            return Err(SaveError::Corrupt(format!(
                "object {i}: serial {serial} out of order"
            )));
        }
        last = Some(serial);
        let position = DVec3::new(r.f64()?, r.f64()?, r.f64()?);
        let rotation = Quat::from_xyzw(r.f32()?, r.f32()?, r.f32()?, r.f32()?);
        let velocity = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let angular_velocity = Vec3::new(r.f32()?, r.f32()?, r.f32()?);
        let voxel_origin = IVec3::new(r.i32()?, r.i32()?, r.i32()?);
        let flags = r.u8()?;
        if flags & !1 != 0 {
            // Bit 1 kinematic, bit 2 never stamped: both cut.
            return Err(SaveError::Corrupt(format!("object flags {flags:#x}")));
        }
        let (still_steps, rest_steps) = (r.u32()?, r.u32()?);
        let finite = position.is_finite()
            && rotation.is_finite()
            && rotation.length() > 0.5
            && velocity.is_finite()
            && angular_velocity.is_finite();
        if !finite {
            return Err(SaveError::Corrupt(format!("object {i}: invalid transform")));
        }
        let what = format!("object {i}");
        let mut packed = read_object_voxels(r, &what)?;
        if let Some(map) = map {
            super::load::remap(&mut packed, map)?;
        }
        let Some(shape) = measure(&packed, materials) else {
            return Err(SaveError::Corrupt(format!("object {i} has no voxels")));
        };
        out.push(SavedObject {
            serial,
            packed,
            shape,
            state: ObjectState {
                position,
                // A unit rotation loads bit for bit: normalising it again
                // can move its last bits, and with them the state hash.
                rotation: if (rotation.length_squared() - 1.0).abs() < 1e-4 {
                    rotation
                } else {
                    rotation.normalize()
                },
                velocity,
                angular_velocity,
                voxel_origin,
            },
            sleeping: flags & 1 != 0,
            still_steps,
            rest_steps,
        });
    }
    Ok(out)
}

/// Create the read objects in `world` (after it was reset; the caller
/// checked pool room for the first [`MAX_OBJECTS`], so this does not fail
/// in practice). Objects past [`MAX_OBJECTS`] are parked; physics brings
/// them back when slots free up near them.
pub(crate) fn install(world: &mut World, objects: Vec<SavedObject>) -> Result<(), SaveError> {
    for o in objects {
        let serial = o.serial;
        world.objects.note_serial(serial);
        let parts = o.packed.parts.len();
        if world.objects.len() >= MAX_OBJECTS
            || world.objects.part_count() + parts > crate::object::MAX_OBJECT_PARTS
        {
            world.far_objects.insert(
                serial,
                FarObject {
                    packed: o.packed,
                    shape: o.shape,
                    state: o.state,
                    sleeping: o.sleeping,
                    still_steps: o.still_steps,
                    rest_steps: o.rest_steps,
                },
            );
            continue;
        }
        let id = world
            .add_object_measured(&o.packed, o.shape, o.state, serial)
            .map_err(|e| SaveError::Corrupt(format!("object: {e}")))?;
        if let Some(obj) = world.objects.get_mut(id) {
            obj.sleeping = o.sleeping;
            obj.still_steps = o.still_steps;
            obj.rest_steps = o.rest_steps;
        }
    }
    Ok(())
}
