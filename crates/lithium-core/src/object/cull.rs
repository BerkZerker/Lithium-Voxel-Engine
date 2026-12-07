//! The object broad phase for rays: a uniform grid over the union of the
//! object boxes whose cells list the objects overlapping them, so a ray
//! tests only the objects in the cells it crosses instead of every
//! object. One structure for both tracers: the GPU mirror builds it over
//! the traced objects each frame and uploads its words
//! (`lithium_render::gpu_world::object_grid`, walked by
//! `trace_object_grid` in `trace.wgsl`), and
//! [`World::trace_objects`](crate::World::trace_objects) builds it over
//! the world's objects when they have changed and walks it the same way
//! ([`CullGrid::walk`]).
//!
//! The cells are compressed rows: `offsets[c]..offsets[c + 1]` index
//! `items`, the objects of cell `c` in ascending index order. Each object
//! is listed in every cell its box (widened by a hundredth of a cell)
//! covers. The walk tests an object only in the cell where the ray enters
//! its box (an entry before the cell was tested in an earlier cell, one
//! after it will be in a later one), so each object costs one test (a few
//! within rounding of a cell face) however many cells it spans.

use glam::{IVec3, UVec3, Vec3};

/// Most cells a grid holds.
pub const CULL_MAX_CELLS: usize = 32768;

/// Cells per axis at most.
pub const CULL_MAX_DIM: u32 = 64;

/// (object, cell) pairs a grid lists per object at most (the GPU mirror
/// sizes its buffer by it): a grid that would list more is made coarser.
/// 32 measured fastest for 256-4,096 objects in a pile (8 and 64 were
/// 3-8 % slower on the primary pass).
pub const CULL_ITEMS_PER_OBJECT: usize = 32;

/// Cells aimed for per object: about one object box per cell in a
/// scattered pile, so a ray that passes near an object meets few others.
const CELLS_PER_OBJECT: f32 = 8.0;

/// Each box is widened by this share of a cell before it marks cells, so
/// rounding in the cell walk never misses a cell the ray only grazes.
pub const CULL_PAD_CELLS: f32 = 0.01;

/// The walk tests an object in a cell when its box entry lies in the
/// cell's stretch of the ray widened by this share of a cell on each side
/// (rounding at a cell face). Below [`CULL_PAD_CELLS`], so the cell
/// holding the entry point always lists the object.
pub const CULL_SKIP_CELLS: f32 = 0.005;

/// A uniform grid of object lists over a set of boxes.
#[derive(Debug, Clone, Default)]
pub struct CullGrid {
    /// Min corner (the union of the boxes).
    pub min: Vec3,
    /// Cells per unit length on each axis.
    pub inv_cell: Vec3,
    /// Cells per axis; zero without boxes. Cell `(x, y, z)` is
    /// `x + y * dims.x + z * dims.x * dims.y`.
    pub dims: UVec3,
    /// `cells + 1` row offsets into the items, then the items (object
    /// indices): the layout the GPU reads.
    words: Vec<u32>,
    /// Per-box cell ranges (build scratch).
    ranges: Vec<(IVec3, IVec3)>,
}

impl CullGrid {
    /// Rebuild over `boxes` (min and max corners, in object index order),
    /// listing at most `max_items` (object, cell) pairs (at least
    /// `boxes.len()`): a grid that would list more is made coarser.
    /// Without boxes, or with a non-finite one, the grid is empty.
    pub fn build(&mut self, boxes: &[(Vec3, Vec3)], max_items: usize) {
        self.words.clear();
        self.dims = UVec3::ZERO;
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for &(a, b) in boxes {
            lo = lo.min(a);
            hi = hi.max(b);
        }
        let n = boxes.len();
        if n == 0 || !(lo.is_finite() && hi.is_finite()) {
            return;
        }
        // A flat extent gets one cell of any width.
        let extent = (hi - lo).max(Vec3::splat(1e-6));
        let mut target = (n as f32 * CELLS_PER_OBJECT).min(CULL_MAX_CELLS as f32);
        let (dims, inv_cell) = loop {
            let dims = grid_dims(hi - lo, target);
            let inv_cell = dims.as_vec3() / extent;
            let pad = CULL_PAD_CELLS / inv_cell;
            let top = dims.as_ivec3() - 1;
            let cell_of = |p: Vec3| {
                ((p - lo) * inv_cell)
                    .floor()
                    .as_ivec3()
                    .clamp(IVec3::ZERO, top)
            };
            self.ranges.clear();
            let mut items = 0usize;
            for &(a, b) in boxes {
                let (c0, c1) = (cell_of(a - pad), cell_of(b + pad));
                let s = c1 - c0 + 1;
                items += (s.x * s.y * s.z) as usize;
                self.ranges.push((c0, c1));
            }
            if items <= max_items || dims == UVec3::ONE {
                break (dims, inv_cell);
            }
            target = (target * 0.5).max(1.0);
        };
        let cells = (dims.x * dims.y * dims.z) as usize;
        // Counts per cell, then exclusive offsets, then the items in index
        // order (each row ascending).
        self.words.resize(cells + 1, 0);
        let index =
            |x: i32, y: i32, z: i32| (x as u32 + dims.x * (y as u32 + dims.y * z as u32)) as usize;
        for &(c0, c1) in &self.ranges {
            for z in c0.z..=c1.z {
                for y in c0.y..=c1.y {
                    for x in c0.x..=c1.x {
                        self.words[index(x, y, z) + 1] += 1;
                    }
                }
            }
        }
        for c in 0..cells {
            self.words[c + 1] += self.words[c];
        }
        let total = self.words[cells] as usize;
        self.words.resize(cells + 1 + total, 0);
        // Fill cursors: each row's next free item, kept in the row's own
        // offset (shifted back afterwards).
        for (k, &(c0, c1)) in self.ranges.iter().enumerate() {
            for z in c0.z..=c1.z {
                for y in c0.y..=c1.y {
                    for x in c0.x..=c1.x {
                        let c = index(x, y, z);
                        let at = self.words[c] as usize;
                        self.words[cells + 1 + at] = k as u32;
                        self.words[c] += 1;
                    }
                }
            }
        }
        for c in (1..=cells).rev() {
            self.words[c] = self.words[c - 1];
        }
        self.words[0] = 0;
        self.min = lo;
        self.inv_cell = inv_cell;
        self.dims = dims;
    }

    /// Cells in the grid.
    pub fn cells(&self) -> usize {
        (self.dims.x * self.dims.y * self.dims.z) as usize
    }

    /// The row offsets and items as one array (row `c` lists
    /// `words[cells + 1 + words[c]..cells + 1 + words[c + 1]]`): what the
    /// GPU mirror uploads.
    pub fn words(&self) -> &[u32] {
        &self.words
    }

    /// The objects listed in cell `c`, ascending.
    pub fn cell(&self, c: usize) -> &[u32] {
        let base = self.cells() + 1;
        &self.words[base + self.words[c] as usize..base + self.words[c + 1] as usize]
    }

    /// Walk the cells along `o + d t` for `t` in `[t_min, t_max]` in order
    /// and call `visit(object, (from, to), t_best)` for each object of
    /// each cell; the visitor tests the object only when the ray enters
    /// its box within `[from, to]` (the cell's stretch of the ray, widened
    /// by [`CULL_SKIP_CELLS`]; other entries are tested in other cells) and
    /// lowers `t_best` on a nearer hit. The walk ends after the cell holding
    /// `t_best`, at the grid's far side, or when `visit` returns false.
    /// `d` has no zero component (`crate::raycast::safe_dir`). The twin
    /// of `trace_object_grid` in `trace.wgsl`; returns `t_best`.
    pub fn walk(
        &self,
        o: Vec3,
        d: Vec3,
        t_min: f32,
        t_max: f32,
        mut visit: impl FnMut(u32, (f32, f32), &mut f32) -> bool,
    ) -> f32 {
        let mut t_best = t_max;
        if self.dims == UVec3::ZERO {
            return t_best;
        }
        let dims = self.dims.as_ivec3();
        let lo = self.min;
        let inv_d = 1.0 / d;
        let size = 1.0 / self.inv_cell;
        // The box clip is widened by a thousandth of a cell against
        // rounding (cells outside are clamped to the grid).
        let margin = size * 1e-3;
        let ga = (lo - margin - o) * inv_d;
        let gb = (lo + self.dims.as_vec3() * size + margin - o) * inv_d;
        let ta = ga.min(gb).max_element().max(t_min);
        let tb = ga.max(gb).min_element().min(t_max);
        if ta > tb {
            return t_best;
        }
        let step = d.signum().as_ivec3();
        let p = (o + d * ta - lo) * self.inv_cell;
        let mut cell = p.floor().as_ivec3().clamp(IVec3::ZERO, dims - 1);
        let next_face = lo + (cell + step.max(IVec3::ZERO)).as_vec3() * size;
        let mut t_next = (next_face - o) * inv_d;
        let t_delta = (size * inv_d).abs();
        let eps = CULL_SKIP_CELLS * size.min_element() / d.length();
        // The first cell takes every entry before it, the last every
        // entry after it.
        let mut from = f32::NEG_INFINITY;
        for _ in 0..dims.x + dims.y + dims.z {
            let c = (cell.x + dims.x * (cell.y + dims.y * cell.z)) as usize;
            let t_exit = t_next.min_element();
            let to = if t_exit >= tb {
                f32::INFINITY
            } else {
                t_exit + eps
            };
            for &k in self.cell(c) {
                if !visit(k, (from, to), &mut t_best) {
                    return t_best;
                }
            }
            if t_exit > t_best || t_exit >= tb {
                break;
            }
            let axis = argmin_axis(t_next);
            cell[axis] += step[axis];
            t_next[axis] += t_delta[axis];
            if cell.cmplt(IVec3::ZERO).any() || cell.cmpge(dims).any() {
                break;
            }
            from = t_exit - eps;
        }
        t_best
    }
}

/// The axis of the smallest component, the first on a tie (`argmin_mask`
/// in `trace.wgsl`).
fn argmin_axis(v: Vec3) -> usize {
    if v.x <= v.y && v.x <= v.z {
        0
    } else if v.y <= v.z {
        1
    } else {
        2
    }
}

/// Cells per axis for about `target` cells over `extent`: roughly cubic,
/// at most [`CULL_MAX_DIM`] per axis and [`CULL_MAX_CELLS`] in all.
fn grid_dims(extent: Vec3, target: f32) -> UVec3 {
    // Edge of a cubic cell giving `target` cells over the box (the
    // smallest extent counts as at least a hundredth of the largest).
    let e = extent.max(Vec3::splat(extent.max_element() * 0.01 + 1e-6));
    let edge = (e.x * e.y * e.z / target).cbrt();
    let mut dims = (e / edge)
        .round()
        .as_uvec3()
        .clamp(UVec3::ONE, UVec3::splat(CULL_MAX_DIM));
    while (dims.x * dims.y * dims.z) as usize > CULL_MAX_CELLS {
        let m = dims.max_element();
        dims = UVec3::new(
            dims.x - (dims.x == m) as u32,
            dims.y - (dims.y == m) as u32,
            dims.z - (dims.z == m) as u32,
        );
    }
    dims
}

#[cfg(test)]
#[path = "cull_tests.rs"]
mod tests;
