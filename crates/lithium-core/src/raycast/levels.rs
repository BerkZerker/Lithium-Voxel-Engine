//! The level loop: [`World`]'s trace entry points, each running the
//! nested DDAs of [`walk`](super::walk) level by level, finest first, with
//! the coarser-level fallback over unloaded chunks and the level choice by
//! distance (`select_level_rel`, the CPU twin of `trace.wgsl`'s
//! `select_level`).

use super::*;

impl World {
    /// First hit along `ray` within `[0, t_max]`, or `None`.
    pub fn raycast(&self, ray: Ray, t_max: f32) -> Option<Hit> {
        self.trace(ray, 0.0, t_max).hit
    }

    /// [`World::trace_from_level`] crossing translucent voxels: the first
    /// opaque (or object) hit and the light the translucent voxels before
    /// it took ([`TraceResult::transmission`]). What refracted, shadow
    /// and bounce rays use.
    pub fn trace_through(&self, ray: Ray, t_min: f32, t_max: f32, min_level: usize) -> TraceResult {
        self.trace_with_skips(
            ray,
            t_min,
            t_max,
            min_level,
            |i| self.levels[i].max_trace_distance,
            TraceSkips::THROUGH,
        )
    }

    /// The multi-level trace from §5: pick the finest level containing
    /// `ray(t)` within its trace distance, trace it to its exit, step into
    /// the next ring, repeat.
    pub fn trace(&self, ray: Ray, t_min: f32, t_max: f32) -> TraceResult {
        self.trace_from_level(ray, t_min, t_max, 0)
    }

    /// [`World::trace`] restricted to levels `>= min_level`. Secondary rays
    /// (shadow, AO, GI) leaving a hit found at level L must use
    /// `min_level = L`: the finer levels hold detail *below* the coarse
    /// surface (any-rule makes coarse geometry fatter), so starting there
    /// self-shadows.
    ///
    /// The world is traced first, then the objects
    /// ([`World::trace_objects`], at every level) up to the world hit; the
    /// nearer hit wins, the world on a tie. Like `trace` in
    /// `trace.wgsl`.
    pub fn trace_from_level(
        &self,
        ray: Ray,
        t_min: f32,
        t_max: f32,
        min_level: usize,
    ) -> TraceResult {
        self.trace_with(ray, t_min, t_max, min_level, |i| {
            self.levels[i].max_trace_distance
        })
    }

    /// [`World::trace_from_level`] with level `i`'s trace distance taken
    /// from `distances[i]` instead of the level's configured one (levels
    /// past the slice keep theirs): what a renderer with per-level
    /// overrides or a LOD bias draws, so a CPU pick lands on the surface
    /// on screen. The world is not changed.
    pub fn trace_with_distances(
        &self,
        ray: Ray,
        t_min: f32,
        t_max: f32,
        min_level: usize,
        distances: &[f32],
    ) -> TraceResult {
        self.trace_with(ray, t_min, t_max, min_level, |i| {
            distances
                .get(i)
                .copied()
                .unwrap_or(self.levels[i].max_trace_distance)
        })
    }

    /// [`World::raycast`] with [`World::trace_with_distances`].
    pub fn raycast_with_distances(&self, ray: Ray, t_max: f32, distances: &[f32]) -> Option<Hit> {
        self.trace_with_distances(ray, 0.0, t_max, 0, distances).hit
    }

    /// [`World::raycast_with_distances`] of the frame as drawn: foliage
    /// swayed by `sway` (the parameters the renderer drew the frame with,
    /// `crate::sway`), so a pick lands on the blade on screen. A swayed
    /// hit reports the voxel where it is drawn; the voxel it shows is
    /// `crate::sway::source_of(hit.voxel, u)` for its class's
    /// displacement `u` there.
    pub fn raycast_shown(
        &self,
        ray: Ray,
        t_max: f32,
        distances: &[f32],
        sway: Option<&crate::sway::SwayParams>,
    ) -> Option<Hit> {
        let dist = |i: usize| {
            distances
                .get(i)
                .copied()
                .unwrap_or(self.levels[i].max_trace_distance)
        };
        let skips = TraceSkips {
            sway,
            ..TraceSkips::DEFAULT
        };
        self.trace_with_skips(ray, 0.0, t_max, 0, dist, skips).hit
    }

    /// The world and object trace with level distances from `dist`.
    fn trace_with(
        &self,
        ray: Ray,
        t_min: f32,
        t_max: f32,
        min_level: usize,
        dist: impl Fn(usize) -> f32 + Copy,
    ) -> TraceResult {
        self.trace_with_skips(ray, t_min, t_max, min_level, dist, TraceSkips::DEFAULT)
    }

    /// [`World::trace_from_level`] taking the given exact skips: the same
    /// hits for any `skips`, with fewer cells read (diagnostics such as
    /// `--trace-report`, and callers that keep a [`ChunkDistances`]).
    pub fn trace_skipping(
        &self,
        ray: Ray,
        t_min: f32,
        t_max: f32,
        min_level: usize,
        skips: TraceSkips,
    ) -> TraceResult {
        self.trace_with_skips(
            ray,
            t_min,
            t_max,
            min_level,
            |i| self.levels[i].max_trace_distance,
            skips,
        )
    }

    /// [`World::trace_with`] taking the given skips.
    fn trace_with_skips(
        &self,
        ray: Ray,
        t_min: f32,
        t_max: f32,
        min_level: usize,
        dist: impl Fn(usize) -> f32 + Copy,
        skips: TraceSkips,
    ) -> TraceResult {
        let w = self.trace_world_with(ray, t_min, t_max, min_level, dist, skips);
        if self.objects.is_empty() {
            return w;
        }
        let o = self.trace_objects(ray, t_min, w.hit.map_or(t_max, |h| h.t));
        // Whichever hit wins carries both traces' steps, as on the GPU.
        // The transmission is the world's up to its hit or end (an object
        // in front of a lake does not cut it: the GPU keeps it as well).
        let iterations = w.iterations + o.iterations;
        TraceResult {
            hit: o.hit.or(w.hit).map(|h| Hit { iterations, ..h }),
            iterations,
            transmission: w.transmission,
        }
    }

    /// The multi-level world trace without objects (`trace_world` in
    /// `trace.wgsl`).
    pub fn trace_world(&self, ray: Ray, t_min: f32, t_max: f32, min_level: usize) -> TraceResult {
        self.trace_world_with(
            ray,
            t_min,
            t_max,
            min_level,
            |i| self.levels[i].max_trace_distance,
            TraceSkips::DEFAULT,
        )
    }

    /// [`World::trace_world`] with level distances from `dist`.
    fn trace_world_with(
        &self,
        ray: Ray,
        t_min: f32,
        t_max: f32,
        min_level: usize,
        dist: impl Fn(usize) -> f32 + Copy,
        skips: TraceSkips,
    ) -> TraceResult {
        let ray = Ray {
            dir: safe_dir(ray.dir),
            ..ray
        };
        let inv_dir = 1.0 / ray.dir;
        let mut iterations = 0u32;
        let mut transmission = Transmission::NONE;
        let mut t = t_min;
        // While falling back over unloaded chunks: the finest level allowed
        // and the `t` at which the trace drops back to `min_level`.
        let mut floor = min_level;
        let mut resume_t = f32::INFINITY;
        // `starts_outside` in `trace.wgsl`.
        let outside = self.levels.get(min_level).is_some_and(|l| {
            let (lo, hi) = (l.trace_min_from(ray.anchor), l.trace_max_from(ray.anchor));
            !(ray.origin.cmpge(lo).all() && ray.origin.cmplt(hi).all())
        });
        for _ in 0..MAX_LEVEL_SWITCHES {
            if t > t_max {
                break;
            }
            if t >= resume_t {
                floor = min_level;
                resume_t = f32::INFINITY;
            }
            let Some(li) = self.select_level_rel(ray.at(t), ray.anchor, t, floor, dist) else {
                if resume_t == f32::INFINITY {
                    break;
                }
                // No coarser level covers the unloaded run: it is air.
                t = resume_t;
                continue;
            };
            let level = &self.levels[li];
            let t_window = ray_box_exit(
                ray.origin,
                inv_dir,
                level.trace_min_from(ray.anchor),
                level.trace_max_from(ray.anchor),
            );
            let mut t_exit = t_max.min(t_window).min(dist(li)).min(resume_t);
            // A ray from outside a finer level's window reads that level
            // from where it enters (`sample_level`). The windows nest: a
            // ray from inside `min_level`'s (every renderer ray) never
            // enters one after leaving it, and from level `li` the next
            // one a ray enters is `li - 1`'s (`finer_entry` in
            // `trace.wgsl`).
            if outside && li > floor {
                let l = &self.levels[li - 1];
                let enter = ray_box_entry(
                    ray.origin,
                    inv_dir,
                    l.trace_min_from(ray.anchor),
                    l.trace_max_from(ray.anchor),
                );
                if enter > t && dist(li - 1) >= enter {
                    t_exit = t_exit.min(enter);
                }
            }
            let eps = level.voxel_size_m() * LEVEL_SWITCH_EPS_VOXELS;
            let mut traced = self.trace_level(li, &ray, t, t_exit, &mut iterations, skips);
            if skips.translucent {
                traced = self.cross_level(
                    li,
                    &ray,
                    traced,
                    t_exit,
                    &mut iterations,
                    skips,
                    &mut transmission,
                );
            }
            match traced {
                LevelTrace::Hit(hit) => {
                    return TraceResult {
                        hit: Some(hit),
                        iterations,
                        transmission,
                    };
                }
                LevelTrace::Unloaded {
                    t_enter,
                    t_exit: run_exit,
                } => {
                    floor = li + 1;
                    resume_t = resume_t.min(run_exit + eps);
                    t = t_enter + eps;
                }
                LevelTrace::Miss => t = t_exit + eps,
            }
            if iterations >= MAX_TOTAL_ITERATIONS {
                break;
            }
        }
        TraceResult {
            hit: None,
            iterations,
            transmission,
        }
    }

    /// The finest level `>= min_level` whose traced box
    /// ([`Level::trace_margin`]) contains point `p`
    /// (in metres from level 0 voxel `anchor`, a [`Ray`]'s frame) and
    /// whose trace distance `dist` reaches `t`.
    fn select_level_rel(
        &self,
        p: Vec3,
        anchor: IVec3,
        t: f32,
        min_level: usize,
        dist: impl Fn(usize) -> f32,
    ) -> Option<usize> {
        (min_level..self.levels.len()).find(|&i| {
            let l = &self.levels[i];
            dist(i) >= t
                && p.cmpge(l.trace_min_from(anchor)).all()
                && p.cmplt(l.trace_max_from(anchor)).all()
        })
    }

    /// The level the tracer reads point `p` (at ray parameter `t`) from:
    /// the finest level `>= min_level` whose window contains `p`, whose
    /// trace distance reaches `t`, and whose chunk at `p` is loaded. The
    /// coarsest level is used even when unloaded (it reads as air).
    pub fn sample_level(&self, p: Vec3, t: f32, min_level: usize) -> Option<usize> {
        let last = self.levels.len().checked_sub(1)?;
        (min_level..self.levels.len()).find(|&i| {
            let l = &self.levels[i];
            l.max_trace_distance >= t
                && l.trace_contains_m(p)
                && (i == last
                    || l.chunk_ref(crate::coords::world_to_chunk(p, l.lod))
                        != crate::refs::ChunkRef::UNLOADED)
        })
    }
}
