//! Aggregation: the sound map into a fixed budget of listener-relative
//! virtual emitters (`docs/systems/audio-math.md` §2; Tsingos et al.
//! 2004).
//!
//! Per category, every chunk within reach adds its weight $w$ (a layer
//! may reshape the count) times a distance attenuation $g(d)$ to four
//! quadrant emitters around the listener, split between the two nearest
//! quadrant axes by $\cos^2$ of the angle (the shares sum to 1, so a
//! chunk crossing an axis moves smoothly from one emitter to the next and
//! no emitter ever swaps identity). Each emitter sits at the
//! energy-weighted centroid of its share. Fire and water categories add a
//! hero emitter for their strongest near chunk (taken out of the
//! quadrants). Positions are smoothed; levels are smoothed in the voices.
//! One pass over the map in key order, no allocation per frame.

use std::sync::Arc;

use glam::{IVec3, Vec3};

use crate::category::{
    AmbienceLayer, AmbienceRegistry, ChunkInfo, Drive, DriveContext, EmitterInput, Special,
};
use crate::mixer::OPEN_CUTOFF_HZ;
use crate::soundmap::{CHUNK_M, ChunkSound, MAX_SLOTS, SlotTable, SoundMap, chunk_of};
use crate::voice::PARAMS;

/// Quadrant emitters per category.
pub const QUADRANTS: usize = 4;
/// Index of a category's hero emitter.
pub const HERO: usize = QUADRANTS;
/// Quadrant names, by axis: north-east (+x, -z), north-west, south-west,
/// south-east (north is -z, the camera's yaw 0).
pub const QUADRANT_NAMES: [&str; QUADRANTS] = ["ne", "nw", "sw", "se"];
/// Distance (m) at which the attenuation halves the energy:
/// $g(d) = 1/(1 + (d/D_0)^2)$.
pub const D0_M: f32 = 4.0;
/// Hero emitters consider chunks within this distance.
pub const HERO_REACH_M: f32 = 24.0;
/// A new hero must be this much stronger than the current one.
pub const HERO_HYSTERESIS: f32 = 1.5;
/// Position smoothing time constant, seconds.
pub const POSITION_TAU_S: f32 = 0.25;

/// Distance attenuation of energy.
#[inline]
pub fn attenuation(d: f32) -> f32 {
    1.0 / (1.0 + (d / D0_M) * (d / D0_M))
}

/// The four quadrant shares of a direction at azimuth `phi` (radians,
/// from +x towards -z): $\cos^2$ of the angle to each quadrant axis
/// within 90 degrees, summing to 1.
pub fn quadrant_shares(phi: f32) -> [f32; QUADRANTS] {
    let mut w = [0.0; QUADRANTS];
    for (q, s) in w.iter_mut().enumerate() {
        let axis = std::f32::consts::FRAC_PI_4 + q as f32 * std::f32::consts::FRAC_PI_2;
        let mut a = (phi - axis).rem_euclid(std::f32::consts::TAU);
        if a > std::f32::consts::PI {
            a -= std::f32::consts::TAU;
        }
        if a.abs() < std::f32::consts::FRAC_PI_2 {
            *s = a.cos() * a.cos();
        }
    }
    w
}

/// Azimuth of `v` (x, z) in the convention of [`quadrant_shares`].
#[inline]
pub fn azimuth(v: Vec3) -> f32 {
    (-v.z).atan2(v.x)
}

/// One virtual emitter's state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualEmitter {
    /// Index of its category in the plan.
    pub category: usize,
    /// 0..4 quadrant, [`HERO`], or 0 for a listener category.
    pub index: usize,
    /// Energy this frame (0: silent).
    pub energy: f32,
    /// Weighted count this frame.
    pub count: f32,
    /// Smoothed position, metres in the engine's frame
    /// ([`crate::frame::AudioFrame`]).
    pub position: Vec3,
    /// Distance from the listener, metres.
    pub distance: f32,
    /// Level from the layer times the category gain (before occlusion).
    pub level: f32,
    /// Voice parameters.
    pub params: [f32; PARAMS],
    /// Direct-path gain from occlusion (1 open).
    pub occlusion: f32,
    /// Direct-path low-pass cutoff, Hz.
    pub cutoff_hz: f32,
    /// Reverb send gain.
    pub send: f32,
    /// Whether it plays around the listener (no position).
    pub ambient: bool,
}

impl VirtualEmitter {
    fn new(category: usize, index: usize, ambient: bool) -> Self {
        Self {
            category,
            index,
            energy: 0.0,
            count: 0.0,
            position: Vec3::ZERO,
            distance: 0.0,
            level: 0.0,
            params: [0.0; PARAMS],
            occlusion: 1.0,
            cutoff_hz: OPEN_CUTOFF_HZ,
            send: 0.0,
            ambient,
        }
    }

    /// The level heard: layer level times occlusion.
    pub fn heard(&self) -> f32 {
        self.level * self.occlusion
    }
}

/// How a category is aggregated.
pub struct CategoryPlan {
    /// Name.
    pub name: String,
    /// Stable id.
    pub id: u16,
    /// Map slots it reads (its own and `from`).
    pub slots: Vec<usize>,
    /// Non-map source.
    pub special: Option<Special>,
    /// The layer.
    pub layer: Arc<dyn AmbienceLayer>,
    /// Reach, metres.
    pub radius_m: f32,
    /// Linear gain.
    pub gain: f32,
    /// Has a hero emitter.
    pub hero: bool,
    /// Index of its first emitter in [`Aggregator::emitters`].
    pub first: usize,
    /// Its emitters.
    pub count: usize,
}

/// A chunk's value from the water simulation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimChunk {
    /// The chunk.
    pub chunk: IVec3,
    /// Summed value (flux or foam).
    pub value: f32,
    /// Value-weighted centroid, metres in the engine's frame.
    pub centroid: Vec3,
}

/// Per-category accumulators of one pass.
#[derive(Debug, Clone, Copy, Default)]
struct Acc {
    e: [f32; QUADRANTS + 1],
    c: [f32; QUADRANTS + 1],
    p: [Vec3; QUADRANTS + 1],
    best: (f32, IVec3, Vec3, f32),
    cur: (f32, Vec3, f32),
    hero_now: Option<(f32, Vec3, f32)>,
}

/// The aggregator (see the module docs).
pub struct Aggregator {
    /// The categories.
    pub plans: Vec<CategoryPlan>,
    /// Every emitter, by category in plan order.
    pub emitters: Vec<VirtualEmitter>,
    acc: Vec<Acc>,
    hero_chunk: Vec<Option<IVec3>>,
    columns: Vec<((i32, i32), f32, u32)>,
    surface_water: usize,
    ground: usize,
    /// Water flow per chunk (refreshed by the engine at the acoustics
    /// rate).
    pub flow: Vec<SimChunk>,
    /// Foam per chunk.
    pub foam: Vec<SimChunk>,
}

impl Aggregator {
    /// Plans for `registry`'s categories over `table`'s slots.
    pub fn new(registry: &AmbienceRegistry, table: &SlotTable) -> Self {
        let mut plans: Vec<CategoryPlan> = Vec::new();
        let mut emitters = Vec::new();
        for (ci, c) in registry.categories().iter().enumerate() {
            let Some(layer) = registry.layer(&c.def.driver) else {
                continue;
            };
            let mut slots: Vec<usize> = table.slot(&c.name).into_iter().collect();
            for f in &c.def.from {
                slots.extend(table.slot(f));
            }
            let listener = c.def.source == Some(Special::Listener);
            let count = if listener {
                1
            } else {
                QUADRANTS + c.def.hero as usize
            };
            let first = emitters.len();
            for i in 0..count {
                emitters.push(VirtualEmitter::new(plans.len(), i, listener));
            }
            let _ = ci;
            plans.push(CategoryPlan {
                name: c.name.clone(),
                id: c.id,
                slots,
                special: c.def.source,
                layer: layer.clone(),
                radius_m: c.def.radius_m,
                gain: crate::mixer::from_db(c.def.gain_db),
                hero: c.def.hero,
                first,
                count,
            });
        }
        let n = plans.len();
        Self {
            plans,
            emitters,
            acc: vec![Acc::default(); n],
            hero_chunk: vec![None; n],
            columns: Vec::new(),
            surface_water: table.surface_water(),
            ground: table.ground(),
            flow: Vec::new(),
            foam: Vec::new(),
        }
    }

    /// The name of emitter `i` (`leaves.ne`, `fire.hero`, `wind`).
    pub fn emitter_name(&self, i: usize) -> String {
        let e = &self.emitters[i];
        let p = &self.plans[e.category];
        if e.ambient {
            p.name.clone()
        } else if e.index == HERO {
            format!("{}.hero", p.name)
        } else {
            format!("{}.{}", p.name, QUADRANT_NAMES[e.index])
        }
    }

    /// One aggregation pass: `map` and the water lists into the emitters'
    /// energies, positions, levels and parameters, at `cx`'s listener,
    /// smoothing over `dt` seconds; positions are in the frame whose
    /// chunk is `frame_chunk` ([`crate::frame::AudioFrame::chunk`]).
    pub fn update(&mut self, map: &SoundMap, cx: &DriveContext<'_>, frame_chunk: IVec3, dt: f32) {
        let listener = cx.listener;
        for a in &mut self.acc {
            *a = Acc::default();
        }
        // Ground height per column: the chunk with the most dry surface.
        self.columns.clear();
        for (k, c) in map.chunk_map() {
            let n = c.counts[self.ground];
            if n == 0 {
                continue;
            }
            let y = c.centroid(self.ground, chunk_of(*k) - frame_chunk).y;
            match self.columns.last_mut() {
                // Keep the height of the strongest ground in the column.
                Some((col, best_y, best_n)) if *col == (k.0, k.1) => {
                    if n > *best_n {
                        (*best_y, *best_n) = (y, n);
                    }
                }
                _ => self.columns.push(((k.0, k.1), y, n)),
            }
        }
        let mut col_cursor = 0;
        for (k, c) in map.chunk_map() {
            let coord = chunk_of(*k);
            while col_cursor < self.columns.len() && self.columns[col_cursor].0 < (k.0, k.1) {
                col_cursor += 1;
            }
            let ground_y = self
                .columns
                .get(col_cursor)
                .filter(|(col, _, _)| *col == (k.0, k.1))
                .map(|(_, y, _)| *y);
            for (pi, plan) in self.plans.iter().enumerate() {
                let (count, centroid) = match plan.special {
                    None => slot_sum(c, coord - frame_chunk, &plan.slots),
                    Some(Special::Shore) => {
                        let sw = c.counts[self.surface_water] as f32;
                        if sw == 0.0 {
                            continue;
                        }
                        let w = if c.counts[self.ground] > 0 { 1.0 } else { 0.15 };
                        (sw * w, c.centroid(self.surface_water, coord - frame_chunk))
                    }
                    Some(_) => continue,
                };
                if count <= 0.0 {
                    continue;
                }
                let info = ChunkInfo {
                    count,
                    centroid,
                    ground_y,
                };
                let hero = self.hero_chunk[pi];
                accumulate(&mut self.acc[pi], plan, &info, coord, hero, listener, cx);
            }
        }
        for (pi, plan) in self.plans.iter().enumerate() {
            let list = match plan.special {
                Some(Special::WaterFlux) => &self.flow,
                Some(Special::Foam) => &self.foam,
                _ => continue,
            };
            for s in list {
                let info = ChunkInfo {
                    count: s.value,
                    centroid: s.centroid,
                    ground_y: None,
                };
                let hero = self.hero_chunk[pi];
                accumulate(&mut self.acc[pi], plan, &info, s.chunk, hero, listener, cx);
            }
        }
        // Heroes: keep the current chunk unless a clearly stronger one
        // appeared; take its share out of the quadrants.
        for (pi, plan) in self.plans.iter().enumerate() {
            if !plan.hero {
                continue;
            }
            let a = &mut self.acc[pi];
            let (best_e, best_chunk, best_p, best_c) = a.best;
            let (cur_e, cur_p, cur_c) = a.cur;
            let chosen = if cur_e > 0.0 && best_e <= cur_e * HERO_HYSTERESIS {
                Some((cur_e, cur_p, cur_c))
            } else if best_e > 0.0 {
                self.hero_chunk[pi] = Some(best_chunk);
                Some((best_e, best_p, best_c))
            } else {
                self.hero_chunk[pi] = None;
                None
            };
            if let Some((e, p, c)) = chosen {
                a.hero_now = Some((e, p, c));
                let shares = shares_for(p - listener);
                for (q, &sh) in shares.iter().enumerate() {
                    a.e[q] = (a.e[q] - sh * e).max(0.0);
                    a.c[q] = (a.c[q] - sh * c).max(0.0);
                    a.p[q] -= sh * e * p;
                }
            }
        }
        let alpha = 1.0 - (-dt.max(0.0) / POSITION_TAU_S).exp();
        for e in &mut self.emitters {
            let plan = &self.plans[e.category];
            let a = &self.acc[e.category];
            let (energy, count, target) = if e.ambient {
                (1.0, 1.0, listener)
            } else if e.index == HERO {
                a.hero_now
                    .map_or((0.0, 0.0, e.position), |(en, p, c)| (en, c, p))
            } else {
                let en = a.e[e.index];
                let p = if en > 1e-9 {
                    a.p[e.index] / en
                } else {
                    e.position
                };
                (en, a.c[e.index], p)
            };
            if e.energy <= 1e-9 || e.ambient {
                e.position = target;
            } else {
                e.position += (target - e.position) * alpha;
            }
            e.energy = energy;
            e.count = count;
            e.distance = e.position.distance(listener);
            let input = EmitterInput {
                energy,
                count,
                position: e.position,
                distance: e.distance,
                hero: e.index == HERO,
            };
            let Drive { level, params } = if energy > 0.0 {
                plan.layer.drive(cx, &input)
            } else {
                Drive::default()
            };
            e.level = level.max(0.0) * plan.gain;
            e.params = params;
        }
    }
}

/// Sum and centroid of `slots` in chunk `c`.
fn slot_sum(c: &ChunkSound, coord: IVec3, slots: &[usize]) -> (f32, Vec3) {
    let mut n = 0.0f32;
    let mut p = Vec3::ZERO;
    for &s in slots {
        if s >= MAX_SLOTS || c.nonzero & (1 << s) == 0 {
            continue;
        }
        let k = c.counts[s] as f32;
        n += k;
        p += c.centroid(s, coord) * k;
    }
    if n > 0.0 {
        (n, p / n)
    } else {
        (0.0, Vec3::ZERO)
    }
}

fn shares_for(v: Vec3) -> [f32; QUADRANTS] {
    if v.x * v.x + v.z * v.z < 0.25 {
        [0.25; QUADRANTS]
    } else {
        quadrant_shares(azimuth(v))
    }
}

fn accumulate(
    a: &mut Acc,
    plan: &CategoryPlan,
    info: &ChunkInfo,
    chunk: IVec3,
    hero: Option<IVec3>,
    listener: Vec3,
    cx: &DriveContext<'_>,
) {
    let d = info.centroid.distance(listener);
    if d > plan.radius_m + CHUNK_M * 0.5 {
        return;
    }
    let w = plan.layer.chunk_weight(info, cx);
    if w <= 0.0 {
        return;
    }
    let e = w * attenuation(d);
    let shares = shares_for(info.centroid - listener);
    for (q, &sh) in shares.iter().enumerate() {
        a.e[q] += sh * e;
        a.c[q] += sh * w;
        a.p[q] += sh * e * info.centroid;
    }
    if plan.hero && d <= HERO_REACH_M {
        if e > a.best.0 {
            a.best = (e, chunk, info.centroid, w);
        }
        if hero == Some(chunk) {
            a.cur = (e, info.centroid, w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_sum_to_one_and_follow_the_axes() {
        for i in 0..360 {
            let phi = (i as f32).to_radians();
            let s = quadrant_shares(phi);
            assert!((s.iter().sum::<f32>() - 1.0).abs() < 1e-5, "{i}: {s:?}");
        }
        // On the north-east axis everything goes to "ne".
        let ne = quadrant_shares(azimuth(Vec3::new(1.0, 0.0, -1.0)));
        assert!((ne[0] - 1.0).abs() < 1e-5);
        let sw = quadrant_shares(azimuth(Vec3::new(-1.0, 0.0, 1.0)));
        assert!((sw[2] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn attenuation_falls_with_distance() {
        assert!((attenuation(0.0) - 1.0).abs() < 1e-6);
        assert!((attenuation(D0_M) - 0.5).abs() < 1e-6);
        assert!(attenuation(10.0) > attenuation(20.0));
    }
}
