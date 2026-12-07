//! The flow the consumers read (`FlowSampler`, `View::is_moving`, buoyancy,
//! drag and swimming): [`CoreFlow`], the world's [`FlowSampler`] while the
//! water core runs. The columns' water and the streams' are not world
//! voxels (§3.1), so the sampler answers for them: a voxel under a wet
//! span's level or on a flowing stream's arc holds moving water; its
//! velocity is the span's (the flux over the open area of its faces) or the
//! arc's there. Elsewhere the velocity is the river flow the world's layer
//! holds ([`surface_flow`]).
//!
//! The core publishes a snapshot at the end of every tick, settle and
//! restore, from its state alone, so a load reads what the straight run
//! reads. The velocities are floats for the consumers; nothing feeds back
//! into the water's state. The snapshot also carries each flowing stream's
//! arc for the drawing ([`ArcFlow`], `flow/arcs.rs`), and for the spray's
//! events the rest of each stream they take ([`ArcSpray`]) and the tick's
//! splashes.

use std::sync::RwLock;

use glam::{DVec3, IVec3, Vec3};
use lithium_core::World;
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::flow::{FlowSampler, surface_flow};
use rayon::prelude::*;

use super::WaterCore;
use super::column::flow::SpanFlow;
use super::column::geom::CELL;
use super::column::tile::{cell_of, origin, sub_of, tile_of};
use super::fall::Stream;
use super::fall::arc::Q;
use crate::water::FILL;

pub(crate) use self::arcs::{ArcFlow, ArcSpray};
use super::fall::impulse::Splash;

/// Thickest a drawn fall sheet gets, voxels.
const MAX_SHEET: i32 = 12;
/// Water steps between the bands that run down a drawn sheet.
const SHEET_BAND: i64 = 5;
use crate::state::{BrickKey, brick_key, brick_of};

/// Scratch of [`CoreFlow::sound`], reused between ticks: each brick's flow
/// and foam sums in the order the bricks were first met, the map to them
/// (lookups only) and their order by key (a sort of every span layer's part
/// cost 1-2 ms a tick in a drained lake).
#[derive(Debug, Default)]
pub(crate) struct SoundScratch {
    sums: Vec<(BrickKey, f32, u32)>,
    index: crate::keymap::KeyMap<BrickKey, u32>,
    order: Vec<u32>,
}

/// The water core's [`FlowSampler`] (see the module docs).
#[derive(Debug, Default)]
pub struct CoreFlow {
    snap: RwLock<Snap>,
}

#[derive(Debug, Default)]
struct Snap {
    liquid: u8,
    /// Snapshots published (the presentation draws again on a new one).
    generation: u64,
    /// Wet spans in key order (tile, cell, span).
    spans: Vec<SpanFlow>,
    /// Voxels on flowing streams' arcs, in key order (z, y, x), with the
    /// arc's velocity there (m/s).
    falls: Vec<((i32, i32, i32), Vec3)>,
    /// Scratch for the falls' order: the key and the push index packed, and
    /// the falls in that order.
    order: Vec<u128>,
    sorted: Vec<((i32, i32, i32), Vec3)>,
    /// Per stream with water in flight, in key order: its arc for the
    /// drawing.
    arcs: Vec<ArcFlow>,
    /// The spray's part of each of `arcs`, in their order.
    spray: Vec<ArcSpray>,
    /// The tick's splashes (`Columns::splashes`), for the spray's impacts.
    splashes: Vec<Splash>,
    /// Scratch for the spans' velocities.
    acc: Vec<[std::sync::atomic::AtomicI64; 4]>,
    base: Vec<u32>,
}

impl Snap {
    /// The wet span holding voxel `v`.
    fn span(&self, v: IVec3) -> Option<&SpanFlow> {
        let (k, c) = (tile_of(v), cell_of(v));
        let i = self.spans.partition_point(|s| (s.tile, s.cell) < (k, c));
        let bit = sub_of(v);
        self.spans[i..]
            .iter()
            .take_while(|s| (s.tile, s.cell) == (k, c))
            .find(|s| s.wet(bit, v.y))
    }

    /// Whether a voxel of the box `lo..=hi` may hold moving water: a wet
    /// span of a cell the box meets whose wet layers meet it, or a stream
    /// voxel in it. Never `false` where [`Snap::span`] or [`Snap::fall`]
    /// finds water (the spans in key order, tile by tile per tile row).
    fn may_hold(&self, lo: IVec3, hi: IVec3) -> bool {
        let f = crate::water::FILL as i64;
        let (t0, t1) = (tile_of(lo), tile_of(hi));
        for tz in t0.0..=t1.0 {
            let a = self.spans.partition_point(|s| s.tile < (tz, t0.1));
            let hit = self.spans[a..]
                .iter()
                .take_while(|s| s.tile <= (tz, t1.1))
                .any(|s| {
                    let (x, z) = origin(s.tile, s.cell);
                    let top = (s.level - 1).div_euclid(f) as i32;
                    x <= hi.x
                        && x + CELL > lo.x
                        && z <= hi.z
                        && z + CELL > lo.z
                        && s.floor <= hi.y
                        && top >= lo.y
                });
            if hit {
                return true;
            }
        }
        let a = self
            .falls
            .partition_point(|f| f.0 < (lo.z, i32::MIN, i32::MIN));
        self.falls[a..]
            .iter()
            .take_while(|f| f.0.0 <= hi.z)
            .any(|f| (lo.y..=hi.y).contains(&f.0.1) && (lo.x..=hi.x).contains(&f.0.2))
    }

    fn fall(&self, v: IVec3) -> Option<Vec3> {
        let key = (v.z, v.y, v.x);
        self.falls
            .binary_search_by_key(&key, |f| f.0)
            .ok()
            .map(|i| self.falls[i].1)
    }
}

impl CoreFlow {
    /// Whether level 0 voxel `v` holds the columns' or a stream's water.
    pub fn is_moving(&self, v: IVec3) -> bool {
        let s = self.snap.read().unwrap_or_else(|e| e.into_inner());
        s.span(v).is_some() || s.fall(v).is_some()
    }

    /// The moving water's velocity at level 0 voxel `v` (m/s), if it
    /// holds moving water.
    pub fn velocity_at(&self, v: IVec3) -> Option<Vec3> {
        let s = self.snap.read().unwrap_or_else(|e| e.into_inner());
        s.span(v)
            .map(|sp| Vec3::new(sp.vel[0], 0.0, sp.vel[1]))
            .or_else(|| s.fall(v))
    }

    /// Wet spans and stream voxels in the snapshot (stats, tests).
    pub fn counts(&self) -> (usize, usize) {
        let s = self.snap.read().unwrap_or_else(|e| e.into_inner());
        (s.spans.len(), s.falls.len())
    }

    /// The sound's moving water per level 0 brick, in brick key order
    /// (presentation; `WaterSim::for_each_flow` and `for_each_foam`):
    /// into `flows` the sum over its water voxels of `(|vx| + |vz|) /
    /// FLOW_UNIT_M_S` times their fill in voxels (the unit the sound
    /// is calibrated in), into `foams` 255 per
    /// voxel of water faster than `foam_speed2` ((m/s)², the liquid's
    /// foam speed): the wet spans' layers, and each stream voxel as a
    /// voxel of water. `scratch` is reused between ticks.
    pub(crate) fn sound(
        &self,
        foam_speed2: f32,
        scratch: &mut SoundScratch,
        flows: &mut Vec<(IVec3, u32)>,
        foams: &mut Vec<(IVec3, u32)>,
    ) {
        use crate::water::{FILL, FLOW_UNIT_M_S};
        let SoundScratch { sums, index, order } = scratch;
        sums.clear();
        index.clear();
        flows.clear();
        foams.clear();
        let s = self.snap.read().unwrap_or_else(|e| e.into_inner());
        let f = FILL as i64;
        // Each brick's sums in the order its parts come (the snapshot's),
        // so a brick's float sum is the same whatever else is summed.
        let mut last: Option<(BrickKey, usize)> = None;
        let mut push = |gb: IVec3, vel: Vec3, voxels: f32| {
            if voxels <= 0.0 {
                return;
            }
            let flow = (vel.x.abs() + vel.z.abs()) / FLOW_UNIT_M_S * voxels;
            let foam = if vel.length_squared() > foam_speed2 {
                (255.0 * voxels) as u32
            } else {
                0
            };
            let k = brick_key(gb);
            let i = match last {
                Some((l, i)) if l == k => i,
                _ => {
                    let n = sums.len();
                    let i = *index.entry(k).or_insert(n as u32) as usize;
                    if i == n {
                        sums.push((k, 0.0, 0));
                    }
                    last = Some((k, i));
                    i
                }
            };
            let e = &mut sums[i];
            e.1 += flow;
            e.2 = e.2.saturating_add(foam);
        };
        for sp in &s.spans {
            let (x, z) = origin(sp.tile, sp.cell);
            let vel = Vec3::new(sp.vel[0], 0.0, sp.vel[1]);
            // The span's water brick by brick up its height.
            let mut at = (i32::MIN, 0f32);
            for (i, m) in sp.masks.iter().enumerate() {
                let y = sp.floor + i as i32;
                let lo = y as i64 * f;
                if sp.level <= lo {
                    break;
                }
                let part = (sp.level - lo).min(f) as f32 / f as f32;
                if y >> 3 != at.0 {
                    push(IVec3::new(x >> 3, at.0, z >> 3), vel, at.1);
                    at = (y >> 3, 0.0);
                }
                at.1 += m.count_ones() as f32 * part;
            }
            push(IVec3::new(x >> 3, at.0, z >> 3), vel, at.1);
        }
        for &((z, y, x), u) in &s.falls {
            push(IVec3::new(x, y, z) >> 3, u, 1.0);
        }
        drop(s);
        order.clear();
        order.extend(0..sums.len() as u32);
        order.sort_unstable_by_key(|&i| sums[i as usize].0);
        for &i in order.iter() {
            let (k, flow, foam) = sums[i as usize];
            let gb = brick_of(&k);
            if flow > 0.0 {
                flows.push((gb, flow.min(u32::MAX as f32) as u32));
            }
            if foam > 0 {
                foams.push((gb, foam));
            }
        }
    }
}

impl FlowSampler for CoreFlow {
    fn name(&self) -> &str {
        "water"
    }

    fn velocity(&self, world: &World, p: DVec3) -> Option<Vec3> {
        let v = (p * VOXELS_PER_METER as f64).floor().as_ivec3();
        // A floating point just over the surface takes the water's under it.
        self.velocity_at(v)
            .or_else(|| self.velocity_at(v - IVec3::Y))
            .or_else(|| surface_flow(world, v))
    }

    fn moving_liquid(&self, _world: &World, v: IVec3) -> Option<u8> {
        let liquid = self.snap.read().unwrap_or_else(|e| e.into_inner()).liquid;
        self.is_moving(v).then_some(liquid)
    }

    /// From the snapshot's wet spans and stream voxels (buoyancy passes
    /// over dry objects without sampling them voxel by voxel).
    fn may_hold_moving_liquid(&self, _world: &World, lo: IVec3, hi: IVec3) -> bool {
        let s = self.snap.read().unwrap_or_else(|e| e.into_inner());
        s.may_hold(lo, hi)
    }
}

impl CoreFlow {
    /// The snapshot as `f` reads it: its generation (one more per
    /// publish), its wet spans, its stream voxels with their velocities
    /// and its streams' arcs (the presentation, `core/present.rs`).
    pub(crate) fn read<R>(
        &self,
        f: impl FnOnce(u64, &[SpanFlow], &[((i32, i32, i32), Vec3)], &[ArcFlow]) -> R,
    ) -> R {
        let s = self.snap.read().unwrap_or_else(|e| e.into_inner());
        f(s.generation, &s.spans, &s.falls, &s.arcs)
    }

    /// The snapshot as the spray's events take it (`core/events.rs`): its
    /// wet spans, its streams' arcs with the spray's part of each, and the
    /// tick's splashes. The frame asks while the next step may have the
    /// streams and columns away.
    pub(crate) fn read_spray<R>(
        &self,
        f: impl FnOnce(&[SpanFlow], &[ArcFlow], &[ArcSpray], &[Splash]) -> R,
    ) -> R {
        let s = self.snap.read().unwrap_or_else(|e| e.into_inner());
        f(&s.spans, &s.arcs, &s.spray, &s.splashes)
    }
}

impl WaterCore {
    /// The sampler the world's consumers read ([`CoreFlow`]).
    pub fn flow(&self) -> std::sync::Arc<CoreFlow> {
        self.flow.clone()
    }

    /// Publish the flow snapshot from the state now.
    pub(crate) fn publish_flow(&self) {
        let sps = self
            .fluids
            .of(self.liquid)
            .map_or(30, |f| f.params.steps_per_second.max(1));
        let (_, g) = self.fall_params();
        let mut guard = self.flow.snap.write().unwrap_or_else(|e| e.into_inner());
        let s = &mut *guard;
        s.liquid = self.liquid;
        s.generation = s.generation.wrapping_add(1);
        self.columns
            .flow_into(sps, &mut s.spans, &mut s.acc, &mut s.base);
        s.falls.clear();
        // Q16 voxels a water step to m/s.
        let ms = sps as f32 / 16.0 / Q as f32;
        let now = self.streams.now as i64;
        self.gather_falls(STREAM_RUN, now, g, ms, &mut s.falls);
        sort_falls(s);
        s.arcs.clear();
        s.spray.clear();
        for (k, st) in &self.streams.list {
            if let (Some(a), Some(p)) = (
                arcs::stream_arc(k, st, now, g, sps),
                arcs::stream_spray(st, now, g, sps),
            ) {
                s.arcs.push(a);
                s.spray.push(p);
            }
        }
        s.splashes.clear();
        s.splashes.extend_from_slice(&self.columns.splashes);
    }
}

/// Streams a pool task samples into falls.
const STREAM_RUN: usize = 64;

/// A stream voxel `(z, y, x)` and its velocity (m/s).
type Fall = ((i32, i32, i32), Vec3);

impl WaterCore {
    /// The streams' falls (see [`stream_falls`]) into `out`, `run` streams
    /// a pool task, in key order (the drop's 4, 600 streams took about 3.5
    /// ms of each tick on one thread). A voxel two runs both push is kept
    /// once by `sort_falls`, with the velocity pushed first, as one thread
    /// kept it: the same falls at any `run`.
    fn gather_falls(
        &self,
        run: usize,
        now: i64,
        g: i64,
        ms: f32,
        out: &mut Vec<((i32, i32, i32), Vec3)>,
    ) {
        let list: Vec<&Stream> = self.streams.list.values().collect();
        let runs: Vec<Vec<Fall>> = list
            .par_chunks(run.max(1))
            .map(|run| {
                let mut part = Vec::new();
                for st in run {
                    stream_falls(st, now, g, ms, &mut part);
                }
                part
            })
            .collect();
        for r in runs {
            out.extend(r);
        }
    }
}

/// The voxels stream `st` falls through at water step `now` (gravity
/// `g`, `ms` m/s per Q16 voxel a step) and their velocities, into `out`.
fn stream_falls(st: &Stream, now: i64, g: i64, ms: f32, out: &mut Vec<((i32, i32, i32), Vec3)>) {
    let (Some(first), Some(last)) = (st.ring.front(), st.ring.back()) else {
        return;
    };
    // The water in flight: from the last pour (the least time on the arc)
    // to the first (the most), in Q16 water steps, each by the flight it
    // was given.
    let delay = st.delay() as i64;
    let time = st.along(first, now).min(st.arc.time.max(Q));
    let speed = st.vel.iter().map(|c| c.abs()).sum::<i64>() + g * time / Q;
    // Half a voxel between samples at the arc's fastest.
    let dt = (Q * Q / 2 / speed.max(1)).max(1);
    let w = st.width.max(1) as i32;
    // A vertical stream spreads over a square of its open
    // sub-columns.
    let n = arcs::square_side(st.width);
    let mut t = st.along(last, now).min(time);
    // The delay line's entry the sample's water was poured in.
    let mut j = st.ring.len() - 1;
    while t <= time {
        let tt = t as i128;
        let qq = Q as i128;
        let p = [
            (st.from[0] as i128 + st.vel[0] as i128 * tt / qq) as i64,
            (st.from[1] as i128 + st.vel[1] as i128 * tt / qq - g as i128 * tt * tt / (2 * qq * qq))
                as i64,
            (st.from[2] as i128 + st.vel[2] as i128 * tt / qq) as i64,
        ];
        let v = IVec3::new(
            p[0].div_euclid(Q) as i32,
            p[1].div_euclid(Q) as i32,
            p[2].div_euclid(Q) as i32,
        );
        let u = Vec3::new(
            st.vel[0] as f32,
            (st.vel[1] - g * t / Q) as f32,
            st.vel[2] as f32,
        ) * ms;
        // The sheet's width across its direction.
        let across = match (st.vel[0] != 0, st.vel[2] != 0) {
            (true, _) => Some(IVec3::Z),
            (false, true) => Some(IVec3::X),
            _ => None,
        };
        match across {
            Some(across) => {
                // A sheet as thick as its water, by continuity (a step's
                // fill over width x speed), its top at the lip continuing
                // the surface flow; a band every few steps of the water's
                // own delay line runs down it with the water.
                let due = now + delay - t / Q;
                j = arcs::entry_at(st, now, t, j);
                let fill = st.ring[j].1.max(0) as f32;
                let (vh, vy) = (
                    (st.vel[0].abs() + st.vel[2].abs()) as f32,
                    (st.vel[1] - g * t / Q) as f32,
                );
                let speed = (vh * vh + vy * vy).sqrt().max(1.0);
                let thick = fill * Q as f32 / (FILL as f32 * w as f32 * speed);
                let band = due.rem_euclid(SHEET_BAND) == 0;
                let d = (thick.round() as i32).clamp(1, MAX_SHEET) + band as i32;
                // Across the flow in its vertical plane, toward
                // the sheet's upper (later outer) face.
                let dir = Vec3::new(st.vel[0].signum() as f32, 0.0, st.vel[2].signum() as f32);
                let n = (dir * (-vy) + Vec3::Y * vh) / speed;
                let c = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) / Q as f32;
                for k in 0..d {
                    let o = (c + n * k as f32).floor().as_ivec3();
                    for i in 0..w {
                        let o = o + across * (i - w / 2);
                        push_fall(out, (o.z, o.y, o.x), u);
                    }
                }
            }
            None => {
                for a in 0..n {
                    for b in 0..n {
                        let o = v + IVec3::new(a - n / 2, 0, b - n / 2);
                        push_fall(out, (o.z, o.y, o.x), u);
                    }
                }
            }
        }
        t += dt;
    }
}

/// Push a stream voxel, unless it repeats the last one pushed (the arc's
/// samples are half a voxel apart: the first of a run is the one kept).
fn push_fall(falls: &mut Vec<((i32, i32, i32), Vec3)>, key: (i32, i32, i32), u: Vec3) {
    if falls.last().is_none_or(|f| f.0 != key) {
        falls.push((key, u));
    }
}

/// The key of `(z, y, x)` and push index `i` as one integer in their
/// order (each coordinate offset to unsigned).
pub(crate) fn pack(k: (i32, i32, i32), i: usize) -> u128 {
    let u = |c: i32| (c as u32 ^ 0x8000_0000) as u128;
    u(k.0) << 96 | u(k.1) << 64 | u(k.2) << 32 | i as u128
}

/// The falls in key order, each voxel once with the velocity pushed first
/// for it: what a stable sort and a dedup give, by an unstable sort of keys
/// holding their push index (the stable sort of 100, 000 arc samples cost
/// 2-4 ms a tick in the flood scene).
fn sort_falls(s: &mut Snap) {
    use rayon::slice::ParallelSliceMut;
    s.order.clear();
    s.order
        .extend(s.falls.iter().enumerate().map(|(i, f)| pack(f.0, i)));
    if s.order.len() >= PAR_SORT {
        s.order.par_sort_unstable();
    } else {
        s.order.sort_unstable();
    }
    s.sorted.clear();
    let mut last = None;
    for &o in &s.order {
        let key = o >> 32;
        if last != Some(key) {
            last = Some(key);
            s.sorted.push(s.falls[(o & 0xFFFF_FFFF) as usize]);
        }
    }
    std::mem::swap(&mut s.falls, &mut s.sorted);
}

/// Falls from which their sort runs on the pool.
const PAR_SORT: usize = 16_384;

mod arcs;
#[cfg(test)]
mod tests;
