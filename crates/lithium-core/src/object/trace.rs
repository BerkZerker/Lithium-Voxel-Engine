//! CPU tracing of objects: the twin of `trace_objects` in
//! `trace.wgsl`. Each object's ray is transformed into object
//! voxel space and traced with the same brick and voxel DDA as world
//! chunks ([`World::trace_chunk`]), chunk by chunk for an object larger
//! than one (the nearest hit of its chunks; the GPU traces each chunk as
//! its own list entry). The objects tested are those in the broad phase's
//! cells along the ray (`object::cull`).

use glam::{IVec3, Vec3};

use super::{ObjectId, ObjectState};
use crate::raycast::{Hit, LevelRay, MAX_TOTAL_ITERATIONS, Ray, TraceResult, safe_dir};
use crate::world::World;

/// Entry and exit parameters of the ray `o + d t` through box `[lo, hi]`
/// (`inv_d = 1 / d`); the box is missed when entry > exit.
#[inline]
pub(crate) fn slab(o: Vec3, inv_d: Vec3, lo: Vec3, hi: Vec3) -> (f32, f32) {
    let a = (lo - o) * inv_d;
    let b = (hi - o) * inv_d;
    (a.min(b).max_element(), a.max(b).min_element())
}

impl World {
    /// The nearest object hit along `ray` within `[t_min, t_max]` (a hit
    /// at exactly `t_max` does not count, so the world wins a tie in
    /// [`World::trace_from_level`]): the lowest `(t, id)` over the objects,
    /// so the first object in id order wins a tie. The GPU traces the same
    /// objects in the order the mirror uploads them (id order unless
    /// there are more than it holds).
    ///
    /// Only the objects in the broad phase's cells along the ray are
    /// tested (`object::cull`, built when the objects change, the twin of
    /// the GPU's object grid walk); the hit is the one a test of every
    /// object finds.
    pub fn trace_objects(&self, ray: Ray, t_min: f32, t_max: f32) -> TraceResult {
        let mut it = 0u32;
        let mut best: Option<(Hit, u32)> = None;
        if !self.objects.is_empty() {
            let cull = self.object_cull.get(self);
            let d = safe_dir(ray.dir);
            let anchor = ray.anchor_m();
            let o = (anchor - cull.origin).as_vec3() + ray.origin;
            cull.grid.walk(o, d, t_min, t_max, |k, window, t_best| {
                if it >= MAX_TOTAL_ITERATIONS {
                    return false;
                }
                let (id, s) = cull.objects[k as usize];
                if let Some(h) = self.trace_object(id, &s, ray, t_min, *t_best, window, &mut it)
                    && (h.t < *t_best || best.is_some_and(|(b, bk)| h.t == b.t && k < bk))
                {
                    *t_best = h.t;
                    best = Some((h, k));
                }
                true
            });
        }
        let mut best = best.map(|(h, _)| h);
        if let Some(h) = &mut best {
            h.iterations = it;
        }
        TraceResult {
            hit: best,
            iterations: it,
            transmission: Default::default(),
        }
    }

    /// Object `id` in pose `s` against `ray` within `[t_min, t_best]`: a
    /// padded world box cull (which also leaves the object to another cell
    /// of the broad phase when the ray enters its box outside `window`),
    /// then the ray in object voxel space against the solid voxel bounds
    /// and the brick and voxel DDA over the object's brick table.
    #[allow(clippy::too_many_arguments)] // the GPU twin's arguments, one per value
    fn trace_object(
        &self,
        id: ObjectId,
        s: &ObjectState,
        ray: Ray,
        t_min: f32,
        t_best: f32,
        (from, to): (f32, f32),
        it: &mut u32,
    ) -> Option<Hit> {
        let o = self.objects.get(id)?;
        let d = safe_dir(ray.dir);
        let inv_d = 1.0 / d;
        let anchor = ray.anchor_m();
        let (wlo, whi) = o.world_bounds_at(s, anchor);
        let (tn, tf) = slab(ray.origin, inv_d, wlo, whi);
        let te = tn.max(t_min);
        if te < from || te > to || te > tf.min(t_best) {
            return None;
        }
        let m = s.world_to_local_matrix(o.shape.com, anchor);
        let lo_ray = (m * ray.origin.extend(1.0)).truncate();
        let ld = safe_dir((m * d.extend(0.0)).truncate());
        let r = LevelRay {
            o: lo_ray,
            anchor: IVec3::ZERO,
            d: ld,
            inv_d: 1.0 / ld,
            step: ld.signum().as_ivec3(),
            lod: 0,
        };
        let (ln, lf) = slab(
            lo_ray,
            r.inv_d,
            o.shape.local_min.as_vec3(),
            o.shape.local_max.as_vec3(),
        );
        let (t0, t1) = (ln.max(t_min), lf.min(t_best));
        if t0 > t1 {
            return None;
        }
        let mut h = if o.parts.is_empty() {
            self.trace_chunk(&r, o.chunk, IVec3::ZERO, t0, t1, IVec3::ZERO, it)?
        } else {
            let mut best: Option<Hit> = None;
            let mut t1 = t1;
            let (blo, bhi) = (o.shape.local_min.as_vec3(), o.shape.local_max.as_vec3());
            for (c, ci) in std::iter::once((IVec3::ZERO, o.chunk)).chain(o.parts.iter().copied()) {
                let lo = (c * super::OBJECT_GRID).as_vec3().max(blo);
                let hi = ((c + 1) * super::OBJECT_GRID).as_vec3().min(bhi);
                let (cn, cf) = slab(lo_ray, r.inv_d, lo, hi);
                let (c0, c1) = (cn.max(t0), cf.min(t1));
                if c0 > c1 {
                    continue;
                }
                if let Some(h) = self.trace_chunk(&r, ci, c, c0, c1, IVec3::ZERO, it)
                    && best.as_ref().is_none_or(|b| h.t < b.t)
                {
                    t1 = h.t;
                    best = Some(h);
                }
            }
            best?
        };
        h.voxel += o.state.voxel_origin;
        h.object = Some(o.serial);
        Some(h)
    }

    /// [`World::trace_objects`] testing every object in id order, without
    /// the broad phase: the reference the broad phase is checked against.
    #[cfg(test)]
    pub(crate) fn trace_objects_brute(&self, ray: Ray, t_min: f32, t_max: f32) -> TraceResult {
        let mut it = 0u32;
        let mut best: Option<Hit> = None;
        let mut t_best = t_max;
        let all = (f32::NEG_INFINITY, f32::INFINITY);
        for (id, o) in self.objects.iter() {
            if it >= MAX_TOTAL_ITERATIONS {
                break;
            }
            let s = o.state;
            if let Some(h) = self.trace_object(id, &s, ray, t_min, t_best, all, &mut it)
                && h.t < t_best
            {
                t_best = h.t;
                best = Some(h);
            }
        }
        if let Some(h) = &mut best {
            h.iterations = it;
        }
        TraceResult {
            hit: best,
            iterations: it,
            transmission: Default::default(),
        }
    }

    /// The world-space unit normal of `hit` (object normals are rotated
    /// out of object axes by the presented pose).
    pub fn hit_normal(&self, hit: &Hit) -> Vec3 {
        let n = hit.normal.as_vec3();
        match hit.object.and_then(|serial| self.object(serial)) {
            Some(o) => (o.state.rotation * n).normalize(),
            None => n,
        }
    }
}
