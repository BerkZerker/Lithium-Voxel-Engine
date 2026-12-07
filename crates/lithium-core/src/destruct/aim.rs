//! Where a tool's force starts: the first level 0 voxel along the aim
//! that passes force on. Grass blades, flowers and leaves are skipped
//! (they do not conduct), so a pickaxe swung at a meadow digs the ground
//! under the blades instead of nicking a blade tip.

use glam::{IVec3, Vec3};

use crate::raycast::Ray;

use crate::world::World;

/// Most voxels the aim walks (64 m at 16 voxels per metre, along the
/// diagonal).
const MAX_STEPS: u32 = 64 * 16 * 3;

impl World {
    /// The first level 0 voxel within `max_m` metres along `ray` (its
    /// anchor and direction; the walk runs in the ray's anchored frame)
    /// whose material conducts force (`MaterialPhysics::conducts`), or
    /// `None` (nothing, or terrain not loaded at level 0 first). A voxel
    /// DDA on level 0.
    pub fn destroy_aim(&self, ray: Ray, max_m: f32) -> Option<IVec3> {
        let (origin, dir, anchor) = (ray.origin, ray.dir, ray.anchor);
        let d = dir.normalize_or_zero();
        if d == Vec3::ZERO || !origin.is_finite() {
            return None;
        }
        let p = origin * 16.0;
        let mut v = p.floor().as_ivec3();
        let step = IVec3::new(sign(d.x), sign(d.y), sign(d.z));
        let inv = Vec3::new(inv(d.x), inv(d.y), inv(d.z));
        // An axis the ray does not move along is never crossed (`0 * inf`
        // was NaN there when the origin sat on a voxel face, and the walk
        // never chose an axis).
        let next = |c: f32, s: i32, o: f32, inv: f32| match s {
            0 => f32::INFINITY,
            1 => (c + 1.0 - o) * inv,
            _ => (o - c) * inv,
        };
        let mut t_max = Vec3::new(
            next(v.x as f32, step.x, p.x, inv.x),
            next(v.y as f32, step.y, p.y, inv.y),
            next(v.z as f32, step.z, p.z, inv.z),
        );
        let t_delta = inv;
        let limit = max_m * 16.0;
        for _ in 0..MAX_STEPS {
            let w = v + anchor;
            if !crate::command::restore::loaded(self, 0, w >> 6i32) {
                return None;
            }
            let m = self.get_voxel(0, w);
            if m != 0 && self.materials.physics(m).conducts {
                return Some(w);
            }
            let axis = if t_max.x < t_max.y && t_max.x < t_max.z {
                0
            } else if t_max.y < t_max.z {
                1
            } else {
                2
            };
            if t_max[axis] > limit {
                return None;
            }
            v[axis] += step[axis];
            t_max[axis] += t_delta[axis];
        }
        None
    }
}

fn sign(x: f32) -> i32 {
    if x > 0.0 {
        1
    } else if x < 0.0 {
        -1
    } else {
        0
    }
}

fn inv(x: f32) -> f32 {
    if x == 0.0 {
        f32::INFINITY
    } else {
        1.0 / x.abs()
    }
}
