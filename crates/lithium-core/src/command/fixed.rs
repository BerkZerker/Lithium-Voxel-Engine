//! Integer, fixed-point forms of brushes, poses and velocities: what
//! commands carry instead of floats.
//!
//! Positions and lengths are in units of 1/256 level 0 voxel (1/4096 m,
//! [`FIXED_PER_METRE`]), quaternions and axes in units of `2^-30` and
//! `2^-20`, velocities in 1/4096 m/s and rad/s. Converting back to the
//! float types the world code uses ([`FixedEdit::to_edit`],
//! [`FixedState::to_state`]) is a fixed sequence of IEEE operations, so
//! every machine derives the same brush and pose from the same command.

use glam::{DVec3, I64Vec3, IVec3, Quat, Vec3};

use crate::edit::{Edit, EditWrite};
use crate::object::ObjectState;

/// Fixed-point units per metre: 1/256 of a level 0 voxel (0.24 mm).
pub const FIXED_PER_METRE: i32 = 4096;
/// Fixed-point units of a unit axis component (cylinder axes).
pub const AXIS_ONE: i32 = 1 << 20;
/// Fixed-point units of a unit quaternion component.
pub const QUAT_ONE: i32 = 1 << 30;

const PER_M: f32 = FIXED_PER_METRE as f32;

/// Metres to fixed point (rounded to nearest, saturating at the `i32`
/// range, about ±524 km).
pub fn fixed_m(m: f32) -> i32 {
    (m * PER_M).round() as i32
}

/// Fixed point to metres.
pub fn metres(f: i32) -> f32 {
    f as f32 / PER_M
}

/// A point in metres to fixed point.
pub fn fixed_vec(v: Vec3) -> IVec3 {
    IVec3::new(fixed_m(v.x), fixed_m(v.y), fixed_m(v.z))
}

/// A fixed-point point to metres.
pub fn vec_m(v: IVec3) -> Vec3 {
    v.as_vec3() / PER_M
}

/// A world point in `f64` metres to fixed point (rounded to nearest;
/// `i64`, so every point inside the world's edge fits).
pub fn fixed_dvec(v: DVec3) -> I64Vec3 {
    (v * FIXED_PER_METRE as f64).round().as_i64vec3()
}

/// A fixed-point world point to `f64` metres (exact).
pub fn dvec_m(v: I64Vec3) -> DVec3 {
    v.as_dvec3() / FIXED_PER_METRE as f64
}

/// A brush shape in fixed point; see [`Edit`] for the meaning of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixedShape {
    /// Ball around `center` (fixed point) with `radius` (fixed point).
    Sphere {
        /// Centre (`i64`: positions anywhere in the world).
        center: I64Vec3,
        /// Radius, > 0.
        radius: i32,
    },
    /// Box `[min, max)`.
    Box {
        /// Min corner.
        min: I64Vec3,
        /// Max corner (exclusive).
        max: I64Vec3,
    },
    /// Cylinder around `axis` (units of [`AXIS_ONE`], normalised when
    /// applied) through `center`.
    Cylinder {
        /// Centre of the axis segment.
        center: I64Vec3,
        /// Axis direction in units of [`AXIS_ONE`].
        axis: IVec3,
        /// Radius, > 0.
        radius: i32,
        /// Half the length along the axis, > 0.
        half_height: i32,
    },
}

/// A brush edit as a command carries it: shape in fixed point, the
/// material it writes (0 removes) and how a place treats occupied voxels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FixedEdit {
    /// Shape.
    pub shape: FixedShape,
    /// Material written.
    pub material: u8,
    /// Fill (the default: placing never deletes) or replace. Only the
    /// edit command reads it.
    pub write: EditWrite,
}

impl FixedEdit {
    /// Quantise `edit` (round to nearest; radii at least one unit),
    /// filling ([`EditWrite::Fill`]).
    pub fn from_edit(edit: &Edit) -> Self {
        let len = |m: f32| fixed_m(m).max(1);
        let shape = match *edit {
            Edit::Sphere { center, radius, .. } => FixedShape::Sphere {
                center: fixed_dvec(center),
                radius: len(radius),
            },
            Edit::Box { min, max, .. } => FixedShape::Box {
                min: fixed_dvec(min),
                max: fixed_dvec(max),
            },
            Edit::Cylinder {
                center,
                axis,
                radius,
                half_height,
                ..
            } => FixedShape::Cylinder {
                center: fixed_dvec(center),
                axis: (axis.normalize_or(Vec3::Y) * AXIS_ONE as f32)
                    .round()
                    .as_ivec3(),
                radius: len(radius),
                half_height: len(half_height),
            },
        };
        Self {
            shape,
            material: edit.material(),
            write: EditWrite::Fill,
        }
    }

    /// The same edit overwriting every voxel inside the shape
    /// ([`EditWrite::Replace`]): for engine writers and scene builders
    /// that convert voxels on purpose, never a player's place.
    pub fn replacing(self) -> Self {
        Self {
            write: EditWrite::Replace,
            ..self
        }
    }

    /// The same edit filling only the voxels connected to level 0 voxel
    /// `start` ([`EditWrite::FillConnected`]): how the brush places a
    /// flowing material.
    pub fn filling_from(self, start: IVec3) -> Self {
        Self {
            write: EditWrite::FillConnected { start },
            ..self
        }
    }

    /// The float brush this command applies (exactly the same on every
    /// machine).
    pub fn to_edit(&self) -> Edit {
        let material = self.material;
        match self.shape {
            FixedShape::Sphere { center, radius } => Edit::Sphere {
                center: dvec_m(center),
                radius: metres(radius),
                material,
            },
            FixedShape::Box { min, max } => Edit::Box {
                min: dvec_m(min),
                max: dvec_m(max),
                material,
            },
            FixedShape::Cylinder {
                center,
                axis,
                radius,
                half_height,
            } => Edit::Cylinder {
                center: dvec_m(center),
                axis: (axis.as_vec3() / AXIS_ONE as f32).normalize_or(Vec3::Y),
                radius: metres(radius),
                half_height: metres(half_height),
                material,
            },
        }
    }

    /// The same shape writing `material`.
    pub fn with_material(self, material: u8) -> Self {
        Self { material, ..self }
    }

    /// Whether the shape is well formed (positive radii, a box with
    /// `min <= max`, a non-zero axis).
    pub fn is_valid(&self) -> bool {
        match self.shape {
            FixedShape::Sphere { radius, .. } => radius > 0,
            FixedShape::Box { min, max } => min.cmple(max).all(),
            FixedShape::Cylinder {
                axis,
                radius,
                half_height,
                ..
            } => radius > 0 && half_height > 0 && axis != IVec3::ZERO,
        }
    }
}

/// A position and rotation in fixed point: what a stamp command carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FixedPose {
    /// Centre of mass in 1/4096 m.
    pub position: I64Vec3,
    /// Quaternion `(x, y, z, w)` in units of [`QUAT_ONE`].
    pub rotation: [i32; 4],
}

impl FixedPose {
    /// Quantise a position and rotation.
    pub fn new(position: DVec3, rotation: Quat) -> Self {
        let p = (position * FIXED_PER_METRE as f64).round();
        let q = rotation.normalize().to_array();
        Self {
            position: I64Vec3::new(p.x as i64, p.y as i64, p.z as i64),
            rotation: q.map(|c| (c as f64 * QUAT_ONE as f64).round() as i32),
        }
    }

    /// Position in metres.
    pub fn position_m(&self) -> DVec3 {
        self.position.as_dvec3() / FIXED_PER_METRE as f64
    }

    /// Rotation, normalised.
    pub fn rotation_quat(&self) -> Quat {
        let [x, y, z, w] = self.rotation.map(|c| (c as f64 / QUAT_ONE as f64) as f32);
        let q = Quat::from_xyzw(x, y, z, w);
        if q.length_squared() > 0.0 {
            q.normalize()
        } else {
            Quat::IDENTITY
        }
    }
}

/// A velocity (m/s or rad/s) in units of 1/4096.
pub fn fixed_velocity(v: Vec3) -> IVec3 {
    fixed_vec(v)
}

/// A fixed-point velocity back to floats.
pub fn velocity(v: IVec3) -> Vec3 {
    vec_m(v)
}

/// An object's full movable state in fixed point (spawns and undo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FixedState {
    /// Position and rotation.
    pub pose: FixedPose,
    /// Linear velocity in 1/4096 m/s.
    pub velocity: IVec3,
    /// Angular velocity in 1/4096 rad/s.
    pub angular_velocity: IVec3,
    /// See [`ObjectState::voxel_origin`].
    pub voxel_origin: IVec3,
}

impl FixedState {
    /// Quantise `s`.
    pub fn from_state(s: &ObjectState) -> Self {
        Self {
            pose: FixedPose::new(s.position, s.rotation),
            velocity: fixed_velocity(s.velocity),
            angular_velocity: fixed_velocity(s.angular_velocity),
            voxel_origin: s.voxel_origin,
        }
    }

    /// The float state.
    pub fn to_state(&self) -> ObjectState {
        ObjectState {
            position: self.pose.position_m(),
            rotation: self.pose.rotation_quat(),
            velocity: velocity(self.velocity),
            angular_velocity: velocity(self.angular_velocity),
            voxel_origin: self.voxel_origin,
        }
    }
}
