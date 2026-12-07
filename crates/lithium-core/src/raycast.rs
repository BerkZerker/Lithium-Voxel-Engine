//! CPU traversal mirroring `trace.wgsl` line for line (§5).
//!
//! Three nested Amanatides-Woo DDAs (chunk -> brick -> voxel) inside a
//! multi-level loop. Each nested DDA restarts at the entry point of the cell
//! it enters: the start cell is `floor(ray(t_enter))` clamped into the parent
//! cell, never nudged by an epsilon, and `t_next` is derived from scratch.
//!
//! `t` is always in units of the ray direction length (metres for a unit
//! direction) at every level: level voxel space is world space scaled by
//! `voxels_per_m(lod)`, and the scaled ray `(o*s, d*s)` has the same `t`.
//!
//! Hits report the voxel the ray enters first and the face it enters
//! through. A ray whose start point (`ray(t_min)`) is already inside a solid
//! voxel hits at `t = t_min`; its normal is the face the ray would have
//! entered through had it started outside (`-sign(dir)` on the axis whose
//! previous boundary crossing is latest). The normal is therefore never zero.
//!
//! Exact skips ([`TraceSkips`]): a chunk's brick walk can be clipped to
//! the tight box of its non-empty bricks ([`bounds`]), and the chunk walk
//! can jump over cubes of empty chunks given a distance field
//! ([`distance`]). Both step through the same cells with the same
//! arithmetic as the plain walk and only leave out the reads of cells
//! that must be empty, so hits are bit-identical; only the iteration
//! count drops.
//!
//! Translucent voxels: a trace with [`TraceSkips::translucent`] crosses
//! voxels of translucent materials (uniform translucent chunks and bricks
//! in one step, from the distance crossed) instead of stopping at them,
//! and reports the light they took in [`TraceResult::transmission`]: the
//! path length inside them and the optical depth `sum(extinction *
//! length)` per channel. Without the flag a translucent voxel is a hit
//! like any other (primary rays stop at water). The GPU does the same
//! behind the `TRACE_TRANSLUCENT` override. Translucent voxels of objects
//! are always hits.
//!
//! Unloaded chunks (still streaming in) defer to the next coarser level:
//! a run of `UNLOADED` chunks at level L is traced at levels `> L` over the
//! run's span, then the trace drops back to the finest level. The coarsest
//! level treats `UNLOADED` as air. So a point is always traced at the
//! finest level whose window contains it, whose trace distance reaches it
//! and whose chunk there is loaded ([`World::sample_level`]).

use glam::{DVec3, IVec3, Vec3};

use crate::consts::{MAX_LEVELS, VOXELS_PER_METER};
use crate::world::World;

pub mod bounds;
mod cross;
pub mod distance;
mod foliage;
mod levels;
mod walk;

use walk::LevelTrace;

use distance::ChunkDistances;

/// Level switches per ray: one per level plus two per run of unloaded
/// chunks that falls back to a coarser level (streaming in progress).
pub const MAX_LEVEL_SWITCHES: usize = 16;
const _: () = assert!(MAX_LEVEL_SWITCHES > MAX_LEVELS);
/// Chunk DDA step cap per level (window is at most ~32+12+32 chunks across).
pub const MAX_CHUNK_STEPS: u32 = 3 * 32;
/// Brick DDA step cap per chunk (an 8^3 grid is crossed in at most 22 cells).
pub const MAX_BRICK_STEPS: u32 = 24;
/// Voxel DDA step cap per brick.
pub const MAX_VOXEL_STEPS: u32 = 24;
/// Global step cap; a ray hitting it reports a miss with `iterations == cap`.
pub const MAX_TOTAL_ITERATIONS: u32 = 4096;
/// After leaving a level at `t_exit`, the next level starts at
/// `t_exit + LEVEL_SWITCH_EPS_VOXELS * voxel_size_m(level)`.
pub const LEVEL_SWITCH_EPS_VOXELS: f32 = 1e-3;
/// Replacement for exactly-zero direction components (sign preserved).
pub const MIN_DIR_COMPONENT: f32 = 1e-20;
/// Translucent cells a crossing ray ([`TraceSkips::translucent`]) passes
/// per level span before the next one counts as opaque (each restarts the
/// level's walk).
pub const MAX_RAY_CROSSINGS: u32 = 96;
/// How far past a translucent cell's exit plane a crossing ray resumes
/// its level walk, in cell edges along the exit axis (the restart lands
/// in the next cell, never back in the one it left).
pub const CROSS_RESUME: f32 = 1e-3;
/// Relative gap (to `max(|t|, 1)`) within which two exit planes of a
/// translucent cell count as one edge or corner: the resume clears them
/// all.
pub const CORNER_TIE: f32 = 1e-6;
/// Most voxel steps of one crossing's run through a pool brick (a ray
/// crosses at most 22 voxels of an 8^3 brick): the voxels of the hit's
/// material it meets one after another count as one crossing.
pub const RUN_STEPS: u32 = 22;

/// A ray in world space: an anchor (a level 0 voxel on the
/// [`crate::coords::ANCHOR_LATTICE_VOXELS`] lattice) plus an `f32` origin
/// in metres from it. Within 512 m of the world origin the anchor is zero
/// and the origin is the world position, so near the origin the trace's
/// arithmetic is the same as with absolute `f32` positions; far out the
/// origin stays within 512 m of the anchor and keeps its precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    /// Level 0 voxel the origin is measured from.
    pub anchor: IVec3,
    /// Origin in metres from the anchor.
    pub origin: Vec3,
    /// Direction; `t` is measured in units of its length.
    pub dir: Vec3,
}

impl Ray {
    /// A ray with a normalised direction, so `t` is in metres, from an
    /// origin in world metres given as `f32` (anchored at zero: for
    /// points near the world origin; [`Ray::from_world`] works anywhere).
    pub fn new(origin: Vec3, dir: Vec3) -> Self {
        Self {
            anchor: IVec3::ZERO,
            origin,
            dir: dir.normalize(),
        }
    }

    /// A ray from world point `origin` with a normalised direction,
    /// anchored at the nearest lattice point
    /// ([`crate::coords::lattice_anchor`]).
    pub fn from_world(origin: DVec3, dir: Vec3) -> Self {
        let anchor = crate::coords::lattice_anchor(origin);
        Self {
            anchor,
            origin: crate::coords::offset_from(origin, anchor),
            dir: dir.normalize(),
        }
    }

    /// The anchor in world metres.
    #[inline]
    pub fn anchor_m(&self) -> DVec3 {
        self.anchor.as_dvec3() / VOXELS_PER_METER as f64
    }

    /// The anchor in level voxels at `lod` (exact: the lattice is a whole
    /// number of chunks at every level).
    #[inline]
    pub fn anchor_at(&self, lod: u8) -> IVec3 {
        self.anchor >> lod as i32
    }

    /// Point at parameter `t`, in metres from the anchor.
    #[inline]
    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.dir * t
    }

    /// Point at parameter `t` in world metres.
    #[inline]
    pub fn at_world(&self, t: f32) -> DVec3 {
        self.anchor_m() + self.at(t).as_dvec3()
    }
}

/// The first solid voxel along a ray.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// Ray parameter of the entry point.
    pub t: f32,
    /// Outward normal of the entered face (unit axis vector).
    pub normal: IVec3,
    /// Material id of the hit voxel.
    pub material: u8,
    /// Level the hit was found in.
    pub level: u8,
    /// Level-local voxel coordinate of the hit voxel.
    pub voxel: IVec3,
    /// DDA steps taken (for the heat-map view).
    pub iterations: u32,
    /// The serial of the object hit, or `None` for the world. For an
    /// object, `level` is
    /// 0, `voxel` is the object voxel plus the object's
    /// [`crate::ObjectState::voxel_origin`] and `normal` is in object axes
    /// ([`World::hit_normal`] gives the world normal).
    pub object: Option<u64>,
}

/// Full traversal result, including the step count on a miss.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceResult {
    /// The hit, if any.
    pub hit: Option<Hit>,
    /// DDA steps taken; `MAX_TOTAL_ITERATIONS` for a capped ray.
    pub iterations: u32,
    /// The translucent voxels a [`TraceSkips::translucent`] trace crossed
    /// before its hit (or to its end on a miss); zero otherwise.
    pub transmission: Transmission,
}

/// Largest gap between two translucent crossings, in voxels of their
/// level, that still continues one run ([`Transmission`]; WGSL twin
/// `CROSS_RUN_GAP` in `trace.wgsl`).
pub const CROSS_RUN_GAP: f32 = 0.01;

/// The first this many voxels of a run's path at a coarse level count as
/// a thin pane ([`Transmission`]; sqrt 3, the longest path through one
/// voxel; WGSL twin `CROSS_THIN_VOXELS` in `trace.wgsl`).
pub const CROSS_THIN_VOXELS: f32 = 1.732_050_8;

/// The light a trace through translucent voxels took: what tints shadows
/// and bounce light behind stained glass and attenuates sunlight on a
/// lake bed. Presentation only.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Transmission {
    /// Path length inside translucent voxels (units of the ray
    /// direction: metres for a unit direction). The GPU's
    /// `trace_translucent_t`.
    pub translucent_t: f32,
    /// Optical depth per channel, `sum(extinction * length)` over the
    /// crossings ([`crate::GpuMaterial::extinction`]). The GPU's
    /// `trace_optical_depth`.
    pub optical_depth: Vec3,
    /// Where the last crossing ended (`t`): a crossing that starts there
    /// continues the same run of translucent cells.
    pub(crate) cross_end: f32,
    /// Path length of the current run.
    pub(crate) cross_run: f32,
}

impl Transmission {
    /// Nothing crossed.
    pub const NONE: Transmission = Transmission {
        translucent_t: 0.0,
        optical_depth: Vec3::ZERO,
        cross_end: 0.0,
        cross_run: 0.0,
    };

    /// The fraction of light that gets through, per channel:
    /// `exp(-optical_depth)` (Beer-Lambert).
    pub fn transmittance(&self) -> Vec3 {
        let d = self.optical_depth;
        Vec3::new(libm::expf(-d.x), libm::expf(-d.y), libm::expf(-d.z))
    }

    /// Add a crossing from `t0` to `t1` through material `extinction` at
    /// level `level` (`liquid`: a liquid's voxels). At a coarse level the
    /// first [`CROSS_THIN_VOXELS`] voxels of a run of solid translucent
    /// cells count `2^-level` of their length: the any-rule makes a
    /// one-voxel pane a whole coarse voxel thick, and its tint would
    /// otherwise compound `2^level` times; the rest of a run (a thick
    /// block) and liquids count whole.
    #[inline]
    fn cross(&mut self, extinction: [f32; 3], t0: f32, t1: f32, level: usize, liquid: bool) {
        let len = t1 - t0;
        let vs = crate::coords::voxel_size_m(level as u8);
        // Contiguous within a hundredth of a voxel of the level: the
        // ray-query walk enters the next brick at a box entry computed
        // apart from the last exit.
        if !(self.translucent_t > 0.0 && t0 <= self.cross_end + CROSS_RUN_GAP * vs) {
            self.cross_run = 0.0;
        }
        let mut eff = len;
        if level > 0 && !liquid {
            // min then max, not clamp: a crossing may end a hair before it
            // starts (t rounding), and clamp would panic on len < 0.
            let thin = (CROSS_THIN_VOXELS * vs - self.cross_run).min(len).max(0.0);
            eff = len - thin + thin * libm::ldexpf(1.0, -(level as i32));
        }
        self.cross_run += len;
        self.translucent_t += len;
        self.optical_depth += Vec3::from_array(extinction) * eff;
        self.cross_end = t1;
    }
}

/// The exact skips a CPU trace takes (ARCHITECTURE §5, "Exact skips").
/// Every combination finds the same hits, bit for bit; they differ only in
/// how many cells the walk reads, i.e. in [`TraceResult::iterations`].
/// The GPU takes the same skips per pass (pipeline overrides
/// `TRACE_BOXES`, `TRACE_JUMPS`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceSkips<'a> {
    /// Clip each chunk's brick walk to its tight brick box
    /// ([`bounds::BrickBox`]).
    pub boxes: bool,
    /// Jump over cubes of empty chunks using these distance fields, which
    /// must describe the world's current tables ([`ChunkDistances`]).
    pub jumps: Option<&'a ChunkDistances>,
    /// Cross translucent voxels instead of stopping at them, recording
    /// their light in [`TraceResult::transmission`]. Unlike the two exact
    /// skips this changes hits: a refracted or shadow ray finds the lake
    /// bed, not the water surface. The GPU's `trace_skip_translucent`.
    pub translucent: bool,
    /// Draw foliage swayed by these parameters at levels 0 and 1
    /// (`crate::sway`): what the frame on screen shows, so a pick lands
    /// on the blade the player sees. Like `translucent` this changes
    /// hits. The GPU's `TRACE_FOLIAGE` pipelines.
    pub sway: Option<&'a crate::sway::SwayParams>,
}

impl TraceSkips<'_> {
    /// What [`World::trace_from_level`] uses: tight brick boxes (computed
    /// from the brick masks, always current), no jumps (they need a
    /// distance field kept in step with the tables).
    pub const DEFAULT: Self = Self {
        boxes: true,
        jumps: None,
        translucent: false,
        sway: None,
    };
    /// The plain walk: every cell read.
    pub const NONE: Self = Self {
        boxes: false,
        jumps: None,
        translucent: false,
        sway: None,
    };
    /// [`TraceSkips::DEFAULT`] crossing translucent voxels (what
    /// [`World::trace_through`] uses).
    pub const THROUGH: Self = Self {
        boxes: true,
        jumps: None,
        translucent: true,
        sway: None,
    };
}

/// Replace exactly-zero components by `±MIN_DIR_COMPONENT`.
#[inline]
pub fn safe_dir(d: Vec3) -> Vec3 {
    let fix = |c: f32| {
        if c == 0.0 {
            MIN_DIR_COMPONENT.copysign(c)
        } else {
            c
        }
    };
    Vec3::new(fix(d.x), fix(d.y), fix(d.z))
}

/// Ray parameter where the ray leaves box `[lo, hi]`.
#[inline]
fn ray_box_exit(o: Vec3, inv_d: Vec3, lo: Vec3, hi: Vec3) -> f32 {
    let t_lo = (lo - o) * inv_d;
    let t_hi = (hi - o) * inv_d;
    t_lo.max(t_hi).min_element()
}

/// `t` at which a ray (origin `o`, `inv_d = 1/dir`) enters box `[lo,
/// hi]`, or infinity when it misses it.
fn ray_box_entry(o: Vec3, inv_d: Vec3, lo: Vec3, hi: Vec3) -> f32 {
    let t_lo = (lo - o) * inv_d;
    let t_hi = (hi - o) * inv_d;
    let near = t_lo.min(t_hi).max_element();
    if near <= t_lo.max(t_hi).min_element() {
        near
    } else {
        f32::INFINITY
    }
}

/// `t` of the next boundary crossing per axis for a cell of edge `size`
/// whose min corner is `cell_min` (in the same space as `o`).
#[inline]
pub(crate) fn first_t_next(o: Vec3, inv_d: Vec3, step: IVec3, cell_min: Vec3, size: f32) -> Vec3 {
    let far = Vec3::select(step.cmpgt(IVec3::ZERO), Vec3::splat(size), Vec3::ZERO);
    (cell_min + far - o) * inv_d
}

/// Axis with the smallest component (ties: x, then y, then z).
#[inline]
pub(crate) fn argmin(v: Vec3) -> usize {
    if v.x <= v.y && v.x <= v.z {
        0
    } else if v.y <= v.z {
        1
    } else {
        2
    }
}

/// Face through which the ray entered the current cell when that is not
/// known from a step: the axis whose previous crossing `t_next - t_delta`
/// is latest.
#[inline]
pub(crate) fn entry_face(t_next: Vec3, t_delta: Vec3, step: IVec3) -> IVec3 {
    let prev = t_next - t_delta;
    let axis = if prev.x >= prev.y && prev.x >= prev.z {
        0
    } else if prev.y >= prev.z {
        1
    } else {
        2
    };
    let mut n = IVec3::ZERO;
    n[axis] = -step[axis];
    n
}

/// Per-level ray state shared by the nested DDAs (also an object's ray in
/// object voxel space, with `lod` 0).
pub(crate) struct LevelRay {
    /// The origin, level voxels from `anchor`.
    pub(crate) o: Vec3,
    /// Level voxel the origin and every float position are relative to
    /// (zero for object rays and near the world origin).
    pub(crate) anchor: IVec3,
    pub(crate) d: Vec3,
    pub(crate) inv_d: Vec3,
    pub(crate) step: IVec3,
    pub(crate) lod: u8,
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_far;
#[cfg(test)]
mod tests_iso;
#[cfg(test)]
mod tests_margin;
#[cfg(test)]
mod tests_sway;
#[cfg(test)]
mod tests_translucent;
