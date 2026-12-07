//! The CPU tracer's object broad phase: a [`CullGrid`] over the world's
//! objects in their poses, built by the first trace after the objects
//! change and shared by every trace until they change again
//! ([`World::trace_objects`]). A world clone starts without one.
//!
//! Presentation only, like the poses it is built from: a trace returns the
//! same hit with or without it (the loop over every object, which the
//! tests keep as the reference), so building it lazily from any thread
//! never changes simulation state.

use std::sync::{Arc, RwLock};

use glam::{DVec3, Vec3};

use super::cull::{CULL_ITEMS_PER_OBJECT, CullGrid};
use super::{ObjectId, ObjectState};
use crate::coords::lattice_anchor;
use crate::world::World;

/// What a grid was built from: the objects' generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CullKey {
    generation: u64,
}

impl CullKey {
    fn of(world: &World) -> Self {
        Self {
            generation: world.objects.generation(),
        }
    }
}

/// The traced objects and their grid.
#[derive(Debug)]
pub(crate) struct ObjectCull {
    key: CullKey,
    /// World metres the grid's coordinates are relative to.
    pub(crate) origin: DVec3,
    pub(crate) grid: CullGrid,
    /// The objects in id order (the grid's object indices), with their
    /// poses.
    pub(crate) objects: Vec<(ObjectId, ObjectState)>,
    boxes: Vec<(Vec3, Vec3)>,
}

impl ObjectCull {
    fn empty(key: CullKey) -> Self {
        Self {
            key,
            origin: DVec3::ZERO,
            grid: CullGrid::default(),
            objects: Vec::new(),
            boxes: Vec::new(),
        }
    }

    fn rebuild(&mut self, world: &World, key: CullKey) {
        self.key = key;
        self.objects.clear();
        self.boxes.clear();
        for (id, o) in world.objects.iter() {
            self.objects.push((id, o.state));
        }
        // A lattice point near the objects keeps the f32 boxes precise.
        self.origin = self.objects.first().map_or(DVec3::ZERO, |(_, s)| {
            lattice_anchor(s.position).as_dvec3() / crate::consts::VOXELS_PER_METER as f64
        });
        for &(id, s) in &self.objects {
            if let Some(o) = world.objects.get(id) {
                self.boxes.push(o.world_bounds_at(&s, self.origin));
            }
        }
        let items = self.boxes.len() * CULL_ITEMS_PER_OBJECT;
        self.grid.build(&self.boxes, items);
    }
}

/// The lazily built [`ObjectCull`] of a world.
#[derive(Default)]
pub(crate) struct ObjectCullCache(RwLock<Option<Arc<ObjectCull>>>);

impl ObjectCullCache {
    /// The grid for `world`'s objects as they are now, built if they have
    /// changed since the last call.
    pub(crate) fn get(&self, world: &World) -> Arc<ObjectCull> {
        let key = CullKey::of(world);
        if let Ok(slot) = self.0.read()
            && let Some(c) = slot.as_ref()
            && c.key == key
        {
            return c.clone();
        }
        let Ok(mut slot) = self.0.write() else {
            // Poisoned by a panicking tracer: build without caching.
            let mut c = ObjectCull::empty(key);
            c.rebuild(world, key);
            return Arc::new(c);
        };
        if let Some(c) = slot.as_mut() {
            if c.key == key {
                return c.clone();
            }
            // Nobody holds the old grid: rebuild it in place.
            if let Some(cull) = Arc::get_mut(c) {
                cull.rebuild(world, key);
                return c.clone();
            }
        }
        let mut c = ObjectCull::empty(key);
        c.rebuild(world, key);
        let c = Arc::new(c);
        *slot = Some(c.clone());
        c
    }
}

impl Clone for ObjectCullCache {
    /// A clone starts empty (its world's objects may change apart).
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for ObjectCullCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ObjectCullCache")
    }
}
