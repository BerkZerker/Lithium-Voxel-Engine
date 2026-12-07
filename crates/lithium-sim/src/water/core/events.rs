//! The water core's presentation events (water.md "Spray, white rings,
//! finer edges and waves"): what throws the GPU's visual spray and draws white ripple
//! rings. Presentation only: built from the flow snapshot the last finished
//! tick published (its streams' arcs, the spray's part of each, its
//! splashes and wet spans), never from the streams or columns, which the
//! next step has away on the pool while the frame asks; in key order, so
//! the same run gives the same events. Nothing here feeds back into the
//! water, and the spray never creates water.
//!
//! - **Arcs** ([`SprayKind::Arc`]): every stream with water in flight, its
//!   exit point and velocity, its width, the stretch of the arc the water
//!   is on (water seconds after the exit) and its flux.
//! - **Landings**: a stream whose oldest water has reached its landing.
//! - **Impacts**: the tick's splashes (impulses, landings that woke a
//!   body), each also a white ring.
//! - **Fast surfaces**: wet spans as fast as the liquid's foam threshold
//!   or a steep drop to a neighbour ([`super::present::FOAM_DROP`]), at
//!   most [`MAX_FAST`] a tick (an even stride over them past it).
//! - **White rings** ([`SprayKind::Ripple`]): a tile whose cells' spans
//!   vanished since the last snapshot (a snap into a body, a drain) rings
//!   once at their middle; at most [`MAX_RINGS`] a tick. (Previously a
//!   moving span whose top layer the voxels did not draw rang too;
//!   the smooth surface shows that motion itself.)

use glam::{DVec3, Vec3};
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::particle::{MAX_SPRAY_EVENTS, SprayEvent, SprayKind};

use super::WaterCore;
use super::column::flow::SpanFlow;
use super::column::geom::CELL;
use super::column::tile::{self, TKey};
use super::fall::impulse::Splash;
use super::flow::{ArcFlow, ArcSpray};
use crate::water::{FILL, WaterSim};

const F: i64 = FILL as i64;
/// Most fast-surface events a tick.
pub(crate) const MAX_FAST: usize = 1024;
/// Most white rings a tick.
pub(crate) const MAX_RINGS: usize = 16;

/// The events' memory between snapshots: the cells wet in the last one
/// (their tile, cell and top level), to find the ones that went.
#[derive(Debug, Default)]
pub(crate) struct EventScratch {
    prev: Vec<(TKey, u8, i64)>,
    now: Vec<(TKey, u8, i64)>,
    /// The spans' drops (`present::adjacent`).
    adjacent: super::present::adjacent::Adjacent,
    /// The drawing's foam speed and drop (fast surfaces foam as the
    /// pages draw them).
    pub(crate) look: super::present::MovingWaterLook,
}

impl WaterSim {
    /// The water's presentation events (`core/events.rs`) into `out`
    /// when the water changed since generation `*seen` (then `*seen` is
    /// the new one and the result true); `out` is left as it was
    /// otherwise.
    pub fn spray_events(&mut self, seen: &mut u64, out: &mut Vec<SprayEvent>) -> bool {
        let generation = self.present_gen();
        if generation == *seen {
            return false;
        }
        *seen = generation;
        out.clear();
        let foam2 = self.work.spray.look.foam_speed2(self.foam2);
        // The tick's pages found the drops of this snapshot.
        let steep = self.work.present.steep(generation, self.work.spray.look);
        self.core
            .spray_events(foam2, &mut self.work.spray, steep, out);
        true
    }
}

impl WaterCore {
    /// The events of the state now (see the module docs) into `out`;
    /// `foam2` is the liquid's foam threshold squared, (m/s)^2, 0 when it
    /// never foams; `steep`: the snapshot's spans' drops when the pages
    /// found them ([`super::present::CorePresent::steep`]).
    pub(crate) fn spray_events(
        &self,
        foam2: f32,
        work: &mut EventScratch,
        steep: Option<&[bool]>,
        out: &mut Vec<SprayEvent>,
    ) {
        self.flow.read_spray(|spans, arcs, spray, splashes| {
            stream_events(arcs, spray, out);
            let rings = impact_events(splashes, out);
            span_events(spans, foam2, steep, rings, work, out);
        });
        out.truncate(MAX_SPRAY_EVENTS);
    }
}

/// The arcs and landings of every stream with water in flight (the
/// snapshot's `arcs` and the spray's part of each, `spray`).
fn stream_events(arcs: &[ArcFlow], spray: &[ArcSpray], out: &mut Vec<SprayEvent>) {
    let per_m = VOXELS_PER_METER as f32;
    for (a, s) in arcs.iter().zip(spray) {
        if out.len() + 2 > MAX_SPRAY_EVENTS {
            break;
        }
        out.push(SprayEvent {
            kind: SprayKind::Arc,
            pos: a.from,
            vel: a.vel / per_m,
            width: s.width,
            start: a.start,
            end: a.end,
            amount: s.flux,
        });
        if let Some((pos, vel)) = s.landing {
            out.push(SprayEvent {
                kind: SprayKind::Landing,
                pos,
                vel,
                width: s.width,
                amount: s.flux,
                ..Default::default()
            });
        }
    }
}

/// The tick's `splashes` as impacts, each with a white ring while there
/// are rings left; the rings out.
fn impact_events(splashes: &[Splash], out: &mut Vec<SprayEvent>) -> usize {
    let mut rings = 0;
    for s in splashes {
        if out.len() >= MAX_SPRAY_EVENTS {
            break;
        }
        let pos = s.at.as_dvec3() + DVec3::new(0.5, 1.0, 0.5);
        let amount = s.fill as f32 / F as f32;
        let speed = s.speed_mm_s as f32 / 1000.0;
        out.push(SprayEvent {
            kind: SprayKind::Impact,
            pos,
            vel: Vec3::new(0.0, speed, 0.0),
            width: 1.0 + amount.sqrt(),
            amount,
            ..Default::default()
        });
        if rings < MAX_RINGS {
            rings += 1;
            out.push(ring(pos, (amount * speed * speed / 16.0).clamp(0.25, 1.0)));
        }
    }
    rings
}

/// A white ring at `pos` of strength `s` (0..1).
fn ring(pos: DVec3, s: f32) -> SprayEvent {
    SprayEvent {
        kind: SprayKind::Ripple,
        pos,
        amount: s,
        ..Default::default()
    }
}

/// The middle of span `s`'s cell at its level, voxels.
fn centre(s: &SpanFlow) -> DVec3 {
    let (x, z) = tile::origin(s.tile, s.cell);
    let half = CELL as f64 / 2.0;
    DVec3::new(x as f64 + half, s.level as f64 / F as f64, z as f64 + half)
}

/// The fast surfaces and the white rings of the snapshot's wet `spans`
/// (key order), `rings` rings already out (see the module docs); `steep`:
/// their drops, found here when not given.
fn span_events(
    spans: &[SpanFlow],
    foam2: f32,
    steep: Option<&[bool]>,
    mut rings: usize,
    work: &mut EventScratch,
    out: &mut Vec<SprayEvent>,
) {
    // Fast and steep spans, an even stride past the cap.
    let steep = match steep {
        Some(steep) => steep,
        None => {
            let drop = (foam2 > 0.0).then(|| work.look.foam_drop());
            work.adjacent.build(spans, drop, false);
            &work.adjacent.steep
        }
    };
    let speed2 = |s: &SpanFlow| s.vel[0] * s.vel[0] + s.vel[1] * s.vel[1];
    let fast = |i: usize, s: &SpanFlow| foam2 > 0.0 && (steep[i] || speed2(s) >= foam2);
    let n = spans
        .iter()
        .enumerate()
        .filter(|(i, s)| fast(*i, s))
        .count();
    let stride = n.div_ceil(MAX_FAST).max(1);
    let fasts = spans.iter().enumerate().filter(|(i, s)| fast(*i, s));
    for (_, s) in fasts.step_by(stride) {
        if out.len() >= MAX_SPRAY_EVENTS {
            break;
        }
        out.push(SprayEvent {
            kind: SprayKind::Fast,
            pos: centre(s),
            vel: Vec3::new(s.vel[0], 0.0, s.vel[1]),
            width: CELL as f32,
            amount: speed2(s).sqrt(),
            ..Default::default()
        });
    }
    work.now.clear();
    for s in spans {
        match work.now.last_mut() {
            Some(l) if (l.0, l.1) == (s.tile, s.cell) => l.2 = l.2.max(s.level),
            _ => work.now.push((s.tile, s.cell, s.level)),
        }
    }
    // Cells wet in the last snapshot and dry now: one ring per tile.
    let (mut i, mut j) = (0, 0);
    let mut gone: Option<(TKey, DVec3, i64, u32)> = None;
    let mut flush = |g: &mut Option<(TKey, DVec3, i64, u32)>, out: &mut Vec<SprayEvent>| {
        if let Some((_, sum, top, n)) = g.take()
            && rings < MAX_RINGS
            && out.len() < MAX_SPRAY_EVENTS
        {
            rings += 1;
            let mid = sum / n as f64;
            let pos = DVec3::new(mid.x, top as f64 / F as f64, mid.z);
            out.push(ring(pos, (n as f32 / 16.0).clamp(0.3, 1.0)));
        }
    };
    while i < work.prev.len() {
        let (k, c, level) = work.prev[i];
        while j < work.now.len() && (work.now[j].0, work.now[j].1) < (k, c) {
            j += 1;
        }
        let still = j < work.now.len() && (work.now[j].0, work.now[j].1) == (k, c);
        i += 1;
        if still {
            continue;
        }
        if gone.as_ref().is_some_and(|g| g.0 != k) {
            flush(&mut gone, out);
        }
        let (x, z) = tile::origin(k, c);
        let half = CELL as f64 / 2.0;
        let at = DVec3::new(x as f64 + half, 0.0, z as f64 + half);
        match &mut gone {
            Some(g) => {
                g.1 += at;
                g.2 = g.2.max(level);
                g.3 += 1;
            }
            None => gone = Some((k, at, level, 1)),
        }
    }
    flush(&mut gone, out);
    std::mem::swap(&mut work.prev, &mut work.now);
}

#[cfg(test)]
mod tests;
