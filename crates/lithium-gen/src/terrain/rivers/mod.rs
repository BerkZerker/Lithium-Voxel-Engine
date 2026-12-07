//! Generated rivers (`docs/systems/water.md` "Generated seas, lakes,
//! outlets and rivers"): static flat-surface channels connecting an
//! inland head to the sea or a lake.
//!
//! A river is a carved channel of still water from a **head** inland to
//! its **mouth** in the sea or a lake, with one flat surface: the level of
//! the body it joins (the sea level, or the lake's level). It is one body
//! of water with the sea or the lake it meets, at rest from the start like
//! every generated body, so the water simulation has nothing to do: no
//! terraces, no lips, no falls.
//!
//! - **The course** ([`course`]): at most one source per
//!   [`RiverConfig::cell_m`] square, hashed, on high ground; a descent in
//!   `step_cm` steps along the lowest way, bent by a curl-noise meander,
//!   until it reaches the sea or a lake (a river that reaches neither is
//!   refused, so every river runs from A to B). The path runs on into the
//!   body it meets so the channel opens into it.
//! - **The head**: the channel is cut down to the level all the way, so
//!   it starts where the ground first rises more than
//!   [`RiverConfig::max_incision_cm`] above the level, walking upstream
//!   from the mouth: the river rises from the foot of the high ground, and
//!   the channel's rounded end closes it.
//! - **The channel** widens and deepens downstream (head to mouth width
//!   and depth over [`RiverConfig::flow_length_m`]), with a rounded bed.
//!   Beside it a metre of **bank** at two voxels over the level contains
//!   the water: lowered to it where the ground is higher, raised to it (a
//!   levee) where a lake river's ground dips below its level. A sea river
//!   needs no levee: ground below the sea level holds sea water at the
//!   same level.
//! - **The valley**: beyond the bank the ground is lowered to a slope
//!   rising from the bank, steeper at the head and gentler downstream, so
//!   a river cut into the land sits in a valley instead of a slot.
//!
//! Where two rivers of one level meet they join (one body). Where rivers
//! of different levels meet, the higher one's bank wins over the lower
//! one's channel ([`super::water`]'s column rule), so neither drains into
//! the other. Rivers are pure functions of the cell (and the config), so
//! every level of detail and every chunk border agree; courses are cached
//! per cell in a [`RiverCache`] because a descent costs a few thousand
//! height samples.

mod course;

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use glam::Vec2;
use serde::{Deserialize, Serialize};

use super::collapse::CollapseConfig;
use super::field::Fields;
use super::water::WaterConfig;

/// Salt of the river site hashes.
pub(crate) const RIVER_SALT: u32 = 0x2545_F491;
/// Bank width beside the channel, metres.
const BANK_W: f32 = 1.0;
/// Level 0 voxel edge, metres.
const VOXEL0: f32 = 1.0 / 16.0;
/// Voxels the banks and valley floor stand over the level.
const BANK_RISE: f32 = 2.0 * VOXEL0;
/// The bed's least depth under the level at the channel's edge, metres
/// (the rounded bed never meets the surface inside the channel).
const EDGE_DEPTH: f32 = 2.0 * VOXEL0;
/// The surface flow drawn on a river, metres per second (presentation:
/// the shader's flow scroll; the water itself is at rest).
const FLOW_SPEED: f32 = 0.4;

/// Generator parameters of rivers, part of [`WaterConfig`] (integers so
/// the config stays `Eq` and hashes exactly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RiverConfig {
    /// River sources per square kilometre (0 turns rivers off); many are
    /// refused (too low, in a lake, no sea or lake within reach).
    pub rivers_per_km2: u32,
    /// Channel width at the head, centimetres.
    pub width_head_cm: u32,
    /// Channel width at full flow (the mouth of a long river), centimetres.
    pub width_mouth_cm: u32,
    /// Water depth in the middle of the channel at the head, centimetres.
    pub depth_head_cm: u32,
    /// Water depth in the middle at full flow, centimetres.
    pub depth_mouth_cm: u32,
    /// Lowest source ground above the sea level, centimetres.
    pub spring_height_cm: i32,
    /// Deepest the channel cuts below the ground, centimetres: upstream
    /// of the first point (from the mouth) where the ground rises higher
    /// above the level, there is no river.
    pub max_incision_cm: u32,
    /// Slope of a valley's sides at the head, rise over run per mille.
    pub valley_slope_permille: u32,
    /// Slope of a valley's sides at full flow (gentler: wider valleys
    /// downstream), per mille.
    pub valley_slope_mouth_permille: u32,
    /// Widest a valley reaches beyond the bank, centimetres.
    pub valley_max_cm: u32,
    /// Length of river from its head after which the width, depth and
    /// valley slope are the mouth's, metres.
    pub flow_length_m: u32,
    /// Side of the square that holds at most one source, metres.
    pub cell_m: u32,
    /// Descent step, centimetres.
    pub step_cm: u32,
    /// Most descent steps (a river's longest course is `step_cm` times
    /// this).
    pub max_steps: u32,
}

impl RiverConfig {
    /// The default world's rivers.
    pub const DEFAULT: Self = Self {
        rivers_per_km2: 8,
        width_head_cm: 300,
        width_mouth_cm: 1100,
        depth_head_cm: 80,
        depth_mouth_cm: 220,
        spring_height_cm: 300,
        max_incision_cm: 1000,
        valley_slope_permille: 900,
        valley_slope_mouth_permille: 300,
        valley_max_cm: 3200,
        flow_length_m: 400,
        cell_m: 320,
        step_cm: 500,
        max_steps: 160,
    };

    /// No rivers.
    pub const OFF: Self = Self {
        rivers_per_km2: 0,
        ..Self::DEFAULT
    };

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.rivers_per_km2,
            self.width_head_cm,
            self.width_mouth_cm,
            self.depth_head_cm,
            self.depth_mouth_cm,
            self.spring_height_cm as u32,
            self.max_incision_cm,
            self.valley_slope_permille,
            self.valley_slope_mouth_permille,
            self.valley_max_cm,
            self.flow_length_m,
            self.cell_m,
            self.step_cm,
            self.max_steps,
        ] {
            h.write_u32(v);
        }
    }

    /// Side of a source's cell, metres.
    pub fn cell(&self) -> f32 {
        self.cell_m.max(16) as f32
    }

    /// The descent step, metres.
    fn step(&self) -> f32 {
        self.step_cm.max(100) as f32 / 100.0
    }

    /// The most descent steps.
    fn max_steps(&self) -> usize {
        self.max_steps.clamp(1, 1024) as usize
    }

    /// The widest half channel, metres.
    fn max_half_width(&self) -> f32 {
        (self.width_head_cm.max(self.width_mouth_cm) as f32 / 200.0).max(VOXEL0)
    }

    /// The widest valley beyond a bank, metres.
    fn max_valley(&self) -> f32 {
        self.valley_max_cm as f32 / 100.0
    }

    /// Farthest a river (channel, banks and valley, and the run into the
    /// body it meets) reaches from its source, metres.
    pub fn max_reach(&self) -> f32 {
        self.step() * (self.max_steps() + 4) as f32
            + self.max_half_width()
            + BANK_W
            + self.max_valley()
            + 64.0
    }

    /// Hash threshold for "this cell has a source".
    fn threshold(&self) -> u64 {
        let area = (self.cell() * self.cell()) as u64;
        (self.rivers_per_km2 as u64 * area * (1u64 << 32) / 1_000_000).min(u32::MAX as u64)
    }
}

impl Default for RiverConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// One channel sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiverSample {
    /// Position on the path (x, z metres).
    pub p: Vec2,
    /// Half the channel's width here, metres.
    pub half_width: f32,
    /// Water depth in the middle of the channel here, metres.
    pub depth: f32,
    /// Slope of the valley's sides here (rise over run).
    pub slope: f32,
    /// How far beyond the bank the valley reaches here, metres.
    pub valley: f32,
}

/// A segment of a bin of columns ([`River::segments_near`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NearSeg {
    /// The segment (sample `seg` to `seg + 1`).
    pub seg: u32,
    /// A lower bound of the squared distance (m^2) from any point of the
    /// bin to the segment.
    pub lb2: f32,
}

/// What a river does to one column ([`River::hit`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RiverHit {
    /// The channel: water at `level` over a bed at `bed` (the column's
    /// ground is the lower of the two).
    Channel {
        /// The river's water surface, metres.
        level: f32,
        /// The bed, metres.
        bed: f32,
    },
    /// The bank: the ground stands [`BANK_RISE`] over `level` (lowered to
    /// it, and raised to it where `levee`).
    Bank {
        /// The river's water surface, metres.
        level: f32,
        /// Whether ground under the bank height is raised (a lake river's
        /// levee; a sea river has none).
        levee: bool,
    },
    /// The valley: ground above `ground` is lowered to it.
    Valley {
        /// The valley's ground, metres.
        ground: f32,
    },
}

impl RiverHit {
    /// The bank's ground over a column of ground `h`.
    pub fn bank_ground(level: f32, levee: bool, h: f32) -> f32 {
        let top = level + BANK_RISE;
        if h > top || levee { top } else { h }
    }
}

/// One generated river.
#[derive(Debug, Clone, PartialEq)]
pub struct River {
    /// Source grid cell.
    pub cell: (i32, i32),
    /// Channel samples, head first, one a metre.
    pub samples: Vec<RiverSample>,
    /// The flat water surface, metres (the sea level or the lake's level
    /// it meets, a multiple of a level 0 voxel).
    pub level: f32,
    /// Whether it flows into the sea (else into a lake): a sea river
    /// raises no levees.
    pub to_sea: bool,
    /// The sample where the river meets the sea or its lake (the samples
    /// after it run on into that body).
    pub mouth: usize,
    /// Bounds of the channel, banks and valley (x, z metres).
    pub lo: Vec2,
    /// See [`River::lo`].
    pub hi: Vec2,
    /// The widest half channel, metres.
    half_width: f32,
    /// The widest valley of any sample, metres beyond the bank.
    valley: f32,
}

impl River {
    /// The river of cell `(cx, cz)`, if it has one.
    pub fn for_cell(
        fields: &Fields,
        water: &WaterConfig,
        collapse: &CollapseConfig,
        seed: u32,
        cx: i32,
        cz: i32,
    ) -> Option<River> {
        course::build(fields, water, collapse, seed, cx, cz)
    }

    /// Indices of the segments (sample `i` to `i + 1`) whose channel,
    /// banks or valley may meet the box `[lo, hi]` (x, z metres), pushed
    /// to `out`.
    pub fn segments_in_box(&self, lo: Vec2, hi: Vec2, out: &mut Vec<u32>) {
        out.clear();
        if self.hi.cmplt(lo).any() || self.lo.cmpgt(hi).any() {
            return;
        }
        let pad = self.half_width + BANK_W + self.valley;
        for (i, w) in self.samples.windows(2).enumerate() {
            let a = w[0].p.min(w[1].p) - pad;
            let b = w[0].p.max(w[1].p) + pad;
            if a.cmple(hi).all() && b.cmpge(lo).all() {
                out.push(i as u32);
            }
        }
    }

    /// Of `segs`, append to `out` those whose channel, banks or valley
    /// may meet the box `[lo, hi]` (x, z metres), nearest first: each
    /// with a lower bound of its squared distance to any point of the
    /// box, sorted by that bound (then by segment), so a column's scan
    /// can stop at the first segment that cannot matter.
    pub fn segments_near(&self, segs: &[u32], lo: Vec2, hi: Vec2, out: &mut Vec<NearSeg>) {
        let pad = self.half_width + BANK_W + self.valley + 0.5;
        let start = out.len();
        for &s in segs {
            let (a, b) = (self.samples[s as usize].p, self.samples[s as usize + 1].p);
            let (smin, smax) = (a.min(b), a.max(b));
            if smin.cmple(hi + pad).all() && smax.cmpge(lo - pad).all() {
                // Box to box distance, less a margin larger than the
                // rounding of `scan`'s distance at these coordinates, so
                // the bound never exceeds a computed distance.
                let gap = (smin - hi).max(lo - smax).max(Vec2::ZERO).length();
                let eps = 0.01 + 1e-5 * (lo.abs().max(hi.abs()).max_element());
                let lb = (gap - eps).max(0.0);
                out.push(NearSeg {
                    seg: s,
                    lb2: lb * lb,
                });
            }
        }
        out[start..].sort_unstable_by(|a, b| a.lb2.total_cmp(&b.lb2).then(a.seg.cmp(&b.seg)));
    }

    /// Over segments `segs` (segment, lower bound of its squared distance
    /// to `p`): the nearest sample to `p` and the distance to the path
    /// (metres). Ties go to the lowest segment, so the order of `segs`
    /// never changes the result; given in ascending bound order, the scan
    /// stops at the first segment whose bound exceeds the nearest
    /// distance found.
    fn scan(&self, segs: impl IntoIterator<Item = (u32, f32)>, p: Vec2) -> Option<(usize, f32)> {
        let mut best: Option<(f32, usize, usize)> = None;
        for (s, lb2) in segs {
            if best.is_some_and(|b| lb2 > b.0) {
                break;
            }
            let s = s as usize;
            let (a, b) = (self.samples[s].p, self.samples[s + 1].p);
            let ab = b - a;
            let l2 = ab.length_squared();
            let t = if l2 > 0.0 {
                ((p - a).dot(ab) / l2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let d2 = (p - (a + ab * t)).length_squared();
            if best.is_none_or(|b| d2 < b.0 || (d2 == b.0 && s < b.2)) {
                best = Some((d2, if t < 0.5 { s } else { s + 1 }, s));
            }
        }
        best.map(|(d2, i, _)| (i, d2.sqrt()))
    }

    /// `segs` as unbounded scan input.
    fn all(segs: &[u32]) -> impl Iterator<Item = (u32, f32)> + '_ {
        segs.iter().map(|&s| (s, 0.0))
    }

    /// What the river does to the column at `(x, z)` (metres) with ground
    /// `h`, using segments `segs` (sorted by [`River::segments_near`]):
    /// its channel, its bank or its valley; `None` beyond them or where
    /// the valley would not lower the ground.
    pub fn hit(&self, segs: &[NearSeg], x: f32, z: f32, h: f32) -> Option<RiverHit> {
        let it = segs.iter().map(|n| (n.seg, n.lb2));
        let (i, d) = self.scan(it, Vec2::new(x, z))?;
        self.hit_from(i, d, h)
    }

    /// [`River::hit`] over segments `segs` in any order.
    pub fn hit_all(&self, segs: &[u32], x: f32, z: f32, h: f32) -> Option<RiverHit> {
        let (i, d) = self.scan(Self::all(segs), Vec2::new(x, z))?;
        self.hit_from(i, d, h)
    }

    /// [`River::hit`] given the nearest sample `i` and the distance `d`.
    fn hit_from(&self, i: usize, d: f32, h: f32) -> Option<RiverHit> {
        let s = self.samples[i];
        if d < s.half_width {
            // A rounded bed, its edge two voxels under the surface.
            let t = d / s.half_width;
            let bed = self.level - EDGE_DEPTH - (s.depth - EDGE_DEPTH).max(0.0) * (1.0 - t * t);
            return Some(RiverHit::Channel {
                level: self.level,
                bed,
            });
        }
        if d < s.half_width + BANK_W {
            return Some(RiverHit::Bank {
                level: self.level,
                levee: !self.to_sea,
            });
        }
        let out = d - s.half_width - BANK_W;
        if out >= s.valley {
            return None;
        }
        let g = self.level + BANK_RISE + s.slope * out;
        (g < h).then_some(RiverHit::Valley { ground: g })
    }

    /// The box (x, z metres, low and high corners) outside which
    /// [`River::flow_at`] over segments `segs` finds nothing: their ends'
    /// box grown by the widest half channel.
    pub fn flow_box(&self, segs: &[u32]) -> (Vec2, Vec2) {
        let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
        for &s in segs {
            for p in [self.samples[s as usize].p, self.samples[s as usize + 1].p] {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        (lo - self.half_width, hi + self.half_width)
    }

    /// Of `segs`, into `out` (cleared, in `segs` order) those whose
    /// channel may hold a point of the box `[lo, hi]` (x, z metres): at
    /// every point of the box [`River::flow_at`] over them gives what it
    /// gives over all of `segs` (U8x). A segment left out lies more than
    /// a metre past the widest half channel from the whole box, so it is
    /// neither the nearest segment of a point in the channel nor in a tie
    /// with it.
    pub fn channel_segments(&self, segs: &[u32], lo: Vec2, hi: Vec2, out: &mut Vec<u32>) {
        out.clear();
        let pad = self.half_width + 1.0;
        out.extend(segs.iter().copied().filter(|&s| {
            let (a, b) = (self.samples[s as usize].p, self.samples[s as usize + 1].p);
            (a.min(b) - pad).cmple(hi).all() && (a.max(b) + pad).cmpge(lo).all()
        }));
    }

    /// The surface flow of the channel column at `(x, z)` (metres), using
    /// segments `segs`: the path's direction downstream times a slow
    /// drift, and the water surface; `None` outside the channel and past
    /// the mouth (the sea or the lake is still). Presentation only (the
    /// shader's flow scroll and what floats on it): the water itself is
    /// at rest.
    pub fn flow_at(&self, segs: &[u32], x: f32, z: f32) -> Option<(Vec2, f32)> {
        let (i, d) = self.scan(Self::all(segs), Vec2::new(x, z))?;
        let s = self.samples[i];
        if d >= s.half_width || i > self.mouth {
            return None;
        }
        let (a, b) = if i + 1 < self.samples.len() {
            (s.p, self.samples[i + 1].p)
        } else {
            (self.samples[i.saturating_sub(1)].p, s.p)
        };
        Some(((b - a).normalize_or_zero() * FLOW_SPEED, self.level))
    }

    /// Whether a trunk or prop based at `(x, z)` with footprint radius
    /// `r` would stand in the channel or on its banks.
    pub fn blocks(&self, segs: &[u32], x: f32, z: f32, r: f32) -> bool {
        self.scan(Self::all(segs), Vec2::new(x, z))
            .is_some_and(|(i, d)| d < self.samples[i].half_width + BANK_W + r)
    }

    /// The lowest bed of the river, metres.
    pub fn lowest_bed(&self) -> f32 {
        let deepest = self.samples.iter().map(|s| s.depth).fold(0.0, f32::max);
        self.level - deepest.max(EDGE_DEPTH)
    }

    /// The water surface, metres (every column of the river has it).
    pub fn highest_level(&self) -> f32 {
        self.level
    }
}

/// Cell to river (or none), as cached.
type CellMap = BTreeMap<(i32, i32), Option<Arc<River>>>;

/// Rivers by cell, computed once (a pure function of the cell and the
/// config, so caching cannot change a world). Shared by the generator's
/// worker threads.
#[derive(Debug, Default)]
pub struct RiverCache {
    /// Read-locked by the lookups (U8x: the river flow pages of a 128 m
    /// reach, built on every thread of the pool, queued on one mutex for
    /// their cells a chunk column).
    cells: RwLock<CellMap>,
}

/// Cells kept before the cache starts over.
const CACHE_CELLS: usize = 4096;

impl RiverCache {
    fn get(&self, cell: (i32, i32), make: impl FnOnce() -> Option<River>) -> Option<Arc<River>> {
        if let Ok(map) = self.cells.read()
            && let Some(r) = map.get(&cell)
        {
            return r.clone();
        }
        let r = make().map(Arc::new);
        if let Ok(mut map) = self.cells.write() {
            if map.len() >= CACHE_CELLS {
                map.clear();
            }
            map.insert(cell, r.clone());
        }
        r
    }
}

/// The rivers whose channel, banks or valley may meet the `xz` box
/// `[lo, hi]` (metres), cell order (z, then x).
#[allow(clippy::too_many_arguments)] // reason: the generator's state, passed through
pub fn rivers_in_box(
    fields: &Fields,
    water: &WaterConfig,
    collapse: &CollapseConfig,
    seed: u32,
    cache: &RiverCache,
    lo: Vec2,
    hi: Vec2,
    out: &mut Vec<Arc<River>>,
) {
    out.clear();
    if water.rivers.rivers_per_km2 == 0 {
        return;
    }
    let (reach, cell) = (water.rivers.max_reach(), water.rivers.cell());
    let c0 = ((lo - reach) / cell).floor().as_ivec2();
    let c1 = ((hi + reach) / cell).floor().as_ivec2();
    for cz in c0.y..=c1.y {
        for cx in c0.x..=c1.x {
            let r = cache.get((cx, cz), || {
                River::for_cell(fields, water, collapse, seed, cx, cz)
            });
            if let Some(r) = r
                && r.hi.cmpge(lo).all()
                && r.lo.cmple(hi).all()
            {
                out.push(r);
            }
        }
    }
}
