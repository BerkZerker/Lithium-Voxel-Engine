//! Objects parked far away: an object at rest or frozen outside the
//! loaded level 0 window gives up its slot, its pool entries and its GPU
//! table, and waits here, keyed by serial, until it may move again (like
//! the edited-chunk store for chunks).
//!
//! Physics parks and restores
//! ([`crate::object::physics::ObjectPhysics::step`]): an object whose
//! centre is outside the level 0 window, some chunk of whose box is not
//! loaded and that is asleep or frozen is parked; a parked object whose
//! centre the window holds again or whose chunks are all loaded again
//! comes back, in serial order, as long as there is a free slot and pool
//! room. Physics does not step it meanwhile. Parking changes no state: a
//! parked object keeps its pose, velocities and sleep counters, still
//! counts for [`World::state_hash`], is saved, and commands that name it
//! by serial still find it ([`World::has_object`],
//! [`World::delete_object`]). It is not drawn while parked (it is beyond
//! the level 0 window), and nothing collides with it.

use std::collections::BTreeMap;
use std::ops::Bound;

use super::{MAX_OBJECTS, ObjectId, ObjectShape, ObjectState};
use crate::coords::world_to_chunk;
use crate::packed::PackedChunk;
use crate::world::{World, WorldError};

/// A parked object: everything needed to recreate it as it was.
#[derive(Debug, Clone, PartialEq)]
pub struct FarObject {
    /// Its voxels.
    pub packed: PackedChunk,
    /// Its measured shape (kept so coming back does not re-measure).
    pub shape: ObjectShape,
    /// Pose and velocities.
    pub state: ObjectState,
    /// Asleep when parked.
    pub sleeping: bool,
    /// Sleep counters when parked.
    pub still_steps: u32,
    /// Steps asleep when parked.
    pub rest_steps: u32,
}

/// The parked objects of a world, keyed by serial ([`World::far_objects`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FarObjects {
    objects: BTreeMap<u64, FarObject>,
}

impl FarObjects {
    /// Parked objects.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// True when nothing is parked.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// Whether the object with `serial` is parked.
    pub fn contains(&self, serial: u64) -> bool {
        self.objects.contains_key(&serial)
    }

    /// The parked object with `serial`.
    pub fn get(&self, serial: u64) -> Option<&FarObject> {
        self.objects.get(&serial)
    }

    /// Parked objects in serial order.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &FarObject)> + '_ {
        self.objects.iter().map(|(&s, o)| (s, o))
    }

    pub(crate) fn insert(&mut self, serial: u64, o: FarObject) {
        self.objects.insert(serial, o);
    }

    pub(crate) fn remove(&mut self, serial: u64) -> Option<FarObject> {
        self.objects.remove(&serial)
    }

    pub(crate) fn clear(&mut self) {
        self.objects.clear();
    }
}

impl World {
    /// Whether the centre `p` of an object lies in a level 0 chunk inside
    /// the level 0 window (loaded or not).
    pub(crate) fn in_level0_window(&self, p: glam::DVec3) -> bool {
        self.levels[0].contains(world_to_chunk(p.as_vec3(), 0))
    }

    /// Park object `id`: pack it into [`World::far_objects`] under its
    /// serial and free its slot and pool entries. Returns its serial.
    pub(crate) fn park_object(&mut self, id: ObjectId) -> Option<u64> {
        let o = self.objects.get(id)?;
        let (serial, shape, sleeping, still_steps, rest_steps) = (
            o.serial,
            o.shape.clone(),
            o.sleeping,
            o.still_steps,
            o.rest_steps,
        );
        let (packed, state) = self.remove_object(id)?;
        self.far_objects.insert(
            serial,
            FarObject {
                packed,
                shape,
                state,
                sleeping,
                still_steps,
                rest_steps,
            },
        );
        Some(serial)
    }

    /// Whether a parked object `o` comes back: its centre is in the level
    /// 0 window or its chunks are loaded (its wake checks run there).
    fn unpark(&self, o: &FarObject) -> bool {
        use super::physics::distance::parked_inside;
        let s = &o.shape;
        let bounds = (s.local_min, s.local_max, s.com);
        let p = o.state.position;
        self.in_level0_window(p)
            || parked_inside(self, p, o.state.rotation, bounds, o.state.velocity.length())
    }

    /// Bring back, in serial order, the parked objects whose centre the
    /// level 0 window holds or whose chunks are loaded, while there are
    /// free slots and pool room. Returns how many came back.
    pub(crate) fn restore_far_objects(&mut self) -> u32 {
        if self.far_objects.is_empty() {
            return 0;
        }
        let mut restored = 0;
        let mut after = None;
        loop {
            let next = match after {
                None => self.far_objects.objects.iter().next(),
                Some(a) => self
                    .far_objects
                    .objects
                    .range((Bound::Excluded(a), Bound::Unbounded))
                    .next(),
            };
            let Some((&s, o)) = next else {
                break;
            };
            after = Some(s);
            if !self.unpark(o) {
                continue;
            }
            if self.objects.len() >= MAX_OBJECTS {
                break;
            }
            let Some(o) = self.far_objects.remove(s) else {
                break;
            };
            match self.add_object_measured(&o.packed, o.shape.clone(), o.state, s) {
                Ok(id) => {
                    if let Some(obj) = self.objects.get_mut(id) {
                        obj.sleeping = o.sleeping;
                        obj.still_steps = o.still_steps;
                        obj.rest_steps = o.rest_steps;
                    }
                    restored += 1;
                }
                Err(e) => {
                    // No room yet: it stays parked and is retried next step.
                    log::debug!("far object {s} stays parked: {e}");
                    self.far_objects.insert(s, o);
                    if matches!(e, WorldError::TooManyObjects) {
                        break;
                    }
                }
            }
        }
        restored
    }

    /// Whether an object with `serial` exists, live or parked.
    pub fn has_object(&self, serial: u64) -> bool {
        self.objects.find(serial).is_some() || self.far_objects.contains(serial)
    }

    /// Delete the object with `serial`, live or parked. Returns whether
    /// there was one.
    pub fn delete_object(&mut self, serial: u64) -> bool {
        match self.objects.find(serial) {
            Some(id) => self.remove_object(id).is_some(),
            None => self.far_objects.remove(serial).is_some(),
        }
    }

    /// The voxels and state of the object with `serial`, live or parked.
    pub fn pack_object_by_serial(&self, serial: u64) -> Option<(PackedChunk, ObjectState)> {
        match self.objects.find(serial) {
            Some(id) => self.pack_object(id),
            None => self
                .far_objects
                .get(serial)
                .map(|o| (o.packed.clone(), o.state)),
        }
    }
}
