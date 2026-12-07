//! The three nested walks of one level (ARCHITECTURE §5): the chunk walk
//! over a level window with the unloaded fallback and the Chebyshev jumps,
//! the brick walk of a chunk clipped to its tight brick box, and the voxel
//! walk of a brick. Line-for-line twins of `trace_level`, `trace_chunk`
//! and `trace_brick` in `trace.wgsl`.

use glam::{IVec3, Vec3};

use super::bounds::BrickBox;
use super::{
    Hit, LevelRay, MAX_BRICK_STEPS, MAX_CHUNK_STEPS, MAX_TOTAL_ITERATIONS, MAX_VOXEL_STEPS, Ray,
    TraceSkips, argmin, entry_face, first_t_next,
};
use crate::consts::brick_index;
use crate::coords::voxels_per_m;
use crate::refs::{BrickRefKind, ChunkRefKind};
use crate::world::World;

/// Outcome of tracing one level's span.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum LevelTrace {
    /// A solid voxel.
    Hit(Hit),
    /// Nothing within the span.
    Miss,
    /// A run of unloaded chunks from `t_enter` to `t_exit` that the next
    /// coarser level must cover; nothing was hit before it.
    Unloaded { t_enter: f32, t_exit: f32 },
}

/// Hit on a fully solid cell (uniform chunk or uniform brick) of edge `size`
/// voxels whose min voxel is `cell_min`, entered at `t_enter` through
/// `normal` (zero if the trace started inside the cell). The hit voxel is the
/// entry point clamped into the cell; an unknown normal is resolved at voxel
/// granularity.
pub(super) fn uniform_cell_hit(
    r: &LevelRay,
    cell_min: IVec3,
    size: i32,
    t_enter: f32,
    normal: IVec3,
    material: u8,
    iterations: u32,
) -> Hit {
    let pe = r.o + r.d * t_enter - (cell_min - r.anchor).as_vec3();
    let v = pe
        .floor()
        .as_ivec3()
        .clamp(IVec3::ZERO, IVec3::splat(size - 1));
    let n = if normal == IVec3::ZERO {
        let vmin = (cell_min + v - r.anchor).as_vec3();
        let tn = first_t_next(r.o, r.inv_d, r.step, vmin, 1.0);
        entry_face(tn, r.inv_d.abs(), r.step)
    } else {
        normal
    };
    Hit {
        t: t_enter,
        normal: n,
        material,
        level: r.lod,
        voxel: cell_min + v,
        iterations,
        object: None,
    }
}

/// Where the chunk walk leaves the cube of empty cells within `k - 1` of
/// `cell` (`k >= 2`, from a [`distance::LevelDistances`] field): the new cell, its
/// `t_next`, its entry `t` and the axis of the step that entered it. The
/// walk leaves the cube with its k-th step on some axis; the per-axis
/// crossing values are replayed with the walk's own additions and merged
/// in the walk's order (smallest `t`, ties x then y then z), so the state
/// is bit for bit the one the step-by-step walk reaches (Rust twin of
/// `jump_empty_cube` in `trace.wgsl`; maths in
/// `docs/systems/traversal-math.md` §12).
fn jump_empty_cube(
    cell: IVec3,
    t_next: Vec3,
    t_delta: Vec3,
    step: IVec3,
    k: u32,
) -> (IVec3, Vec3, f32, usize) {
    // The t of the k-th crossing on each axis.
    let mut tk = t_next;
    for _ in 1..k {
        tk += t_delta;
    }
    let axis = argmin(tk);
    let exit = tk[axis];
    // Crossings per axis up to and including the exit, in walk order.
    let mut n = IVec3::ZERO;
    let mut tn = t_next;
    for a in 0..3 {
        for _ in 0..k {
            if !(tn[a] < exit || (tn[a] == exit && a <= axis)) {
                break;
            }
            n[a] += 1;
            tn[a] += t_delta[a];
        }
    }
    (cell + step * n, tn, exit, axis)
}

impl World {
    /// Chunk DDA over one level's window between `t0` and `t1`. A run of
    /// unloaded chunks is reported as [`LevelTrace::Unloaded`] unless this
    /// is the coarsest level, where unloaded reads as air.
    pub(super) fn trace_level(
        &self,
        li: usize,
        ray: &Ray,
        t0: f32,
        t1: f32,
        it: &mut u32,
        skips: TraceSkips,
    ) -> LevelTrace {
        let can_fall_back = li + 1 < self.levels.len();
        let level = &self.levels[li];
        let s = voxels_per_m(level.lod);
        let d = ray.dir * s;
        let r = LevelRay {
            o: ray.origin * s,
            anchor: ray.anchor_at(level.lod),
            d,
            inv_d: 1.0 / d,
            step: d.signum().as_ivec3(),
            lod: level.lod,
        };
        // The traced box: a simulation margin's chunks are never read.
        let lo = level.trace_origin();
        let hi = level.max_chunk() - level.trace_margin_v() - 1;
        let field = skips.jumps.and_then(|j| j.level(li, level));
        // Foliage sways at this level: the chunk's bricks are walked by
        // the foliage twins (raycast/foliage.rs).
        let sway = skips
            .sway
            .filter(|p| p.is_on() && li < crate::sway::SWAY_LEVELS);
        let p = r.o + r.d * t0;
        let mut cell = ((p / 64.0).floor().as_ivec3() + r.anchor / 64).clamp(lo, hi);
        let mut t_next = first_t_next(r.o, r.inv_d, r.step, (cell * 64 - r.anchor).as_vec3(), 64.0);
        let t_delta = (64.0 * r.inv_d).abs();
        let mut t_enter = t0;
        let mut normal = IVec3::ZERO; // unknown until the first step
        // Entry `t` of the current run of unloaded chunks, if in one.
        let mut run_start: Option<f32> = None;
        for _ in 0..MAX_CHUNK_STEPS {
            if t_enter > t1 || *it >= MAX_TOTAL_ITERATIONS {
                break;
            }
            *it += 1;
            let kind = level.table[level.slot_of(cell)].kind();
            if can_fall_back && kind == ChunkRefKind::Unloaded {
                run_start.get_or_insert(t_enter);
            } else if let Some(start) = run_start {
                return LevelTrace::Unloaded {
                    t_enter: start,
                    t_exit: t_enter,
                };
            } else {
                match kind {
                    ChunkRefKind::Pool(ci) if sway.is_some() => {
                        let t_cell_exit = t_next.min_element().min(t1);
                        if let Some(params) = sway
                            && let Some(h) = self.trace_chunk_foliage(
                                li,
                                &r,
                                ci,
                                cell,
                                t_enter,
                                t_cell_exit,
                                normal,
                                params,
                                it,
                            )
                        {
                            return LevelTrace::Hit(h);
                        }
                    }
                    ChunkRefKind::Pool(ci) => {
                        let t_cell_exit = t_next.min_element().min(t1);
                        let bx = if skips.boxes {
                            BrickBox::of_mask(&self.chunks.get(ci).brick_occupancy)
                        } else {
                            BrickBox::FULL
                        };
                        let hit = self.trace_chunk_in_box(
                            &r,
                            ci,
                            cell,
                            t_enter,
                            t_cell_exit,
                            normal,
                            bx,
                            it,
                        );
                        if let Some(h) = hit {
                            return LevelTrace::Hit(h);
                        }
                    }
                    ChunkRefKind::Uniform(m) => {
                        return LevelTrace::Hit(uniform_cell_hit(
                            &r,
                            cell * 64,
                            64,
                            t_enter,
                            normal,
                            m,
                            *it,
                        ));
                    }
                    ChunkRefKind::Empty => {
                        // Chebyshev jump: every cell within k - 1 of this
                        // one is empty; continue where the walk leaves
                        // that cube, in the walk's own arithmetic.
                        let k = field.map_or(0, |f| f.at(cell) as u32);
                        if k >= 2 {
                            let (c, tn, te, axis) =
                                jump_empty_cube(cell, t_next, t_delta, r.step, k);
                            (cell, t_next, t_enter) = (c, tn, te);
                            normal = IVec3::ZERO;
                            normal[axis] = -r.step[axis];
                            if cell.cmplt(lo).any() || cell.cmpgt(hi).any() {
                                break;
                            }
                            continue;
                        }
                    }
                    ChunkRefKind::Unloaded => {}
                }
            }
            let axis = argmin(t_next);
            t_enter = t_next[axis];
            cell[axis] += r.step[axis];
            t_next[axis] += t_delta[axis];
            normal = IVec3::ZERO;
            normal[axis] = -r.step[axis];
            if cell[axis] < lo[axis] || cell[axis] > hi[axis] {
                break;
            }
        }
        match run_start {
            Some(start) => LevelTrace::Unloaded {
                t_enter: start,
                t_exit: t_enter.min(t1),
            },
            None => LevelTrace::Miss,
        }
    }

    /// Brick DDA inside chunk pool entry `ci` at chunk coord `chunk`,
    /// clipped to the chunk's tight brick box.
    #[allow(clippy::too_many_arguments)] // mirrors the shader's flat signature
    pub(crate) fn trace_chunk(
        &self,
        r: &LevelRay,
        ci: u32,
        chunk: IVec3,
        t0: f32,
        t1: f32,
        entry_normal: IVec3,
        it: &mut u32,
    ) -> Option<Hit> {
        let bx = BrickBox::of_mask(&self.chunks.get(ci).brick_occupancy);
        self.trace_chunk_in_box(r, ci, chunk, t0, t1, entry_normal, bx, it)
    }

    /// Brick DDA inside chunk pool entry `ci` at chunk coord `chunk` that
    /// reads only cells inside `bx` (which must hold every non-empty
    /// brick): the cells before the box are stepped over without a mask
    /// read or an iteration, and the walk ends at the first cell past the
    /// box on any axis. It steps through the same cells with the same
    /// arithmetic as the walk over the whole chunk ([`BrickBox::FULL`]),
    /// so the hit is the same (`trace_chunk` with `TRACE_BOXES` in
    /// `trace.wgsl`).
    #[allow(clippy::too_many_arguments)] // mirrors the shader's flat signature
    fn trace_chunk_in_box(
        &self,
        r: &LevelRay,
        ci: u32,
        chunk: IVec3,
        t0: f32,
        t1: f32,
        entry_normal: IVec3,
        bx: BrickBox,
        it: &mut u32,
    ) -> Option<Hit> {
        let data = self.chunks.get(ci);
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
        // The walk ends at the first cell past the box in its direction
        // (with the full box: the first cell outside the chunk).
        let fwd = r.step.cmpgt(IVec3::ZERO);
        let last = IVec3::select(fwd, bx.hi, bx.lo);
        let past = |c: IVec3| ((c - last) * r.step).cmpgt(IVec3::ZERO).any();
        if past(cell) {
            return None;
        }
        // Step over the cells before the box (on any axis): all empty.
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
            if data.is_occupied(bi) {
                let brick_min = base + cell * 8;
                match data.bricks[bi].kind() {
                    BrickRefKind::Uniform(m) => {
                        // Hit at the brick entry face.
                        return Some(uniform_cell_hit(r, brick_min, 8, t_enter, normal, m, *it));
                    }
                    BrickRefKind::Pool(pi) => {
                        let t_cell_exit = t_next.min_element().min(t1);
                        let hit =
                            self.trace_brick(r, pi, brick_min, t_enter, t_cell_exit, normal, it);
                        if hit.is_some() {
                            return hit;
                        }
                    }
                    BrickRefKind::Empty => {}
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

    /// Voxel DDA inside brick pool entry `pi` whose min voxel is `brick_min`.
    /// Reads the occupancy mask once and the material byte only on a hit.
    #[allow(clippy::too_many_arguments)] // mirrors the shader's flat signature
    fn trace_brick(
        &self,
        r: &LevelRay,
        pi: u32,
        brick_min: IVec3,
        t0: f32,
        t1: f32,
        entry_normal: IVec3,
        it: &mut u32,
    ) -> Option<Hit> {
        let brick = self.bricks.get(pi);
        let occ = brick.occupancy;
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
            let i = brick_index(cell.x as u32, cell.y as u32, cell.z as u32);
            if (occ[i >> 6] >> (i & 63)) & 1 != 0 {
                let material = brick.voxels[i];
                let n = if normal == IVec3::ZERO {
                    entry_face(t_next, t_delta, r.step)
                } else {
                    normal
                };
                return Some(Hit {
                    t: t_enter,
                    normal: n,
                    material,
                    level: r.lod,
                    voxel: brick_min + cell,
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
