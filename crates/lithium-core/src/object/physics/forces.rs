//! Forces from the environment on objects: the [`ExternalForces`] hook of
//! [`super::ObjectPhysics`] and the built-in forces that use it, wind
//! drag ([`WindDrag`], [`crate::object::drag`]) and, with water, buoyancy
//! and water drag.
//!
//! Every physics step, before contacts, each awake dynamic object
//! receives the sum of the [`Wrench`]es of every registered force,
//! evaluated against the world as it is at the start of the step (the
//! clock's current step), and its velocities change by `F / m dt` and
//! `I^-1 tau dt`. Sleeping and frozen objects are not pushed: a force
//! that should wake an object (a gust over a resting log) is too small to
//! matter until something else wakes it, and sleeping objects stay cheap.
//! Object physics is not bit-exact across architectures (networking.md
//! §12), so floating-point forces are fine; a replay on the same build applies the
//! same forces because they read only the world and the clock.

use std::sync::Arc;

use glam::Vec3;

use crate::object::VoxelObject;
use crate::object::drag::object_wind_drag;
use crate::world::World;

/// A force at an object's centre of mass and a torque about it (world
/// axes; newtons and newton-metres).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Wrench {
    /// Force, N.
    pub force: Vec3,
    /// Torque about the centre of mass, N m.
    pub torque: Vec3,
}

impl Wrench {
    /// No force.
    pub const ZERO: Wrench = Wrench {
        force: Vec3::ZERO,
        torque: Vec3::ZERO,
    };

    /// A pure force at the centre of mass.
    pub const fn force(force: Vec3) -> Self {
        Self {
            force,
            torque: Vec3::ZERO,
        }
    }
}

impl std::ops::Add for Wrench {
    type Output = Wrench;
    fn add(self, o: Wrench) -> Wrench {
        Wrench {
            force: self.force + o.force,
            torque: self.torque + o.torque,
        }
    }
}

impl std::ops::AddAssign for Wrench {
    fn add_assign(&mut self, o: Wrench) {
        *self = *self + o;
    }
}

/// A force the environment puts on awake objects every physics step (see
/// the module docs). Games add their own (magnets, conveyor belts, a
/// tractor beam) with [`Forces::push`].
pub trait ExternalForces: Send + Sync {
    /// Short name (overlay, logs).
    fn name(&self) -> &str;
    /// The wrench on `object` at the world's current clock step.
    fn wrench(&self, world: &World, object: &VoxelObject) -> Wrench;
}

/// Wind drag (`crate::object::drag`): the world's
/// [`crate::wind::WindField`] sampled at the object's centre of mass at
/// the clock's time, on the object's solid bounds box.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindDrag;

impl ExternalForces for WindDrag {
    fn name(&self) -> &str {
        "wind drag"
    }

    fn wrench(&self, world: &World, object: &VoxelObject) -> Wrench {
        Wrench::force(object_wind_drag(&world.wind, object, world.clock.seconds()))
    }
}

/// The forces of an [`super::ObjectPhysics`], applied in order. The
/// default holds [`WindDrag`] and [`crate::object::buoyancy::WaterForces`]
/// (buoyancy and water drag; nothing where there is no liquid).
#[derive(Clone)]
pub struct Forces(Vec<Arc<dyn ExternalForces>>);

impl Default for Forces {
    fn default() -> Self {
        Self(vec![
            Arc::new(WindDrag),
            Arc::new(crate::object::buoyancy::WaterForces),
        ])
    }
}

impl std::fmt::Debug for Forces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|x| x.name()))
            .finish()
    }
}

impl Forces {
    /// No forces at all (tests, a game in a vacuum).
    pub fn none() -> Self {
        Self(Vec::new())
    }

    /// Add `force` after the others.
    pub fn push(&mut self, force: Arc<dyn ExternalForces>) {
        self.0.push(force);
    }

    /// Remove every force named `name`; returns how many.
    pub fn remove(&mut self, name: &str) -> usize {
        let n = self.0.len();
        self.0.retain(|f| f.name() != name);
        n - self.0.len()
    }

    /// The forces, in order.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn ExternalForces>> + '_ {
        self.0.iter()
    }

    /// Whether no force is registered.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The summed wrench on `object`.
    pub fn wrench(&self, world: &World, object: &VoxelObject) -> Wrench {
        let mut w = Wrench::ZERO;
        for f in &self.0 {
            w += f.wrench(world, object);
        }
        w
    }
}
