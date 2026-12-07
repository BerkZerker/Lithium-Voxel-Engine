//! The brick and voxel walks of levels whose foliage sways
//! ([`TraceSkips::sway`], `crate::sway`). The GPU draws the sway by
//! rewriting the mirror's pool bricks (`sway_rewrite.wgsl`), so its
//! tracers walk the plain DDA over the swayed voxels; the CPU walks the
//! same cells with the same arithmetic and shows each cell of a pool or
//! empty brick as [`World::swayed_voxel`] defines it. An empty brick is
//! read only beside a brick a sway voxel can come from (on the GPU it
//! receives them in a GPU-only pool slot), uniform bricks show
//! themselves, and every hit that is not swayed is the plain walk's, bit
//! for bit. The chunk's brick box is not used: the GPU's grows to the
//! bricks receiving swayed voxels.

use glam::IVec3;

use super::bounds::BrickBox;
use super::walk::uniform_cell_hit;
use super::{Hit, LevelRay, MAX_BRICK_STEPS, MAX_TOTAL_ITERATIONS, MAX_VOXEL_STEPS, argmin};
use super::{entry_face, first_t_next};
use crate::consts::brick_index;
use crate::refs::BrickRefKind;
use crate::sway::SwayParams;
use crate::world::World;

impl World {
    /// The brick DDA of `trace_chunk_in_box` for a level whose foliage
    /// sways, over the whole chunk: pool bricks, and empty bricks a sway
    /// voxel may move into, are walked by [`World::trace_brick_foliage`].
    #[allow(clippy::too_many_arguments)] // mirrors the shader's flat signature
    pub(super) fn trace_chunk_foliage(
        &self,
        li: usize,
        r: &LevelRay,
        ci: u32,
        chunk: IVec3,
        t0: f32,
        t1: f32,
        entry_normal: IVec3,
        params: &SwayParams,
        it: &mut u32,
    ) -> Option<Hit> {
        let data = self.chunks.get(ci);
        let bx = BrickBox::FULL;
        let base = chunk * 64;
        let base_rel = base - r.anchor;
        let p = r.o + r.d * t0 - base_rel.as_vec3();
        let mut cell = (p / 8.0)
            .floor()
            .as_ivec3()
            .clamp(IVec3::ZERO, IVec3::splat(7));
        let mut t_next = first_t_next(r.o, r.inv_d, r.step, (base_rel + cell * 8).as_vec3(), 8.0);
        let t_delta = (8.0 * r.inv_d).abs();
        let mut t_enter = t0;
        let mut normal = entry_normal;
        let fwd = r.step.cmpgt(IVec3::ZERO);
        let last = IVec3::select(fwd, bx.hi, bx.lo);
        let past = |c: IVec3| ((c - last) * r.step).cmpgt(IVec3::ZERO).any();
        if past(cell) {
            return None;
        }
        let first = IVec3::select(fwd, bx.lo, bx.hi);
        for _ in 0..MAX_BRICK_STEPS {
            if !((cell - first) * r.step).cmplt(IVec3::ZERO).any() || t_enter > t1 {
                break;
            }
            let axis = argmin(t_next);
            t_enter = t_next[axis];
            cell[axis] += r.step[axis];
            t_next[axis] += t_delta[axis];
            normal = IVec3::ZERO;
            normal[axis] = -r.step[axis];
            if past(cell) {
                return None;
            }
        }
        for _ in 0..MAX_BRICK_STEPS {
            if t_enter > t1 || *it >= MAX_TOTAL_ITERATIONS {
                break;
            }
            *it += 1;
            let bi = brick_index(cell.x as u32, cell.y as u32, cell.z as u32);
            let brick_min = base + cell * 8;
            let pool = match data.bricks[bi].kind() {
                BrickRefKind::Uniform(m) => {
                    return Some(uniform_cell_hit(r, brick_min, 8, t_enter, normal, m, *it));
                }
                BrickRefKind::Pool(pi) => Some(Some(pi)),
                BrickRefKind::Empty => self.sway_source_beside(li, brick_min).then_some(None),
            };
            if let Some(pi) = pool {
                let t_cell_exit = t_next.min_element().min(t1);
                let hit = self.trace_brick_foliage(
                    li,
                    r,
                    pi,
                    brick_min,
                    t_enter,
                    t_cell_exit,
                    normal,
                    params,
                    it,
                );
                if hit.is_some() {
                    return hit;
                }
            }
            let axis = argmin(t_next);
            t_enter = t_next[axis];
            cell[axis] += r.step[axis];
            t_next[axis] += t_delta[axis];
            normal = IVec3::ZERO;
            normal[axis] = -r.step[axis];
            if past(cell) {
                break;
            }
        }
        None
    }

    /// Whether a horizontal neighbour of level `li`'s brick at `brick_min`
    /// (voxels) may hold a sway voxel: a pool brick, or a uniform brick of
    /// a sway class (the only bricks a swayed voxel can come from).
    fn sway_source_beside(&self, li: usize, brick_min: IVec3) -> bool {
        let b = brick_min >> 3i32;
        (-1..=1).any(|dz| {
            (-1..=1).any(|dx| {
                let n = b + IVec3::new(dx, 0, dz);
                let q = (n & 7).as_uvec3();
                match self
                    .brick_ref(li, n >> 3i32, brick_index(q.x, q.y, q.z))
                    .kind()
                {
                    BrickRefKind::Pool(_) => true,
                    BrickRefKind::Uniform(m) => self.sway_class(m).is_some(),
                    BrickRefKind::Empty => false,
                }
            })
        })
    }

    /// The voxel DDA of `trace_brick` over pool brick `pi` (`None`: an
    /// empty brick) whose min voxel is `brick_min`, showing each cell as
    /// [`World::swayed_voxel`] defines it.
    #[allow(clippy::too_many_arguments)] // mirrors the shader's flat signature
    fn trace_brick_foliage(
        &self,
        li: usize,
        r: &LevelRay,
        pi: Option<u32>,
        brick_min: IVec3,
        t0: f32,
        t1: f32,
        entry_normal: IVec3,
        params: &SwayParams,
        it: &mut u32,
    ) -> Option<Hit> {
        let n = self.sway_neighbourhood(li, params, brick_min.x >> 3, brick_min.z >> 3);
        let bmin = (brick_min - r.anchor).as_vec3();
        let p = r.o + r.d * t0 - bmin;
        let mut cell = p.floor().as_ivec3().clamp(IVec3::ZERO, IVec3::splat(7));
        let mut t_next = first_t_next(r.o, r.inv_d, r.step, bmin + cell.as_vec3(), 1.0);
        let t_delta = r.inv_d.abs();
        let mut t_enter = t0;
        let mut normal = entry_normal;
        for _ in 0..MAX_VOXEL_STEPS {
            if t_enter > t1 || *it >= MAX_TOTAL_ITERATIONS {
                break;
            }
            *it += 1;
            let own = pi.map_or(0, |pi| {
                self.bricks
                    .get(pi)
                    .get(cell.x as u32, cell.y as u32, cell.z as u32)
            });
            let v = brick_min + cell;
            let shown = if own != 0 && self.sway_class(own).is_none() {
                own
            } else {
                self.swayed_in_field(li, v, params, &n)
            };
            if shown != 0 {
                let n = if normal == IVec3::ZERO {
                    entry_face(t_next, t_delta, r.step)
                } else {
                    normal
                };
                return Some(Hit {
                    t: t_enter,
                    normal: n,
                    material: shown,
                    level: r.lod,
                    voxel: v,
                    iterations: *it,
                    object: None,
                });
            }
            let axis = argmin(t_next);
            t_enter = t_next[axis];
            cell[axis] += r.step[axis];
            t_next[axis] += t_delta[axis];
            normal = IVec3::ZERO;
            normal[axis] = -r.step[axis];
            if cell[axis] < 0 || cell[axis] > 7 {
                break;
            }
        }
        None
    }
}
