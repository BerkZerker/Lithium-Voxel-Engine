//! The per-step copy of an object the solver works on.

use glam::{DVec3, IVec3, Mat3, Quat, Vec3};

use super::contacts::rotations;
use crate::object::VoxelObject;

/// Body index standing for the static world in a contact.
pub(super) const WORLD: u32 = u32::MAX;

/// How a body takes part in a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Awake with its chunks resident: gravity, contacts, integration.
    Dynamic,
    /// Asleep, or awake and frozen: does not move this step, but other
    /// bodies collide with it as with an immovable one.
    Static,
}

/// One object during a step: its state and mass properties in world
/// axes, its world box and what the step did to it. Bodies are kept in
/// serial order, so contact order never depends on slots.
#[derive(Debug, Clone, Copy)]
pub(super) struct Body {
    /// The object's slot (an `ObjectId`; process local, never stored).
    pub(super) slot: u32,
    /// The object's serial.
    pub(super) serial: u64,
    /// What it does this step.
    pub(super) role: Role,
    /// Centre of mass, world metres.
    pub(super) position: DVec3,
    /// Rotation.
    pub(super) rotation: Quat,
    /// Rotation as a matrix, and its inverse.
    pub(super) rot: Mat3,
    pub(super) inv_rot: Mat3,
    /// Centre of mass and solid bounds (object voxels).
    pub(super) com: Vec3,
    pub(super) local_min: IVec3,
    pub(super) local_max: IVec3,
    /// The material of a solid box ([`crate::object::ObjectShape::box_material`]).
    pub(super) box_material: Option<u8>,
    /// Velocities.
    pub(super) v: Vec3,
    pub(super) w: Vec3,
    /// Inverse mass and world inverse inertia (zero unless dynamic).
    pub(super) inv_mass: f32,
    pub(super) inv_i: Mat3,
    /// World box of the solid voxels (padded), metres from the origin.
    pub(super) lo: Vec3,
    pub(super) hi: Vec3,
    /// Sleep state, written back after the step.
    pub(super) sleeping: bool,
    pub(super) still_steps: u32,
    pub(super) rest_steps: u32,
    /// Contacts it had this step (as either side).
    pub(super) touching: u32,
    /// Position correction gathered from its contacts.
    pub(super) push: Vec3,
    /// A moving body touched it while it slept: wake it.
    pub(super) wake: bool,
}

impl Body {
    /// The step's copy of object `o` in slot `slot`.
    pub(super) fn of(slot: u32, o: &VoxelObject, role: Role) -> Self {
        let (rot, inv_rot) = rotations(o.state.rotation);
        let (lo, hi) = o.world_bounds(DVec3::ZERO);
        let dynamic = role == Role::Dynamic;
        Self {
            slot,
            serial: o.serial,
            role,
            position: o.state.position,
            rotation: o.state.rotation,
            rot,
            inv_rot,
            com: o.shape.com,
            local_min: o.shape.local_min,
            local_max: o.shape.local_max,
            box_material: o.shape.box_material,
            v: o.state.velocity,
            w: o.state.angular_velocity,
            inv_mass: if dynamic { 1.0 / o.mass } else { 0.0 },
            inv_i: if dynamic {
                rot * Mat3::from_diagonal(o.inv_inertia) * inv_rot
            } else {
                Mat3::ZERO
            },
            lo,
            hi,
            sleeping: o.sleeping,
            still_steps: o.still_steps,
            rest_steps: o.rest_steps,
            touching: 0,
            push: Vec3::ZERO,
            wake: false,
        }
    }

    /// Whether it moves faster than the sleep thresholds.
    pub(super) fn moving(&self, linear: f32, angular: f32) -> bool {
        self.v.length() >= linear || self.w.length() >= angular
    }
}
