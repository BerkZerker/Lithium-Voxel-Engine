//! Crossing translucent voxels: the level walk stops at a translucent
//! cell like at any other; for a ray with [`TraceSkips::translucent`] the
//! cell is recorded (a uniform chunk or brick whole, else the voxel) and
//! the level is traced on from just past its exit plane. The walks
//! themselves stay the plain ones: a crossing branch inside the GPU's
//! voxel loop slowed every lighting ray by 27 %. Twin of the
//! `TRACE_TRANSLUCENT` block of `trace_world` and of
//! `translucent_cell_exit` in `trace.wgsl`.

use glam::{IVec3, Vec3};

use super::walk::LevelTrace;
use super::{
    CORNER_TIE, CROSS_RESUME, MAX_RAY_CROSSINGS, RUN_STEPS, Ray, TraceSkips, Transmission, argmin,
    first_t_next,
};
use crate::coords::{split_voxel, voxels_per_m};
use crate::refs::{BrickRefKind, ChunkRefKind};
use crate::world::World;

impl World {
    /// The exit `t` of the translucent cell holding level `li`'s voxel
    /// `voxel` of `material` along `ray`, and the resume margin past it
    /// ([`CROSS_RESUME`] of a voxel along the exit axis; the slowest of
    /// the axes an edge or corner exit meets). The cell is a uniform
    /// chunk or brick, else the run of voxels of `material` the ray
    /// crosses in its pool brick (one crossing per voxel ran a grazing
    /// view under a surface out of [`MAX_RAY_CROSSINGS`]).
    fn translucent_cell_exit(
        &self,
        li: usize,
        ray: &Ray,
        voxel: IVec3,
        material: u8,
    ) -> (f32, f32) {
        let s = voxels_per_m(self.levels[li].lod);
        let o = ray.origin * s;
        let inv = 1.0 / (ray.dir * s);
        let step = (ray.dir * s).signum().as_ivec3();
        // The cell the walk stopped in: a uniform chunk or brick, else the
        // voxel.
        let (c, b, _) = split_voxel(voxel);
        let mut pool = None;
        let size: i32 = match self.levels[li].chunk_ref(c).kind() {
            ChunkRefKind::Uniform(_) => 64,
            ChunkRefKind::Pool(ci) => {
                match self.chunks.get(ci).bricks[crate::consts::brick_index_v(b)].kind() {
                    BrickRefKind::Uniform(_) => 8,
                    BrickRefKind::Pool(i) => {
                        pool = Some(i);
                        1
                    }
                    BrickRefKind::Empty => 1,
                }
            }
            _ => 1,
        };
        let mut cell = (voxel >> size.trailing_zeros()) << size.trailing_zeros();
        let anchor = ray.anchor_at(self.levels[li].lod);
        let mut tn = first_t_next(o, inv, step, (cell - anchor).as_vec3(), size as f32);
        if let Some(i) = pool {
            // The run: on through the brick's voxels of the same material,
            // one axis at a time (an edge or corner tie ends it: the rule
            // below).
            let brick = self.bricks.get(i);
            for _ in 0..RUN_STEPS {
                let t = tn.min_element();
                let tie = tn.cmple(Vec3::splat(t + CORNER_TIE * t.abs().max(1.0)));
                if tie.bitmask().count_ones() > 1 {
                    break;
                }
                let a = argmin(tn);
                let mut next = cell;
                next[a] += step[a];
                if next >> 3 != cell >> 3 {
                    break;
                }
                let q = (next & 7).as_uvec3();
                if brick.get(q.x, q.y, q.z) != material {
                    break;
                }
                cell = next;
                tn = first_t_next(o, inv, step, (cell - anchor).as_vec3(), 1.0);
            }
        }
        let t_out = tn.min_element();
        // An exit through an edge or a corner clears every axis whose
        // plane it meets: a ray starting on a voxel edge (a camera at
        // whole voxel coordinates) otherwise resumed on the old side of
        // the other plane by rounding and stopped at the water.
        let corner = tn.cmple(Vec3::splat(t_out + CORNER_TIE * t_out.abs().max(1.0)));
        let delta = Vec3::select(corner, inv.abs(), Vec3::ZERO).max_element();
        (t_out, CROSS_RESUME * delta)
    }

    /// While `traced` is a translucent hit of a crossing ray, record the
    /// cell and trace level `li` on from just past it, up to `t1`
    /// ([`MAX_RAY_CROSSINGS`] times). A restart that starts inside the
    /// next cell entered it at the exit plane: its hit or its crossing
    /// starts there.
    #[allow(clippy::too_many_arguments)] // mirrors the shader's state
    pub(super) fn cross_level(
        &self,
        li: usize,
        ray: &Ray,
        mut traced: LevelTrace,
        t1: f32,
        it: &mut u32,
        skips: TraceSkips,
        tr: &mut Transmission,
    ) -> LevelTrace {
        let (mut prev_out, mut resumed) = (-1.0f32, -1.0f32);
        for _ in 0..MAX_RAY_CROSSINGS {
            let LevelTrace::Hit(mut h) = traced else {
                return traced;
            };
            if h.t == resumed {
                // It entered this cell at the exit plane.
                h.t = prev_out;
                traced = LevelTrace::Hit(h);
            }
            if h.object.is_some() || !self.materials.is_translucent(h.material) {
                return traced;
            }
            let (exit, margin) = self.translucent_cell_exit(li, ray, h.voxel, h.material);
            let t_out = exit.min(t1);
            let liquid = self.materials.get(h.material).flags & crate::materials::FLAG_LIQUID != 0;
            tr.cross(
                self.materials.extinction(h.material),
                h.t,
                t_out,
                li,
                liquid,
            );
            prev_out = t_out;
            if t_out >= t1 {
                return LevelTrace::Miss;
            }
            resumed = t_out + margin;
            traced = self.trace_level(li, ray, resumed, t1, it, skips);
        }
        traced
    }
}
