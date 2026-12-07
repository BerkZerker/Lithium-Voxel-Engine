//! Sequential impulses over every contact of a step (Catto's projected
//! Gauss-Seidel), warm-started from the previous step's impulses, then
//! the position push-out.

use glam::{Mat3, Vec3};

use super::body::{Body, WORLD};
use super::contacts::{Contact, ContactKey};
use crate::consts::VOXELS_PER_METER;

/// Penetration (metres) left uncorrected so resting contacts persist.
const SLOP_M: f32 = 0.25 / VOXELS_PER_METER as f32;
/// Fraction of the remaining penetration removed per step.
const PUSH_OUT: f32 = 0.8;
/// Largest push-out per step (metres).
const MAX_PUSH_M: f32 = 2.0 / VOXELS_PER_METER as f32;
/// Approach speeds below this do not bounce (m/s).
const BOUNCE_MIN_SPEED: f32 = 0.6;
/// A cached impulse is reused only while the contact normal stays
/// within about 25 degrees of the cached one.
const WARM_NORMAL_DOT: f32 = 0.9;

/// Last step's accumulated impulses, keyed by [`ContactKey`] and kept
/// sorted, so lookups are binary searches and nothing depends on hash
/// order. Two buffers swap each step; neither is reallocated once warm.
/// World state (`World::contact_warm`): saves keep it and the state hash
/// folds it, so a load goes on as the run did.
#[derive(Debug, Clone, Default)]
pub(crate) struct WarmCache {
    prev: Vec<WarmStart>,
    next: Vec<WarmStart>,
}

/// One contact's impulses at the end of a step, the start of the same
/// contact's next step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WarmStart {
    pub(crate) key: ContactKey,
    /// The contact normal (out of the other body).
    pub(crate) n: Vec3,
    /// Accumulated normal impulse.
    pub(crate) jn: f32,
    /// Accumulated friction impulse.
    pub(crate) jt: Vec3,
}

impl WarmCache {
    fn lookup(&self, key: ContactKey) -> Option<&WarmStart> {
        self.prev
            .binary_search_by_key(&key, |c| c.key)
            .ok()
            .map(|i| &self.prev[i])
    }

    /// Remember this step's impulses for the next step (and forget the
    /// previous step's: a contact that did not recur starts cold).
    pub(super) fn store(&mut self, contacts: &[Contact]) {
        self.next.clear();
        self.next.extend(contacts.iter().map(|c| WarmStart {
            key: c.key,
            n: c.n,
            jn: c.jn,
            jt: c.jt,
        }));
        self.next.sort_unstable_by_key(|c| c.key);
        std::mem::swap(&mut self.prev, &mut self.next);
    }

    /// Forget everything.
    pub(crate) fn clear(&mut self) {
        self.prev.clear();
    }

    /// Every cached contact, in key order.
    pub(crate) fn entries(&self) -> &[WarmStart] {
        &self.prev
    }

    /// The cached contacts whose sample belongs to object `serial`, in
    /// key order.
    pub(crate) fn of_owner(&self, serial: u64) -> &[WarmStart] {
        let lo = self.prev.partition_point(|c| c.key.owner < serial);
        let hi = self.prev.partition_point(|c| c.key.owner <= serial);
        &self.prev[lo..hi]
    }

    /// Replace the cache with `entries` (a save's, in strictly increasing
    /// key order: the reader checks it).
    pub(crate) fn restore(&mut self, entries: Vec<WarmStart>) {
        debug_assert!(
            entries.windows(2).all(|w| w[0].key < w[1].key),
            "warm starts restored in key order"
        );
        self.prev = entries;
    }

    /// Cached contacts (for tests).
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.prev.len()
    }
}

/// The velocity state the iterations work on: one cache line per body,
/// with the static world as an extra body of zero inverse mass at the end,
/// so a contact never branches on what it touches.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SolverBody {
    v: Vec3,
    w: Vec3,
    inv_mass: f32,
    inv_i: Mat3,
}

impl SolverBody {
    /// Body `b`'s velocities and inverse mass.
    pub(super) fn of(b: &Body) -> Self {
        Self {
            v: b.v,
            w: b.w,
            inv_mass: b.inv_mass,
            inv_i: b.inv_i,
        }
    }

    /// The static world: never moves, never moved.
    pub(super) fn world() -> Self {
        Self {
            inv_i: Mat3::ZERO,
            ..Default::default()
        }
    }

    /// Write the solved velocities back to `b`.
    pub(super) fn store(&self, b: &mut Body) {
        b.v = self.v;
        b.w = self.w;
    }
}

#[inline]
fn point_velocity(b: &SolverBody, r: Vec3) -> Vec3 {
    b.v + b.w.cross(r)
}

/// Inverse effective mass of `b` at arm `r` along unit `d`.
#[inline]
fn inv_mass_along(b: &SolverBody, r: Vec3, d: Vec3) -> f32 {
    b.inv_mass + d.dot((b.inv_i * r.cross(d)).cross(r))
}

/// Apply impulse `p` at contact `c`: `+p` to `a`, `-p` to `b`.
#[inline]
fn apply_pair(sb: &mut [SolverBody], c: &Contact, p: Vec3) {
    let a = &mut sb[c.ia as usize];
    a.v += p * a.inv_mass;
    a.w += a.inv_i * c.ra.cross(p);
    let b = &mut sb[c.ib as usize];
    b.v -= p * b.inv_mass;
    b.w -= b.inv_i * c.rb.cross(p);
}

/// Effective masses and restitution targets (each contact's own
/// restitution) from the velocities after gravity, over solver bodies
/// `sb` (the contacts' `ia`, `ib` index it); then, with `warm` > 0, start
/// every contact found in `cache` with the same normal from `warm` times
/// last step's impulses (the friction part projected onto the new tangent
/// plane and clamped to the cone) and apply them.
pub(super) fn prepare(
    sb: &mut [SolverBody],
    contacts: &mut [Contact],
    cache: &WarmCache,
    warm: f32,
) {
    for c in contacts.iter_mut() {
        let (a, b) = (&sb[c.ia as usize], &sb[c.ib as usize]);
        c.ran = c.ra.cross(c.n);
        c.rbn = c.rb.cross(c.n);
        c.ian = a.inv_i * c.ran;
        c.ibn = b.inv_i * c.rbn;
        c.kn = a.inv_mass + b.inv_mass + c.ran.dot(c.ian) + c.rbn.dot(c.ibn);
        let vn = (point_velocity(a, c.ra) - point_velocity(b, c.rb)).dot(c.n);
        c.bias = if vn < -BOUNCE_MIN_SPEED {
            -c.restitution * vn
        } else {
            0.0
        };
    }
    if warm <= 0.0 {
        return;
    }
    for c in contacts.iter_mut() {
        let Some(prev) = cache.lookup(c.key) else {
            continue;
        };
        if prev.n.dot(c.n) < WARM_NORMAL_DOT {
            continue;
        }
        c.jn = warm * prev.jn;
        let jt = warm * (prev.jt - c.n * prev.jt.dot(c.n));
        c.jt = jt.clamp_length_max(c.friction * c.jn);
        let p = c.n * c.jn + c.jt;
        apply_pair(sb, c, p);
    }
}

/// `iterations` rounds over every contact in order: the normal row
/// (accumulated impulse clamped to be non-negative), then the friction
/// row (accumulated impulse clamped to the disc of radius the contact's
/// friction times the normal impulse).
pub(super) fn iterate(sb: &mut [SolverBody], contacts: &mut [Contact], iterations: usize) {
    for _ in 0..iterations {
        for c in contacts.iter_mut() {
            let (ia, ib) = (c.ia as usize, c.ib as usize);
            let vn = {
                let (a, b) = (&sb[ia], &sb[ib]);
                c.n.dot(a.v - b.v) + a.w.dot(c.ran) - b.w.dot(c.rbn)
            };
            let jn = (c.jn + (c.bias - vn) / c.kn).max(0.0);
            let dj = jn - c.jn;
            c.jn = jn;
            {
                let a = &mut sb[ia];
                a.v += c.n * (dj * a.inv_mass);
                a.w += c.ian * dj;
            }
            {
                let b = &mut sb[ib];
                b.v -= c.n * (dj * b.inv_mass);
                b.w -= c.ibn * dj;
            }

            let (a, b) = (&sb[ia], &sb[ib]);
            let vel = point_velocity(a, c.ra) - point_velocity(b, c.rb);
            let vt = vel - c.n * vel.dot(c.n);
            let len = vt.length();
            if len > 1e-6 {
                let t = vt / len;
                let kt = inv_mass_along(a, c.ra, t) + inv_mass_along(b, c.rb, t);
                let mut jt = c.jt - t * (len / kt);
                let limit = c.friction * c.jn;
                if jt.length() > limit {
                    jt = jt.normalize_or_zero() * limit;
                }
                let p = jt - c.jt;
                c.jt = jt;
                apply_pair(sb, c, p);
            }
        }
    }
}

/// Gather each movable body's position correction: per contact, the
/// penetration beyond the slop along the normal, shared between the two
/// bodies by inverse mass; a body moves by [`PUSH_OUT`] times the mean
/// over its contacts, at most [`MAX_PUSH_M`]. Also counts contacts per
/// body.
pub(super) fn push_out(bodies: &mut [Body], contacts: &[Contact]) {
    for c in contacts {
        let im = |i: u32| {
            if i == WORLD {
                0.0
            } else {
                bodies[i as usize].inv_mass
            }
        };
        let (ia, ib) = (im(c.a), im(c.b));
        let corr = c.n * (c.depth - SLOP_M).max(0.0) / (ia + ib);
        for (i, share) in [(c.a, ia), (c.b, -ib)] {
            if i != WORLD {
                let b = &mut bodies[i as usize];
                b.touching += 1;
                b.push += corr * share;
            }
        }
    }
    for b in bodies.iter_mut().filter(|b| b.touching > 0) {
        b.push = (b.push / b.touching as f32 * PUSH_OUT).clamp_length_max(MAX_PUSH_M);
    }
}
