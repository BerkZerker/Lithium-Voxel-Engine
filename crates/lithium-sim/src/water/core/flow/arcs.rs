//! The fall streams' record in the flow snapshot (the record): per stream
//! with water in flight its arc, the stretch of it its water is on and the
//! water's thickness there, for the drawing (`core/sheets.rs`). Written
//! with the snapshot at the end of the tick: the frame cannot read the
//! streams while a step is away. Presentation only.

use glam::{DVec3, Vec3};

use super::super::fall::arc::{Hit, Q};
use super::super::fall::{LipKey, Stream};
use super::MAX_SHEET;
use crate::water::FILL;

/// One fall stream's water in flight as the drawing takes it: the
/// parabola `from + vel t - (0, gravity t² / 2, 0)` over `start..=end`
/// seconds from the exit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ArcFlow {
    /// Exit point, global level 0 voxels.
    pub(crate) from: DVec3,
    /// Exit velocity, voxels a second (y up).
    pub(crate) vel: Vec3,
    /// Gravity, voxels a second squared (down).
    pub(crate) gravity: f32,
    /// Width across its direction, voxels (a vertical stream: its
    /// square's side).
    pub(crate) width: f32,
    /// The stretch of the arc its water is on, seconds from the exit: its
    /// newest water's place and its oldest's (never past the landing).
    pub(crate) start: f32,
    /// See [`ArcFlow::start`].
    pub(crate) end: f32,
    /// The water's thickness at `start` and at `end`, voxels (a vertical
    /// stream: its square's side).
    pub(crate) thick: [f32; 2],
    /// It leaves with no horizontal velocity: a square of falling water,
    /// not a sheet.
    pub(crate) vertical: bool,
    /// A hash of the stream's key (neighbouring streams streak apart).
    pub(crate) hash: u8,
}

impl ArcFlow {
    /// Its point `t` seconds from the exit, global voxels.
    pub(crate) fn at(&self, t: f64) -> DVec3 {
        let g = f64::from(self.gravity);
        self.from + self.vel.as_dvec3() * t - DVec3::Y * (g * t * t / 2.0)
    }

    /// Its speed `t` seconds from the exit, voxels a second.
    pub(crate) fn speed(&self, t: f64) -> f64 {
        let v = self.vel.as_dvec3() - DVec3::Y * (f64::from(self.gravity) * t);
        v.length()
    }

    /// Whether it is pouring now: its newest water has not yet fallen a
    /// voxel from the exit (a steady stream's is a water step out, 1/30
    /// s: a twelfth of a voxel's fall; one that stopped a tick ago has
    /// fallen four). Such a stream's water is drawn from the exit on and
    /// the surface behind it draws down to it (`heights/lips.rs`).
    pub(crate) fn pouring(&self) -> bool {
        self.from.y - self.at(f64::from(self.start)).y <= 1.0
    }

    /// Its water's thickness `t` seconds from the exit (voxels). By
    /// continuity a sheet thins as it speeds up: what goes from one end's
    /// value to the other's by the share of the stretch is its flux
    /// (thickness x speed), as `stream_falls` stacks its voxels.
    pub(crate) fn thickness(&self, t: f64) -> f32 {
        if self.vertical {
            return self.thick[0];
        }
        let span = f64::from(self.end - self.start);
        let s = match span > 0.0 {
            true => ((t - f64::from(self.start)) / span).clamp(0.0, 1.0),
            false => 0.0,
        };
        let q0 = f64::from(self.thick[0]) * self.speed(f64::from(self.start));
        let q1 = f64::from(self.thick[1]) * self.speed(f64::from(self.end));
        let d = (q0 + (q1 - q0) * s) / self.speed(t).max(1e-6);
        (d as f32).clamp(1.0, MAX_SHEET as f32)
    }
}

/// The delay line entry of stream `st` whose water is `t` Q16 water steps
/// along its arc at water step `now`, looking from entry `j` toward the
/// older ones (the drawing's rule: the newest entry not yet past `t`).
pub(super) fn entry_at(st: &Stream, now: i64, t: i64, mut j: usize) -> usize {
    let on = |e: &super::super::fall::Entry| st.flight(e) - (e.0 as i64 - now);
    while j > 0 && on(&st.ring[j]) < t / Q {
        j -= 1;
    }
    j
}

/// The side of the square a vertical stream of `width` open sub-columns
/// falls as: `ceil(sqrt(width))`.
pub(super) fn square_side(width: u32) -> i32 {
    let w = width.max(1) as i32;
    let mut n = 1;
    while n * n < w {
        n += 1;
    }
    n
}

/// The record of stream `st` (key `key`) at water step `now`, gravity `g`
/// (Q16 voxels a water step squared), `sps` water steps a second; `None`
/// with nothing in flight. Its stretch is `stream_falls`'s.
pub(super) fn stream_arc(key: &LipKey, st: &Stream, now: i64, g: i64, sps: u32) -> Option<ArcFlow> {
    let (first, last) = (st.ring.front()?, st.ring.back()?);
    let end = st.along(first, now).min(st.arc.time.max(Q));
    let start = st.along(last, now).min(end);
    let vertical = st.vel[0] == 0 && st.vel[2] == 0;
    let (width, thick) = match vertical {
        true => {
            let n = square_side(st.width) as f32;
            (n, [n; 2])
        }
        false => {
            // As `stream_falls` stacks its voxels: a step's
            // fill over width x speed, from the entry the water there was
            // poured in.
            let w = st.width.max(1);
            let vh = (st.vel[0].abs() + st.vel[2].abs()) as f32;
            let thick = |t: i64, j: usize| {
                let fill = st.ring[j].1.max(0) as f32;
                let vy = (st.vel[1] - g * t / Q) as f32;
                let speed = (vh * vh + vy * vy).sqrt().max(1.0);
                let d = fill * Q as f32 / (FILL as f32 * w as f32 * speed);
                d.clamp(1.0, MAX_SHEET as f32)
            };
            let newest = st.ring.len() - 1;
            let at_start = entry_at(st, now, start, newest);
            let at_end = entry_at(st, now, end, newest);
            (w as f32, [thick(start, at_start), thick(end, at_end)])
        }
    };
    let sps = f64::from(sps.max(1));
    let q = Q as f64;
    let secs = |t: i64| (t as f64 / q / sps) as f32;
    let from = DVec3::new(st.from[0] as f64, st.from[1] as f64, st.from[2] as f64) / q;
    let vel = Vec3::new(st.vel[0] as f32, st.vel[1] as f32, st.vel[2] as f32) * (sps / q) as f32;
    Some(ArcFlow {
        from,
        vel,
        gravity: (g as f64 / q * sps * sps) as f32,
        width,
        start: secs(start),
        end: secs(end),
        thick,
        vertical,
        hash: key_hash(key),
    })
}

/// What the spray's events take of a stream beyond its [`ArcFlow`]
/// (`core/events.rs`): one per arc of the snapshot, in its order. In the
/// snapshot because the frame asks for the events while the tick's step has
/// the streams away.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ArcSpray {
    /// Its width as the spray takes it: its open sub-columns (a vertical
    /// stream too), voxels.
    pub(crate) width: f32,
    /// Voxels of water a water second it carries.
    pub(crate) flux: f32,
    /// Where its oldest water lands and its velocity there (m/s), when
    /// that is this water step or the next.
    pub(crate) landing: Option<(DVec3, Vec3)>,
}

/// The spray's part of stream `st` at water step `now` (gravity `g`, `sps`
/// water steps a second); `None` with nothing in flight, as
/// [`stream_arc`].
pub(super) fn stream_spray(st: &Stream, now: i64, g: i64, sps: u32) -> Option<ArcSpray> {
    let first = st.ring.front()?;
    // Q16 voxels a water step to m/s.
    let ms = sps as f32 / Q as f32 / 16.0;
    let per_step = st.fill() as f32 / st.ring.len() as f32;
    let flux = per_step / FILL as f32 * sps as f32;
    let width = st.width.max(1) as f32;
    // The oldest water lands this water step or the next.
    let landing = match st.arc.hit {
        Some(hit) if first.0 as i64 <= now + 1 => {
            // The arc's point and velocity at its landing.
            let t = st.arc.time as f64 / Q as f64;
            let g = g as f64;
            let p = DVec3::new(
                st.from[0] as f64 + st.vel[0] as f64 * t,
                st.from[1] as f64 + st.vel[1] as f64 * t - 0.5 * g * t * t,
                st.from[2] as f64 + st.vel[2] as f64 * t,
            ) / Q as f64;
            let vy = (st.vel[1] as f64 - g * t) as f32;
            let pos = match hit {
                // The top of the water it joins, or the floor under the
                // open voxel it falls into.
                Hit::Water(v) => DVec3::new(p.x, v.y as f64 + 1.0, p.z),
                Hit::Open(v) => DVec3::new(p.x, v.y as f64, p.z),
            };
            let vel = Vec3::new(st.vel[0] as f32, st.vel[1] as f32, st.vel[2] as f32) * ms;
            Some((pos, Vec3::new(vel.x, vy * ms, vel.z)))
        }
        _ => None,
    };
    Some(ArcSpray {
        width,
        flux,
        landing,
    })
}

/// A 7-bit hash of stream key `k` (what a fall page holds).
fn key_hash(k: &LipKey) -> u8 {
    use lithium_core::hash::mix64;
    let h = mix64(k.0 as u32 as u64 | (k.1 as u32 as u64) << 32);
    (mix64(h ^ k.2 as u32 as u64 ^ u64::from(k.3) << 32) >> 57) as u8
}
