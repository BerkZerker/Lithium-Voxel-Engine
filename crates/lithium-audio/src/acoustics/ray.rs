//! The default estimator, [`RayAcoustics`] (split from `acoustics.rs`,
//! whose module docs give the method).

use glam::{IVec3, Quat, Vec3};
use lithium_core::World;

use crate::frame::AudioFrame;

use super::{
    AcousticMaterials, AcousticResult, Acoustics, DETOUR_PROBES, DETOUR_REFINE, DRIP_RANGE_M, HIGH,
    LISTENER_RAYS, MID, OCCLUSION_RAYS, Occlusion, OcclusionQuery, RAY_RANGE_M, RoomEstimate,
    SOURCE_SLACK_M, SPEED_OF_SOUND, T60_RANGE, cutoff, golden_directions, maekawa_db,
};

/// A traced ray's outcome.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct RayHit {
    t: f32,
    hit: bool,
    normal: IVec3,
    material: u8,
    /// CPU time of the trace, microseconds.
    us: f32,
}

#[derive(Debug, Clone, Copy)]
struct RayJob {
    origin: Vec3,
    dir: Vec3,
    t_max: f32,
}

fn trace(world: &World, frame: AudioFrame, j: &RayJob) -> RayHit {
    let start = std::time::Instant::now();
    let r = world.trace(frame.ray(j.origin, j.dir), 0.0, j.t_max);
    let us = start.elapsed().as_secs_f32() * 1e6;
    match r.hit {
        Some(h) => RayHit {
            t: h.t,
            hit: true,
            normal: h.normal,
            material: h.material,
            us,
        },
        None => RayHit {
            t: j.t_max,
            hit: false,
            normal: IVec3::ZERO,
            material: 0,
            us,
        },
    }
}

/// The default acoustics: voxel rays on the calling thread (see the
/// module docs).
pub struct RayAcoustics {
    materials: AcousticMaterials,
    dirs: Vec<Vec3>,
    jobs: Vec<RayJob>,
    hits: Vec<RayHit>,
    targets: Vec<[Vec3; OCCLUSION_RAYS]>,
    first: Vec<RayHit>,
    back: Vec<RayHit>,
    back_of: Vec<usize>,
    blocked: Vec<usize>,
    /// This update's frame (the rays' anchor).
    frame: AudioFrame,
}

impl RayAcoustics {
    /// Acoustics over `materials`.
    pub fn new(materials: AcousticMaterials) -> Self {
        Self {
            materials,
            dirs: golden_directions(LISTENER_RAYS),
            jobs: Vec::new(),
            hits: Vec::new(),
            targets: Vec::new(),
            first: Vec::new(),
            back: Vec::new(),
            back_of: Vec::new(),
            blocked: Vec::new(),
            frame: AudioFrame::default(),
        }
    }

    /// Trace `self.jobs` into `self.hits` (in job order); returns the
    /// rays' summed CPU microseconds.
    fn run(&mut self, world: &World) -> f32 {
        let (jobs, hits, frame) = (&self.jobs, &mut self.hits, self.frame);
        hits.clear();
        hits.extend(jobs.iter().map(|j| trace(world, frame, j)));
        hits.iter().map(|h| h.us).sum()
    }

    fn room(&self, listener: Vec3, rot: Quat, hits: &[RayHit]) -> RoomEstimate {
        let n = LISTENER_RAYS as f32;
        let w = 4.0 * std::f32::consts::PI / n;
        let (mut v, mut s, mut a) = (0.0f32, 0.0f32, 0.0f32);
        let (mut up_open, mut up_all, mut hits_n) = (0.0f32, 0.0f32, 0usize);
        let mut drips = [None; 2];
        let mut ts: [f32; LISTENER_RAYS] = [0.0; LISTENER_RAYS];
        for (i, h) in hits.iter().enumerate() {
            let d = rot * self.dirs[i];
            v += h.t.powi(3);
            ts[i] = h.t;
            if h.hit {
                hits_n += 1;
                let cos = (d.dot(h.normal.as_vec3())).abs().max(0.2);
                let area = h.t * h.t / cos;
                s += area;
                a += area * self.materials.absorption[h.material as usize][MID];
                if h.normal.y == -1
                    && d.y > 0.3
                    && h.t <= DRIP_RANGE_M
                    && self.materials.drips[h.material as usize]
                    && let Some(slot) = drips.iter_mut().find(|p| p.is_none())
                {
                    *slot = Some(listener + d * (h.t - 0.05));
                }
            } else {
                // An open window: absorbs everything.
                let area = RAY_RANGE_M * RAY_RANGE_M;
                s += area;
                a += area;
            }
            if d.y > 0.0 {
                up_all += d.y;
                if !h.hit {
                    up_open += d.y;
                }
            }
        }
        let volume = w / 3.0 * v;
        let surface = (w * s).max(1e-3);
        let absorption_area = w * a;
        let alpha = (absorption_area / surface).clamp(1e-4, 0.9999);
        let mfp = 4.0 * volume / surface;
        let t60_raw = 6.0 * std::f32::consts::LN_10 / SPEED_OF_SOUND * mfp / -(1.0 - alpha).ln();
        ts.sort_by(f32::total_cmp);
        let t10 = ts[LISTENER_RAYS / 10];
        RoomEstimate {
            volume,
            surface,
            mean_free_path: mfp,
            alpha,
            absorption_area,
            t60: t60_raw.clamp(T60_RANGE.0, T60_RANGE.1),
            t60_raw,
            critical_distance: (absorption_area / (1.0 - alpha) / (16.0 * std::f32::consts::PI))
                .sqrt(),
            predelay: (2.0 * t10 / SPEED_OF_SOUND).min(crate::mixer::reverb::MAX_PREDELAY_S),
            openness: if up_all > 0.0 { up_open / up_all } else { 0.0 },
            enclosure: hits_n as f32 / n,
            drips,
        }
    }
}

/// The 4 jitter points of emitter `q` (hashed from its index and the
/// update, so they move between updates).
fn jitter_points(q: &OcclusionQuery, update: u64) -> [Vec3; OCCLUSION_RAYS] {
    std::array::from_fn(|k| {
        let h = lithium_core::hash::hash3(update as u32, q.emitter as i32, k as i32, 0x0CC1);
        let u = |s: u32| lithium_core::hash::unit(lithium_core::hash::hash_u32(h ^ s)) * 2.0 - 1.0;
        q.position + Vec3::new(u(1), u(2) * 0.5, u(3)) * q.radius
    })
}

impl Acoustics for RayAcoustics {
    fn update(
        &mut self,
        world: &World,
        frame: AudioFrame,
        listener: Vec3,
        queries: &[OcclusionQuery],
        update: u64,
        out: &mut AcousticResult,
    ) {
        let start = std::time::Instant::now();
        self.frame = frame;
        // A hashed rotation of the sphere per update.
        let h = lithium_core::hash::hash_u32(update as u32 ^ 0xAC05);
        let axis = Vec3::new(
            lithium_core::hash::unit(h) - 0.5,
            lithium_core::hash::unit(lithium_core::hash::next(h)) - 0.5,
            lithium_core::hash::unit(lithium_core::hash::next(lithium_core::hash::next(h))) - 0.5,
        )
        .try_normalize()
        .unwrap_or(Vec3::Y);
        let rot = Quat::from_axis_angle(
            axis,
            lithium_core::hash::unit(h ^ 0x51) * std::f32::consts::TAU,
        );
        // Listener rays and every emitter's jittered rays.
        self.jobs.clear();
        for d in &self.dirs {
            self.jobs.push(RayJob {
                origin: listener,
                dir: rot * *d,
                t_max: RAY_RANGE_M,
            });
        }
        let mut targets = std::mem::take(&mut self.targets);
        targets.clear();
        for q in queries {
            let pts = jitter_points(q, update);
            for p in pts {
                let v = p - listener;
                let d = v.length().max(1e-3);
                self.jobs.push(RayJob {
                    origin: listener,
                    dir: v / d,
                    t_max: (d - SOURCE_SLACK_M).max(0.0),
                });
            }
            targets.push(pts);
        }
        let mut us = self.run(world);
        let mut rays = self.jobs.len();
        out.room = self.room(listener, rot, &self.hits[..LISTENER_RAYS]);
        let mut first = std::mem::take(&mut self.first);
        first.clear();
        first.extend_from_slice(&self.hits[LISTENER_RAYS..]);
        // For each blocked ray, a ray back from the point bounds the
        // wall's thickness.
        self.jobs.clear();
        let mut back_of = std::mem::take(&mut self.back_of);
        back_of.clear();
        back_of.resize(first.len(), usize::MAX);
        for (qi, pts) in targets.iter().enumerate() {
            for (k, p) in pts.iter().enumerate() {
                let i = qi * OCCLUSION_RAYS + k;
                if first[i].hit {
                    let v = listener - *p;
                    let d = v.length().max(1e-3);
                    back_of[i] = self.jobs.len();
                    self.jobs.push(RayJob {
                        origin: *p,
                        dir: v / d,
                        t_max: d,
                    });
                }
            }
        }
        us += self.run(world);
        rays += self.jobs.len();
        let mut back = std::mem::take(&mut self.back);
        back.clear();
        back.extend_from_slice(&self.hits);
        out.occlusion.clear();
        let mut blocked_queries = std::mem::take(&mut self.blocked);
        blocked_queries.clear();
        for (qi, q) in queries.iter().enumerate() {
            let mut open = 0usize;
            let mut tau_sum = 0.0f32;
            let mut tau_high_sum = 0.0f32;
            for (k, &p) in targets[qi].iter().enumerate() {
                let i = qi * OCCLUSION_RAYS + k;
                let f = first[i];
                if !f.hit {
                    open += 1;
                    continue;
                }
                let d = (p - listener).length();
                let b = back[back_of[i]];
                let t_back = if b.hit { b.t } else { 0.0 };
                let thick = (d - f.t - t_back).clamp(1.0 / 16.0, 8.0);
                let per_m = self.materials.transmission[f.material as usize][MID];
                tau_sum += per_m.max(1e-6).powf(thick);
                let per_m_high = self.materials.transmission[f.material as usize][HIGH];
                tau_high_sum += per_m_high.max(1e-6).powf(thick);
            }
            let blocked = OCCLUSION_RAYS - open;
            let f = open as f32 / OCCLUSION_RAYS as f32;
            let (tau, tau_high) = if blocked > 0 {
                (tau_sum / blocked as f32, tau_high_sum / blocked as f32)
            } else {
                (1.0, 1.0)
            };
            if open == 0 {
                blocked_queries.push(qi);
            }
            out.occlusion.push(Occlusion {
                emitter: q.emitter,
                open_fraction: f,
                transmission: tau,
                transmission_high: tau_high,
                diffraction_db: 0.0,
                detour: None,
                gain: f + (1.0 - f) * tau,
                cutoff_hz: cutoff(f, tau_high),
            });
        }
        // Detours around fully blocked emitters.
        for &qi in &blocked_queries {
            let q = queries[qi];
            let hit_t = first[qi * OCCLUSION_RAYS].t;
            let to = q.position - listener;
            let dist = to.length().max(1e-3);
            let dir = to / dist;
            let h = listener + dir * hit_t;
            let side = dir.cross(Vec3::Y).try_normalize().unwrap_or(Vec3::X);
            let candidates: [Vec3; DETOUR_PROBES] = [
                h + Vec3::Y * 1.0,
                h + Vec3::Y * 2.0,
                h + side * 2.0,
                h - side * 2.0,
                h + Vec3::Y * 4.0,
                h + Vec3::Y * 8.0,
            ];
            let found = self.first_visible(
                world,
                listener,
                q.position,
                &candidates,
                (&mut rays, &mut us),
            );
            if let Some(k) = found {
                // Refine between the blocking hit and the found point.
                let mut lo = h;
                let mut hi = candidates[k];
                for _ in 0..DETOUR_REFINE {
                    let mid = (lo + hi) * 0.5;
                    if self
                        .first_visible(world, listener, q.position, &[mid], (&mut rays, &mut us))
                        .is_some()
                    {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                let delta = listener.distance(hi) + hi.distance(q.position) - dist;
                let loss = maekawa_db(delta);
                let g_diff = 10f32.powf(-loss / 20.0);
                let o = &mut out.occlusion[qi];
                o.diffraction_db = loss;
                o.detour = Some(hi);
                o.gain = o.transmission.max(g_diff);
                o.cutoff_hz = cutoff(0.0, o.transmission_high).max(2000.0 * g_diff.sqrt());
            }
        }
        self.targets = targets;
        self.first = first;
        self.back = back;
        self.back_of = back_of;
        self.blocked = blocked_queries;
        out.rays = rays;
        out.ray_us = us;
        out.ms = start.elapsed().as_secs_f32() * 1000.0;
    }
}

impl RayAcoustics {
    /// The first of `points` visible from both `a` and `b` (2 rays each,
    /// all traced together).
    fn first_visible(
        &mut self,
        world: &World,
        a: Vec3,
        b: Vec3,
        points: &[Vec3],
        (rays, us): (&mut usize, &mut f32),
    ) -> Option<usize> {
        self.jobs.clear();
        for p in points {
            for (from, to) in [(a, *p), (*p, b)] {
                let v = to - from;
                let d = v.length().max(1e-3);
                self.jobs.push(RayJob {
                    origin: from,
                    dir: v / d,
                    t_max: (d - 0.05).max(0.0),
                });
            }
        }
        *us += self.run(world);
        *rays += self.jobs.len();
        (0..points.len()).find(|&k| !self.hits[2 * k].hit && !self.hits[2 * k + 1].hit)
    }
}
