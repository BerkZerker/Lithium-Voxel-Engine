//! Per-level chunk distance fields (ARCHITECTURE §5, "Chebyshev jumps").
//!
//! For every chunk cell of a level window, the Chebyshev distance in
//! chunks to the nearest cell whose chunk is not `EMPTY` (an `UNLOADED`
//! chunk counts as occupied: the tracer may fall back to a coarser level
//! there). An empty cell at distance `k >= 2` is the centre of a cube of
//! `(2k - 1)^3` cells that are all empty inside the window, so the chunk
//! walk can jump to where it leaves that cube. Distances are measured over
//! window coordinates, never across the toroidal wrap: a cube never
//! reaches past the window's edge into the slots of the opposite side.
//! Cells outside the level's traced box (level 0's simulation margin,
//! [`Level::trace_margin`]) count as empty and hold 0: the tracers never
//! read them, and the field inside the box is the one a window of the box
//! alone has.
//!
//! The GPU mirror computes the field whenever it uploads a level table and
//! stores it in the table's `EMPTY` entries (`gpu_world/upload.rs`), after
//! a window step or an emptied slot first as a lower bound that a later
//! frame refines (`bound.rs`); the CPU tracer reads a [`ChunkDistances`]
//! built from the world.

use glam::{IVec3, UVec3};

use crate::level::Level;
use crate::refs::ChunkRef;
use crate::world::World;

mod bound;

/// The largest distance stored; a window without any occupied cell gets
/// it everywhere (its jump cube covers the whole window).
pub const MAX_CHUNK_DISTANCE: u8 = 255;

/// The distance field of one level window, indexed by window-relative
/// cell `x + y * dims.x + z * dims.x * dims.y` (not by toroidal slot).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LevelDistances {
    /// Window origin (chunk coords of its min corner) the field was built
    /// for.
    pub origin: IVec3,
    /// Window size in chunks.
    pub dims: UVec3,
    /// Distance per window cell: 0 for an occupied cell. A lower bound
    /// of the exact distance until [`LevelDistances::refine`] after a
    /// [`LevelDistances::shift`] or [`LevelDistances::update_slots`].
    pub dist: Vec<u8>,
    /// The occupancy the field was built from: one bit row along x per
    /// window (y, z), bit x set iff the cell is not `EMPTY`. Always exact.
    rows: Vec<u128>,
    /// Whether `dist` is the exact field of `rows`.
    exact: bool,
    /// The level's [`Level::trace_margin`] the field was built for.
    margin: u32,
}

impl LevelDistances {
    /// The distance at absolute chunk coordinate `c` (inside the window).
    #[inline]
    pub fn at(&self, c: IVec3) -> u8 {
        let r = (c - self.origin).as_uvec3();
        self.dist[(r.x + r.y * self.dims.x + r.z * self.dims.x * self.dims.y) as usize]
    }

    /// Rebuild for `level`'s current table, reusing the allocations.
    pub fn rebuild(&mut self, level: &Level) {
        self.update(level, &mut Scratch::default());
    }

    /// Bring the field up to date with `level`'s table, exact; returns
    /// whether it changed. One pass over the table, plus the dilations
    /// only when the window moved or its set of `EMPTY` cells changed (an
    /// `UNLOADED` chunk streaming in as a pool or uniform chunk changes
    /// neither, which is what most table uploads are).
    pub fn update(&mut self, level: &Level, scratch: &mut Scratch) -> bool {
        level_occupancy_rows(level, &mut scratch.rows);
        if self.origin == level.origin
            && self.dims == level.dims
            && self.rows == scratch.rows
            && !self.dist.is_empty()
            && self.exact
            && self.margin == level.trace_margin
        {
            return false;
        }
        self.origin = level.origin;
        self.dims = level.dims;
        self.margin = level.trace_margin;
        std::mem::swap(&mut self.rows, &mut scratch.rows);
        self.build(scratch);
        true
    }

    /// The exact field of `rows`, with 0 outside the traced box (nothing
    /// reads it there, and a lower bound gives 0 there too).
    fn build(&mut self, scratch: &mut Scratch) {
        field_from_rows(self.dims, &self.rows, scratch, &mut self.dist);
        let m = self.margin as usize;
        if m > 0 {
            let (dx, dy) = (self.dims.x as usize, self.dims.y as usize);
            let dz = self.dims.z as usize;
            for (z, layer) in self.dist.chunks_mut(dx * dy).enumerate() {
                if z < m || z + m >= dz {
                    layer.fill(0);
                } else {
                    for row in layer.chunks_mut(dx) {
                        let mid = m.min(dx);
                        row[..mid].fill(0);
                        row[dx.saturating_sub(m)..].fill(0);
                    }
                }
            }
        }
        self.exact = true;
    }

    /// Bring the field up to date after the table slots whose bits are
    /// set in `dirty` (one bit per slot) changed; returns whether `dist`
    /// changed. Falls back to [`LevelDistances::update`] when the window
    /// moved since the last update. Only the occupancy rows holding a
    /// dirty slot are read again. The dilations run only when a cell
    /// became occupied; when cells only became `EMPTY`, the distances
    /// stay as they were, a lower bound, until
    /// [`LevelDistances::refine`].
    pub fn update_slots(&mut self, level: &Level, dirty: &[u64], scratch: &mut Scratch) -> bool {
        if self.origin != level.origin || self.dims != level.dims || self.dist.is_empty() {
            return self.update(level, scratch);
        }
        let d = level.dims.as_ivec3();
        let (dx, dy) = (d.x as usize, d.y as usize);
        let o = level.origin.rem_euclid(d);
        let mut changed = false;
        let mut added = false;
        let mut last_row = usize::MAX;
        for (w, &bits) in dirty.iter().enumerate() {
            let mut bits = bits;
            while bits != 0 {
                let slot = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let t = slot / dx;
                if t == last_row || slot >= level.table.len() {
                    continue;
                }
                last_row = t;
                let (sy, sz) = ((t % dy) as i32, (t / dy) as i32);
                let rz = (sz - o.z).rem_euclid(d.z);
                let i = ((sy - o.y).rem_euclid(d.y) + rz * d.y) as usize;
                let m = level.trace_margin as i32;
                let row = if rz >= m && rz < d.z - m {
                    table_row_bits(level, t * dx, o.x as u32)
                } else {
                    0
                };
                if self.rows[i] != row {
                    added |= row & !self.rows[i] != 0;
                    self.rows[i] = row;
                    changed = true;
                }
            }
        }
        if added {
            self.build(scratch);
        } else if changed {
            self.exact = false;
        }
        added
    }

    /// The highest window row (y, window-relative) holding a cell that is
    /// not `EMPTY`, if any, from the occupancy the field was built from.
    pub fn top_occupied_row(&self) -> Option<u32> {
        let dy = self.dims.y as usize;
        (0..dy)
            .rev()
            .find(|&y| self.rows.iter().skip(y).step_by(dy).any(|&r| r != 0))
            .map(|y| y as u32)
    }
}

/// Chunk distance fields of every level of a world, for the CPU tracer's
/// jumps ([`crate::raycast::TraceSkips::jumps`]). A field describes the
/// tables it was built from: rebuild it ([`ChunkDistances::rebuild`])
/// after the world's tables change. A level whose window moved since is
/// traced without jumps; any other stale content gives wrong traces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChunkDistances {
    /// One field per level, finest first.
    pub levels: Vec<LevelDistances>,
}

impl ChunkDistances {
    /// Fields for every level of `world`.
    pub fn build(world: &World) -> Self {
        let mut d = Self::default();
        d.rebuild(world);
        d
    }

    /// Rebuild every level's field from `world`'s current tables.
    pub fn rebuild(&mut self, world: &World) {
        self.levels
            .resize_with(world.levels.len(), Default::default);
        for (f, l) in self.levels.iter_mut().zip(&world.levels) {
            f.rebuild(l);
        }
    }

    /// The field of level `li` if it was built for the level's current
    /// window.
    #[inline]
    pub fn level(&self, li: usize, level: &Level) -> Option<&LevelDistances> {
        self.levels
            .get(li)
            .filter(|f| f.origin == level.origin && f.dims == level.dims)
    }
}

/// Reusable bit rows for the distance computation.
#[derive(Debug, Default)]
pub struct Scratch {
    rows: Vec<u128>,
    cur: Vec<u128>,
    xy: Vec<u128>,
    next: Vec<u128>,
    /// Rows not yet fully covered by the dilations.
    active: Vec<u32>,
    /// The field a shift builds next to the old one.
    dist: Vec<u8>,
    /// A shift's per-axis gaps, band occupancy and band fields
    /// (`bound.rs`).
    gaps: [Vec<u8>; 3],
    band: Vec<u128>,
    band_dist: [Vec<u8>; 3],
}

/// Write `level`'s distance field into `out` (window-relative order, see
/// [`LevelDistances`]).
pub fn chunk_distance_field(level: &Level, scratch: &mut Scratch, out: &mut Vec<u8>) {
    let mut rows = std::mem::take(&mut scratch.rows);
    level_occupancy_rows(level, &mut rows);
    field_from_rows(level.dims, &rows, scratch, out);
    scratch.rows = rows;
}

/// [`occupancy_rows`] of `level`'s table, read in table order: each table
/// row (contiguous slots along x) is one bit row, rotated from slot order
/// into window order.
fn level_occupancy_rows(level: &Level, rows: &mut Vec<u128>) {
    let d = level.dims.as_ivec3();
    assert!(d.x <= 128, "window rows are 128-bit");
    let (dx, dy) = (d.x as usize, d.y as usize);
    let o = level.origin.rem_euclid(d);
    let m = level.trace_margin as i32;
    rows.clear();
    for z in 0..d.z {
        let sz = ((o.z + z) % d.z) as usize;
        let traced = z >= m && z < d.z - m;
        for y in 0..d.y {
            let sy = ((o.y + y) % d.y) as usize;
            rows.push(if traced {
                table_row_bits(level, (sy + sz * dy) * dx, o.x as u32)
            } else {
                0
            });
        }
    }
}

/// The occupancy bit row (window order) of the table row starting at slot
/// `start`, for a window whose origin is `shift` along x modulo the width.
#[inline]
fn table_row_bits(level: &Level, start: usize, shift: u32) -> u128 {
    let dx = level.dims.x as usize;
    let full: u128 = if dx == 128 { !0 } else { (1u128 << dx) - 1 };
    let slot_bits = level.table[start..start + dx]
        .iter()
        .enumerate()
        .fold(0u128, |a, (x, r)| {
            a | (u128::from(*r != ChunkRef::EMPTY) << x)
        });
    // Window cell x is slot (o.x + x) mod dx: rotate right by o.x.
    let bits = if shift == 0 {
        slot_bits
    } else {
        ((slot_bits >> shift) | (slot_bits << (dx as u32 - shift))) & full
    };
    // Only the traced box's cells (see the module docs).
    let m = level.trace_margin;
    if m == 0 {
        bits
    } else {
        bits & ((full >> (2 * m)) << m)
    }
}

/// The distance field of a `dims` window whose cell `r` (window-relative)
/// is occupied iff `occupied(r)`.
pub fn distance_field_of(
    dims: UVec3,
    scratch: &mut Scratch,
    out: &mut Vec<u8>,
    occupied: impl Fn(IVec3) -> bool,
) {
    let mut rows = std::mem::take(&mut scratch.rows);
    occupancy_rows(dims, &mut rows, occupied);
    field_from_rows(dims, &rows, scratch, out);
    scratch.rows = rows;
}

/// Bit rows of the occupied cells of a `dims` window: row `y + z * dims.y`
/// has bit `x` set iff `occupied((x, y, z))`.
fn occupancy_rows(dims: UVec3, rows: &mut Vec<u128>, occupied: impl Fn(IVec3) -> bool) {
    assert!(
        dims.x <= 128,
        "window rows are 128-bit (MAX_WINDOW_DIM_SUM keeps them narrower)"
    );
    rows.clear();
    for z in 0..dims.z as i32 {
        for y in 0..dims.y as i32 {
            let mut row = 0u128;
            for x in 0..dims.x as i32 {
                if occupied(IVec3::new(x, y, z)) {
                    row |= 1 << x;
                }
            }
            rows.push(row);
        }
    }
}

/// The exact Chebyshev distance field of the occupancy `rows` by repeated
/// 3x3x3 dilation: the cells first covered by the k-th dilation are at
/// distance k. Each dilation is separable (x shifts, then the y and z
/// neighbour rows) and visits only the rows not yet fully covered (a full
/// row dilates to itself and lends its neighbours all its bits), about
/// 1200 row operations for a 32x12x32 window; a field takes about 25 us
/// (`field_timing`).
fn field_from_rows(dims: UVec3, rows: &[u128], scratch: &mut Scratch, out: &mut Vec<u8>) {
    let (dx, dy) = (dims.x as usize, dims.y as usize);
    let n_rows = rows.len();
    out.clear();
    out.resize(dx * n_rows, MAX_CHUNK_DISTANCE);
    let full: u128 = if dx == 128 { !0 } else { (1u128 << dx) - 1 };
    let mut covered = 0usize;
    for (i, &row) in rows.iter().enumerate() {
        let mut bits = row;
        while bits != 0 {
            out[bits.trailing_zeros() as usize + i * dx] = 0;
            bits &= bits - 1;
            covered += 1;
        }
    }
    if covered == 0 {
        return;
    }
    let Scratch {
        cur,
        xy,
        next,
        active,
        ..
    } = scratch;
    cur.clear();
    cur.extend_from_slice(rows);
    xy.resize(n_rows, 0);
    next.resize(n_rows, 0);
    active.clear();
    active.extend((0..n_rows as u32).filter(|&i| rows[i as usize] != full));
    // A full row's dilation along y and x is full too.
    let dilated = |xy: &[u128], cur: &[u128], j: usize| if cur[j] == full { full } else { xy[j] };
    let mut k = 0u8;
    while covered < out.len() && k < MAX_CHUNK_DISTANCE {
        k += 1;
        // Dilate along y and x into `xy`, then along z into `next`.
        for &i in active.iter() {
            let i = i as usize;
            let y = i % dy;
            let mut r = cur[i];
            if y > 0 {
                r |= cur[i - 1];
            }
            if y + 1 < dy {
                r |= cur[i + 1];
            }
            xy[i] = (r | (r << 1) | (r >> 1)) & full;
        }
        for &i in active.iter() {
            let i = i as usize;
            let mut r = xy[i];
            if i >= dy {
                r |= dilated(xy, cur, i - dy);
            }
            if i + dy < n_rows {
                r |= dilated(xy, cur, i + dy);
            }
            next[i] = r;
            // Cells first covered now are at distance k.
            let mut fresh = r & !cur[i];
            while fresh != 0 {
                out[fresh.trailing_zeros() as usize + i * dx] = k;
                fresh &= fresh - 1;
                covered += 1;
            }
        }
        for &i in active.iter() {
            cur[i as usize] = next[i as usize];
        }
        active.retain(|&i| cur[i as usize] != full);
    }
}

/// The toroidal table slot of every window-relative cell of a level,
/// without a division per cell: the wrapped coordinate of each window row,
/// column and layer is computed once.
#[derive(Debug, Clone)]
pub struct WindowSlots {
    x: Vec<usize>,
    y: Vec<usize>,
    z: Vec<usize>,
}

impl WindowSlots {
    /// The slot maps of `level`'s current window.
    pub fn new(level: &Level) -> Self {
        let d = level.dims.as_ivec3();
        let axis = |o: i32, n: i32, stride: i32| {
            (0..n)
                .map(|i| ((o + i).rem_euclid(n) * stride) as usize)
                .collect()
        };
        Self {
            x: axis(level.origin.x, d.x, 1),
            y: axis(level.origin.y, d.y, d.x),
            z: axis(level.origin.z, d.z, d.x * d.y),
        }
    }

    /// The window size these maps were built for.
    pub fn dims(&self) -> UVec3 {
        UVec3::new(
            self.x.len() as u32,
            self.y.len() as u32,
            self.z.len() as u32,
        )
    }

    /// The slot of window-relative cell `r` (each component in
    /// `0..dims`); equal to `level.slot_of(level.origin + r)`.
    #[inline]
    pub fn slot(&self, r: IVec3) -> usize {
        self.x[r.x as usize] + self.y[r.y as usize] + self.z[r.z as usize]
    }

    /// Call `f(window_index, slot)` for every window cell, in window order
    /// (`x + y * dims.x + z * dims.x * dims.y`).
    pub fn for_each(&self, mut f: impl FnMut(usize, usize)) {
        let mut i = 0;
        for &sz in &self.z {
            for &sy in &self.y {
                for &sx in &self.x {
                    f(i, sx + sy + sz);
                    i += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Rng;

    fn brute(dims: UVec3, occ: &[bool]) -> Vec<u8> {
        let idx = |p: IVec3| (p.x + p.y * dims.x as i32 + p.z * (dims.x * dims.y) as i32) as usize;
        let cells: Vec<IVec3> = (0..dims.z as i32)
            .flat_map(|z| {
                (0..dims.y as i32)
                    .flat_map(move |y| (0..dims.x as i32).map(move |x| IVec3::new(x, y, z)))
            })
            .collect();
        let occupied: Vec<IVec3> = cells.iter().copied().filter(|&c| occ[idx(c)]).collect();
        cells
            .iter()
            .map(|&c| {
                occupied
                    .iter()
                    .map(|&o| (c - o).abs().max_element())
                    .min()
                    .map_or(MAX_CHUNK_DISTANCE, |d| {
                        d.min(MAX_CHUNK_DISTANCE as i32) as u8
                    })
            })
            .collect()
    }

    #[test]
    fn distance_field_matches_brute_force() {
        let mut rng = Rng(0xD157);
        let mut scratch = Scratch::default();
        let mut out = Vec::new();
        for n in 0..300 {
            let dims = UVec3::new(1 + rng.below(20), 1 + rng.below(8), 1 + rng.below(20));
            let len = (dims.x * dims.y * dims.z) as usize;
            // From empty windows to dense ones, plus surface-like layers.
            let density = [0.0, 0.002, 0.02, 0.2, 0.7][n % 5];
            let occ: Vec<bool> = (0..len)
                .map(|i| {
                    let y = (i as u32 / dims.x) % dims.y;
                    (n % 7 == 3 && y == 0) || rng.f32() < density
                })
                .collect();
            distance_field_of(dims, &mut scratch, &mut out, |p| {
                occ[(p.x + p.y * dims.x as i32 + p.z * (dims.x * dims.y) as i32) as usize]
            });
            assert_eq!(out, brute(dims, &occ), "dims {dims}, case {n}");
        }
        // The widest row the field supports.
        let dims = UVec3::new(128, 1, 2);
        distance_field_of(dims, &mut scratch, &mut out, |p| p == IVec3::new(127, 0, 1));
        assert_eq!(out[0], 127);
        assert_eq!(out[127 + 128], 0);
    }

    #[test]
    fn window_slots_match_slot_of() {
        let l = Level::new(0, UVec3::new(5, 3, 4), 60.0, IVec3::new(-17, 8, 3));
        let s = WindowSlots::new(&l);
        let mut n = 0;
        s.for_each(|i, slot| {
            let d = l.dims.as_ivec3();
            let r = IVec3::new(
                i as i32 % d.x,
                (i as i32 / d.x) % d.y,
                i as i32 / (d.x * d.y),
            );
            assert_eq!(slot, l.slot_of(l.origin + r));
            assert_eq!(slot, s.slot(r));
            n += 1;
        });
        assert_eq!(n, l.table.len());
    }

    #[test]
    fn level_rows_match_the_generic_rows() {
        let mut rng = Rng(0x0CC5);
        for _ in 0..200 {
            let dims = UVec3::new(1 + rng.below(40), 1 + rng.below(6), 1 + rng.below(9));
            let origin = IVec3::new(
                rng.below(200) as i32 - 100,
                rng.below(200) as i32 - 100,
                rng.below(200) as i32 - 100,
            );
            let mut l = Level::new(0, dims, 60.0, IVec3::ZERO);
            l.origin = origin;
            for r in l.table.iter_mut() {
                *r = if rng.below(3) == 0 {
                    ChunkRef::EMPTY
                } else {
                    ChunkRef::UNLOADED
                };
            }
            let (mut a, mut b) = (Vec::new(), Vec::new());
            level_occupancy_rows(&l, &mut a);
            occupancy_rows(dims, &mut b, |r| {
                l.table[l.slot_of(origin + r)] != ChunkRef::EMPTY
            });
            assert_eq!(a, b, "dims {dims} origin {origin}");
        }
    }

    #[test]
    fn slot_updates_match_a_full_update() {
        let mut rng = Rng(0x51075);
        let mut scratch = Scratch::default();
        for case in 0..60 {
            let dims = UVec3::new(1 + rng.below(33), 1 + rng.below(9), 1 + rng.below(12));
            let centre = IVec3::new(
                rng.below(100) as i32 - 50,
                rng.below(100) as i32 - 50,
                rng.below(100) as i32 - 50,
            );
            let mut l = Level::new(0, dims, 60.0, centre);
            for r in l.table.iter_mut() {
                *r = if rng.below(4) == 0 {
                    ChunkRef::UNLOADED
                } else {
                    ChunkRef::EMPTY
                };
            }
            let mut inc = LevelDistances::default();
            inc.update(&l, &mut scratch);
            for _ in 0..8 {
                let mut dirty = vec![0u64; l.table.len().div_ceil(64)];
                for _ in 0..1 + rng.below(6) {
                    let slot = rng.below(l.table.len() as u32) as usize;
                    l.table[slot] = match rng.below(3) {
                        0 => ChunkRef::EMPTY,
                        1 => ChunkRef::UNLOADED,
                        _ => ChunkRef::uniform(3),
                    };
                    dirty[slot / 64] |= 1 << (slot % 64);
                }
                // A dirty slot whose reference did not change is harmless.
                let extra = rng.below(l.table.len() as u32) as usize;
                dirty[extra / 64] |= 1 << (extra % 64);
                inc.update_slots(&l, &dirty, &mut scratch);
                inc.refine(&mut scratch);
                let mut full = LevelDistances::default();
                full.rebuild(&l);
                assert_eq!(inc, full, "case {case} dims {dims}");
                let top = (0..dims.y).rev().find(|&y| {
                    l.window_coords()
                        .any(|c| c.y - l.origin.y == y as i32 && l.chunk_ref(c) != ChunkRef::EMPTY)
                });
                assert_eq!(inc.top_occupied_row(), top);
            }
        }
    }

    #[test]
    fn level_field_reads_the_toroidal_table() {
        let mut l = Level::new(0, UVec3::new(6, 3, 5), 60.0, IVec3::new(17, -4, 9));
        l.table.fill(ChunkRef::EMPTY);
        let occupied = l.origin + IVec3::new(5, 1, 0);
        let slot = l.slot_of(occupied);
        l.table[slot] = ChunkRef::UNLOADED;
        let mut f = LevelDistances::default();
        f.rebuild(&l);
        assert_eq!(f.at(occupied), 0);
        // No wrap: the far side of the window is 5 cells away, not 1.
        assert_eq!(f.at(l.origin + IVec3::new(0, 1, 0)), 5);
        assert_eq!(f.at(l.origin + IVec3::new(3, 0, 4)), 4);
    }
}

#[cfg(test)]
mod timing {
    use super::*;

    /// `cargo test --release -p lithium-core field_timing -- --ignored --nocapture`
    #[test]
    #[ignore = "timing only"]
    fn field_timing() {
        // The default 31-chunk cube with the camera's terrain in its middle.
        let mut l = Level::new(0, UVec3::splat(31), 60.0, IVec3::new(-16, -6, -16));
        let coords: Vec<IVec3> = l.window_coords().collect();
        for c in coords {
            let slot = l.slot_of(c);
            // A terrain surface around rows 14-16, air above.
            let h = 14 + ((c.x * 7 + c.z * 3).rem_euclid(3));
            l.table[slot] = if c.y - l.origin.y <= h {
                ChunkRef::UNLOADED
            } else {
                ChunkRef::EMPTY
            };
        }
        let mut scratch = Scratch::default();
        let mut out = Vec::new();
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            chunk_distance_field(&l, &mut scratch, &mut out);
        }
        eprintln!("field: {:.1} us", t.elapsed().as_secs_f64() * 1e3);
        let mut f = LevelDistances::default();
        f.update(&l, &mut scratch);
        let t = std::time::Instant::now();
        for _ in 0..1000 {
            assert!(!f.update(&l, &mut scratch));
        }
        eprintln!(
            "unchanged update: {:.1} us",
            t.elapsed().as_secs_f64() * 1e3
        );
        let t = std::time::Instant::now();
        let mut acc = 0usize;
        for _ in 0..1000 {
            WindowSlots::new(&l).for_each(|i, s| acc += i ^ s);
        }
        eprintln!("slots: {:.1} us ({acc})", t.elapsed().as_secs_f64() * 1e3);
        // Level 0's window with its margin, a step along z and back.
        let level = |z: i32| {
            let mut l = Level::new(0, UVec3::new(51, 31, 51), 60.0, IVec3::new(-16, -6, z));
            l.trace_margin = 2;
            let coords: Vec<IVec3> = l.window_coords().collect();
            for c in coords {
                let slot = l.slot_of(c);
                let h = 8 + ((c.x * 7 + c.z * 3).rem_euclid(3));
                l.table[slot] = if c.y <= h {
                    ChunkRef::UNLOADED
                } else {
                    ChunkRef::EMPTY
                };
            }
            l
        };
        let steps = [level(-16), level(-17)];
        let mut f = LevelDistances::default();
        f.update(&steps[0], &mut scratch);
        for (name, shift) in [("update", false), ("shift", true)] {
            let t = std::time::Instant::now();
            for i in 1..=1000 {
                let l = &steps[i % 2];
                if shift {
                    f.shift(l, &mut scratch);
                } else {
                    f.update(l, &mut scratch);
                }
            }
            eprintln!(
                "{name} 51x31x51 step: {:.1} us",
                t.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}
