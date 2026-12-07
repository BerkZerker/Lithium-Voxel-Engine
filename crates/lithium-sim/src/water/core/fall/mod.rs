//! Fall streams: water in the air (water.md "Fall streams and impulses", water-math
//! §25). No particle is simulated: a stream is an analytic arc from its lip
//! and a delay line of the water on it.
//!
//! - **Born at a lip.** A column face whose water drops past its sill by
//!   more than its depth and [`FluidParams::fall_min_drop`](super::FluidParams::fall_min_drop) (an
//!   overfall), a body's outlet over such a drop (a jet when the body
//!   stands over the opening's top), a body's floor opening, a span's
//!   water falling into a lower span of its cell (a ledge into a cave: a
//!   vertical stream), and water placed in the air or spilled over a rim
//!   pour into the stream keyed by the voxel and direction they leave
//!   from (`LipKey`).
//! - **The arc** is the parabola from the exit point and velocity,
//!   traced through the voxels in fixed point (`arc`); its landing and
//!   fall time are cached and traced again only when a write touches a
//!   brick on the path or the exit velocity changes by more than a step.
//! - **The delay line** holds the fill poured at each water step with the
//!   step it lands at (`√(2h/g)` later for a drop of `h`), in order; the
//!   water in it is counted in the core's fill, so the ledger balances
//!   with water in the air.
//! - **Landing:** the fill (and its horizontal momentum, on the faces
//!   ahead of the landing span) goes into the column span holding the
//!   landing voxel, or into the body whose water it meets (waking it
//!   there when it lands faster than the wake head).
//!
//! Streams are kept in key order and every step's pours and landings run in
//! that order, so the result is the same on any thread count.

pub(crate) mod arc;
pub(crate) mod impulse;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use glam::IVec3;
use lithium_core::World;
use rayon::prelude::*;

use super::WaterCore;
use super::body::flood::Reader;
use crate::water::FILL;
use arc::{Hit, Q, Trace};

const F: i64 = FILL as i64;
/// Water steps a stream with nothing in flight is kept (its arc cached)
/// before it goes: one second at 30 steps a second.
const IDLE_STEPS: u32 = 30;
/// The exit velocity may drift until the landing would move this far
/// (Q16 voxels: one) before the arc is traced again.
const RETRACE: i64 = Q;
/// Fastest exit speed a stream takes, Q16 voxels per water step (8: 15
/// m/s at 30 steps a second).
pub(crate) const MAX_EXIT: i64 = 8 * Q;
/// Fewest arcs a pool task traces.
pub(crate) const TRACE_GRAIN: usize = 64;

/// A stream's key: the first voxel of its path and the direction it
/// leaves in (0 +x, 1 -x, 2 +z, 3 -z, 4 down), as (z, y, x, dir) for
/// the key order.
pub(crate) type LipKey = (i32, i32, i32, u8);

/// The key of a stream leaving voxel `v` in direction `dir`.
pub(crate) fn lip_key(v: IVec3, dir: u8) -> LipKey {
    (v.z, v.y, v.x, dir)
}

/// One fall stream (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stream {
    /// Exit point, Q16 voxels.
    pub(crate) from: [i64; 3],
    /// Exit velocity, Q16 voxels per water step (y up).
    pub(crate) vel: [i64; 3],
    /// Open sub-rows it pours from (its width).
    pub(crate) width: u32,
    /// The arc as last traced.
    pub(crate) arc: Trace,
    /// The arc must be traced again before the next pour or landing.
    pub(crate) stale: bool,
    /// The delay line: (water step it lands at, fill, the water steps of
    /// flight it was given when it lands short of the arc's end on the
    /// columns' water, 0 when it flies the whole arc), in step order.
    pub(crate) ring: VecDeque<Entry>,
    /// Water steps since its last pour.
    pub(crate) idle: u32,
}

impl Stream {
    /// Fill in flight.
    pub(crate) fn fill(&self) -> i64 {
        self.ring.iter().map(|e| e.1).sum()
    }

    /// Water steps the traced arc takes to land (at least one).
    pub(crate) fn delay(&self) -> u64 {
        ((self.arc.time + Q / 2) / Q).max(1) as u64
    }

    /// How far along the arc the water of delay line entry `e` is at water
    /// step `now`, Q16 water steps from the exit: the flight it was given
    /// less the steps it has still to fly (water landing short on the
    /// columns' water flies its own, shorter flight).
    pub(crate) fn along(&self, e: &Entry, now: i64) -> i64 {
        let flight = self.flight(e);
        (flight - (e.0 as i64 - now)).clamp(0, flight) * Q
    }

    /// The water steps of flight entry `e` was given: the arc's whole
    /// fall, or less when it lands short on the columns' water.
    pub(crate) fn flight(&self, e: &Entry) -> i64 {
        let delay = self.delay() as i64;
        match e.2 {
            0 => delay,
            d => i64::from(d).min(delay),
        }
    }
}

/// A fall stream's delay line entry (see [`Stream::ring`]).
pub(crate) type Entry = (u64, i64, u32);

/// Where a landing goes, as the caller resolves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Landing {
    pub(crate) hit: Hit,
    pub(crate) fill: i64,
    /// The stream's horizontal velocity, Q16 voxels per water step.
    pub(crate) vel: [i64; 2],
    /// Its width in sub-rows.
    pub(crate) width: u32,
    /// Its exit's vertical velocity, Q16 voxels per water step (y up),
    /// and its drop from the exit to the top of the landing voxel (Q16
    /// voxels): the landing speed, for the splash.
    pub(crate) vy: i64,
    pub(crate) drop: i64,
    /// The voxel it leaves from (the lip's donor side of its exit).
    pub(crate) src: IVec3,
}

/// Every fall stream of one world (see the module docs).
#[derive(Debug, Default)]
pub(crate) struct Streams {
    pub(crate) list: BTreeMap<LipKey, Stream>,
    /// Fill landed into bodies outside the columns' flat form this tick,
    /// for the core to add after the steps.
    pub(crate) into_bodies: BTreeMap<u32, i64>,
    /// Arcs traced in the last tick (the cost).
    pub(crate) traced: u32,
    /// The clock's water step the current tick started at.
    pub(crate) now: u64,
    /// Pours of the columns' step (which never reads the world) whose arc
    /// must be traced first, in order; poured at the tick
    /// ([`Streams::pour_deferred`]). Their fill is in flight.
    pub(crate) deferred: Vec<Deferred>,
}

/// A pour waiting for its arc's trace (see [`Streams::deferred`]).
#[derive(Debug, Clone)]
pub(crate) struct Deferred {
    key: LipKey,
    from: [i64; 3],
    vel: [i64; 3],
    width: u32,
    fill: i64,
    now: u64,
}

impl Streams {
    /// Forget everything.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Fill in flight in every stream (the pours waiting for a trace
    /// too).
    pub(crate) fn fill(&self) -> i64 {
        self.list.values().map(Stream::fill).sum::<i64>()
            + self.deferred.iter().map(|d| d.fill).sum::<i64>()
    }

    /// Streams with water in flight.
    pub(crate) fn flowing(&self) -> u32 {
        self.list.values().filter(|s| !s.ring.is_empty()).count() as u32
    }

    /// A digest of the state, in key order: key, exit, the delay line (its
    /// landings and fill: an entry's shortened flight only places its
    /// drawing).
    pub(crate) fn digest(&self) -> u64 {
        use lithium_core::hash::mix64;
        if self.list.is_empty() {
            return 0;
        }
        let mut h = mix64(0xFA11);
        for (k, s) in &self.list {
            h = mix64(h ^ (k.0 as u32 as u64) << 32 ^ k.1 as u32 as u64);
            h = mix64(h ^ (k.2 as u32 as u64) << 8 ^ k.3 as u64);
            for c in s.from.iter().chain(&s.vel) {
                h = mix64(h ^ *c as u64);
            }
            for (due, f, _) in &s.ring {
                h = mix64(h ^ due.rotate_left(29) ^ *f as u64);
            }
        }
        h
    }

    /// The streams whose path crosses one of `bricks` (global bricks as
    /// (z, y, x), written this tick)
    /// trace their arcs again.
    pub(crate) fn touch(&mut self, bricks: &BTreeSet<(i32, i32, i32)>) {
        if bricks.is_empty() {
            return;
        }
        for s in self.list.values_mut() {
            if !s.stale
                && s.arc
                    .bricks
                    .iter()
                    .any(|b| bricks.contains(&(b.z, b.y, b.x)))
            {
                s.stale = true;
            }
        }
    }

    /// Pour `fill` into stream `key` leaving `from` with `vel` (Q16) at
    /// water step `now`: it lands after the arc's fall time, or sooner when
    /// `surface` gives the water standing at the landing (fill units above
    /// `y = 0`) higher than its voxel. `g` is gravity in Q16 voxels per
    /// step² ([`arc::gravity`]).
    #[allow(clippy::too_many_arguments)] // a pour's parts
    pub(crate) fn pour(
        &mut self,
        rd: Option<&mut Reader<'_>>,
        key: LipKey,
        from: [i64; 3],
        vel: [i64; 3],
        width: u32,
        fill: i64,
        now: u64,
        g: i64,
        surface: &dyn Fn(IVec3) -> Option<i64>,
    ) {
        if fill <= 0 {
            return;
        }
        let Some(rd) = rd else {
            // The columns' step: a pour that would trace its arc (a new
            // stream, one that moved or went stale) waits
            // for the tick; one behind it on the same stream waits too.
            let waits = self.deferred.iter().any(|d| d.key == key) || self.traces(key, from, vel);
            if waits {
                self.deferred.push(Deferred {
                    key,
                    from,
                    vel,
                    width,
                    fill,
                    now,
                });
                return;
            }
            self.pour_traced(key, fill, now, g, surface);
            return;
        };
        let arc = || arc::trace(rd, from, vel, g);
        self.pour_arc(key, from, vel, width, fill, now, g, surface, arc);
    }

    /// Whether a pour into stream `key` leaving `from` with `vel` traces
    /// its arc: a new stream, a stale one, or one whose landing would
    /// move a voxel or more.
    pub(crate) fn traces(&self, key: LipKey, from: [i64; 3], vel: [i64; 3]) -> bool {
        self.list.get(&key).is_none_or(|s| {
            let d = s.delay() as i64;
            s.stale || s.from != from || (0..3).any(|i| (s.vel[i] - vel[i]).abs() * d >= RETRACE)
        })
    }

    /// [`Streams::pour`] with the world at hand, `arc` its arc when it
    /// [`Streams::traces`] it.
    #[allow(clippy::too_many_arguments)] // a pour's parts
    pub(crate) fn pour_arc(
        &mut self,
        key: LipKey,
        from: [i64; 3],
        vel: [i64; 3],
        width: u32,
        fill: i64,
        now: u64,
        g: i64,
        surface: &dyn Fn(IVec3) -> Option<i64>,
        arc: impl FnOnce() -> Trace,
    ) {
        if self.traces(key, from, vel) {
            let s = self.list.entry(key).or_insert_with(|| Stream {
                from,
                vel,
                width,
                arc: Trace::default(),
                stale: true,
                ring: VecDeque::new(),
                idle: 0,
            });
            s.from = from;
            s.vel = vel;
            s.width = width;
            s.arc = arc();
            s.stale = false;
            self.traced += 1;
            retime(s, now);
        }
        self.pour_traced(key, fill, now, g, surface);
    }

    /// `fill` into stream `key`'s delay line at step `now`, its arc
    /// traced: due after the fall time (to the water's surface where it
    /// lands on the columns' water).
    fn pour_traced(
        &mut self,
        key: LipKey,
        fill: i64,
        now: u64,
        g: i64,
        surface: &dyn Fn(IVec3) -> Option<i64>,
    ) {
        let Some(s) = self.list.get_mut(&key) else {
            return;
        };
        s.idle = 0;
        let delay = s.delay();
        let mut d = delay;
        if let Some(Hit::Open(v)) = s.arc.hit
            && let Some(l) = surface(v)
            && l > v.y as i64 * F
        {
            let h = s.from[1] - l * Q / F;
            d = d.min(((arc::fall_time(h, s.vel[1], g) + Q / 2) / Q).max(1) as u64);
        }
        let due = (now + d).max(s.ring.back().map_or(0, |b| b.0));
        let short = if d < delay { d as u32 } else { 0 };
        match s.ring.back_mut() {
            Some(b) if b.0 == due => b.1 += fill,
            _ => s.ring.push_back((due, fill, short)),
        }
    }

    /// The pours the columns' step left for a trace ([`Streams::deferred`]),
    /// in their order, each at the step it was poured at, against the
    /// world as it is now (`surface`: the columns' water level at a
    /// landing voxel).
    pub(crate) fn pour_deferred(
        &mut self,
        rd: &mut Reader<'_>,
        g: i64,
        surface: &dyn Fn(IVec3) -> Option<i64>,
    ) {
        for d in std::mem::take(&mut self.deferred) {
            self.pour(
                Some(&mut *rd),
                d.key,
                d.from,
                d.vel,
                d.width,
                d.fill,
                d.now,
                g,
                surface,
            );
        }
    }

    /// Trace again every stale arc that has water in flight (after the
    /// writes of a tick), and every one that landed nowhere (water at a
    /// shut lip waits for it to open, not for a write on its path),
    /// re-timing what is in flight. The arcs are traced on the current
    /// rayon pool (a box of placed water poured 4, 608 streams in one
    /// tick).
    pub(crate) fn retrace(&mut self, world: &World, water: u8, now: u64, g: i64) {
        let mut due: Vec<&mut Stream> = self
            .list
            .values_mut()
            .filter(|s| (s.stale || s.arc.hit.is_none()) && !s.ring.is_empty())
            .collect();
        due.par_iter_mut().with_min_len(TRACE_GRAIN).for_each_init(
            || Reader::new(world, water),
            |rd, s| {
                s.arc = arc::trace(rd, s.from, s.vel, g);
                s.stale = false;
                retime(s, now);
            },
        );
        self.traced += due.len() as u32;
    }

    /// The water landing at step `now`, stream by stream in key order:
    /// `land` takes a landing and says whether it went in (else it waits
    /// in the delay line for the next step).
    pub(crate) fn land(&mut self, now: u64, land: &mut dyn FnMut(&Landing) -> bool) {
        for s in self.list.values_mut() {
            let mut fill = 0;
            let mut n = 0;
            for e in s.ring.iter() {
                if e.0 > now {
                    break;
                }
                fill += e.1;
                n += 1;
            }
            if n == 0 {
                continue;
            }
            let Some(hit) = s.arc.hit.filter(|_| !s.stale) else {
                continue;
            };
            let (Hit::Open(v) | Hit::Water(v)) = hit;
            let l = Landing {
                hit,
                fill,
                vel: [s.vel[0], s.vel[2]],
                width: s.width,
                vy: s.vel[1],
                drop: (s.from[1] - (v.y as i64 + 1) * Q).max(0),
                src: IVec3::new(
                    (s.from[0] - s.vel[0].signum()).div_euclid(Q) as i32,
                    (s.from[1] - s.vel[1].signum()).div_euclid(Q) as i32,
                    (s.from[2] - s.vel[2].signum()).div_euclid(Q) as i32,
                ),
            };
            if land(&l) {
                s.ring.drain(..n);
            }
        }
    }

    /// What a save keeps of every stream, in key order (format 25).
    pub(crate) fn record(&self) -> Vec<lithium_core::StreamRecord> {
        self.list
            .iter()
            .map(|(k, s)| lithium_core::StreamRecord {
                lip: IVec3::new(k.2, k.1, k.0),
                dir: k.3,
                from: s.from,
                vel: s.vel,
                width: s.width,
                idle: s.idle,
                ring: s.ring.iter().copied().collect(),
            })
            .collect()
    }

    /// Take a save's streams (after [`Streams::clear`]): their arcs are
    /// stale, traced again from the world before they land.
    pub(crate) fn restore(&mut self, list: &[lithium_core::StreamRecord]) {
        self.list = list
            .iter()
            .map(|r| {
                let s = Stream {
                    from: r.from,
                    vel: r.vel,
                    width: r.width,
                    arc: Trace::default(),
                    stale: true,
                    ring: r.ring.iter().copied().collect(),
                    idle: r.idle,
                };
                (lip_key(r.lip, r.dir), s)
            })
            .collect();
    }

    /// After a tick of `steps` water steps: idle streams with nothing in
    /// flight go.
    pub(crate) fn upkeep(&mut self, steps: u32) {
        self.list.retain(|_, s| {
            s.idle = s.idle.saturating_add(steps);
            !s.ring.is_empty() || s.idle <= IDLE_STEPS
        });
    }
}

impl WaterCore {
    /// Fill in flight in the fall streams.
    pub fn stream_fill(&self) -> i64 {
        match self.away() {
            Some((_, s)) => s,
            None => self.streams.fill(),
        }
    }

    /// Every fall stream in key order: its lip voxel, direction (0 +x, 1
    /// -x, 2 +z, 3 -z, 4 down), fill in flight, fall time in water steps
    /// and the voxel it lands at (none: it has nowhere to land yet).
    pub fn streams(&self) -> Vec<(IVec3, u8, i64, u32, Option<IVec3>)> {
        self.streams
            .list
            .iter()
            .map(|(k, s)| {
                let at = s.arc.hit.map(|h| match h {
                    Hit::Open(v) | Hit::Water(v) => v,
                });
                let steps = ((s.arc.time + Q / 2) / Q) as u32;
                (IVec3::new(k.2, k.1, k.0), k.3, s.fill(), steps, at)
            })
            .collect()
    }
}

/// After a new trace at step `now`: water in flight lands no later than
/// the new fall time (it meets what now blocks its path), in order.
fn retime(s: &mut Stream, now: u64) {
    let latest = now + s.delay();
    for e in s.ring.iter_mut() {
        e.0 = e.0.min(latest);
    }
    // Entries now landing at the same step merge (the first's flight
    // places them).
    let mut out: VecDeque<Entry> = VecDeque::with_capacity(s.ring.len());
    for e in s.ring.drain(..) {
        match out.back_mut() {
            Some(b) if b.0 == e.0 => b.1 += e.1,
            _ => out.push_back(e),
        }
    }
    s.ring = out;
}
