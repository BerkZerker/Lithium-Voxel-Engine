//! The level tables as the GPU gets them: whole while chunks are masked,
//! otherwise patched where slots changed or, after a window move, where the
//! window step changed an entry. A patch or a step leaves the distances a
//! lower bound where it only emptied cells, and one level a frame is
//! refined to the exact field.

use glam::IVec3;
use lithium_core::raycast::distance::WindowSlots;
use lithium_core::{ChunkRef, Level, World};

use super::super::{UploadStats, gpu_table_entry};
use super::{UploadSink, UploadState, is_pending};

/// Whether window cell `i` (window order) of `level` is in its traced box
/// (level 0's simulation margin is loaded for the simulation only; the GPU
/// table holds `UNLOADED` there, so nothing on the GPU reads, sways or
/// builds structures for those chunks).
#[inline]
fn traced(level: &Level, i: usize) -> bool {
    let m = level.trace_margin as usize;
    if m == 0 {
        return true;
    }
    let (dx, dy, dz) = (
        level.dims.x as usize,
        level.dims.y as usize,
        level.dims.z as usize,
    );
    let (x, z) = (i % dx, i / (dx * dy));
    (m..dx - m).contains(&x) && (m..dz - m).contains(&z)
}

impl UploadState {
    /// Write the level tables that changed, and while chunks are pending,
    /// every table that references one, with those references masked as
    /// `UNLOADED`; a table masked earlier is rewritten once its chunks are
    /// uploaded. Returns the bytes written.
    pub(super) fn upload_tables(
        &mut self,
        sink: &mut impl UploadSink,
        world: &World,
        stats: &mut UploadStats,
    ) -> u64 {
        let deferred = !self.pending_chunks.is_empty();
        self.pending_bits.clear();
        if let Some(&last) = self.pending_chunks.last() {
            self.pending_bits.resize(last as usize / 64 + 1, 0);
            for &c in &self.pending_chunks {
                self.pending_bits[c as usize / 64] |= 1 << (c % 64);
            }
        }
        let mut bytes = 0;
        let mut stepped = false;
        for (li, level) in world.levels.iter().enumerate() {
            let masked = deferred && self.references_pending(&level.table);
            if !(self.pending_levels[li] || masked || self.masked_levels[li]) {
                continue;
            }
            stepped |= !matches!(&self.window_slots[li], Some((o, _)) if *o == level.origin);
            if let Some(range) = self.build_gpu_table(li, level) {
                let data = &self.gpu_tables[li][range.clone()];
                sink.table(self.table_offsets[li] + range.start as u32, data);
                bytes += size_of_val(data) as u64;
                stats.writes += 1;
                self.table_writes.push((li, range));
            }
            stats.tables += 1;
            self.table_origins[li] = level.origin;
            // Masked entries were pool chunks and stay non-`EMPTY`, so the
            // top row of the CPU table is the top row of what was written.
            self.table_tops[li] = self.table_top(li, level);
            self.pending_levels[li] = false;
            self.masked_levels[li] = masked;
        }
        // Not on a window step's frame, which pays for the step.
        if !stepped && let Some((li, range)) = self.refine_gpu_table(world) {
            let data = &self.gpu_tables[li][range.clone()];
            sink.table(self.table_offsets[li] + range.start as u32, data);
            bytes += size_of_val(data) as u64;
            stats.writes += 1;
        }
        bytes
    }

    /// Make the distances of the next level (round-robin) whose field is a
    /// lower bound exact, and set the entries whose distance changed;
    /// returns the level and the slot range that changed, if any. A masked
    /// level is skipped: its next build is whole. Only `EMPTY` entries
    /// change, so the sway's tables (which drop the distance) stay as
    /// they are.
    fn refine_gpu_table(&mut self, world: &World) -> Option<(usize, std::ops::Range<usize>)> {
        let n = world.levels.len();
        let li = (0..n).map(|k| (self.refine_next + k) % n).find(|&li| {
            let f = &self.distances[li];
            !f.is_exact()
                && !self.masked_levels[li]
                && f.origin == world.levels[li].origin
                && matches!(&self.window_slots[li], Some((o, _)) if *o == f.origin)
        })?;
        self.refine_next = (li + 1) % n;
        let level = &world.levels[li];
        let field = &mut self.distances[li];
        let prev = &mut self.prev_dist;
        prev.clear();
        prev.extend_from_slice(&field.dist);
        field.refine(&mut self.distance_scratch);
        let (_, slots) = self.window_slots[li]
            .as_ref()
            .expect("a refined level's table was built");
        let out = &mut self.gpu_tables[li];
        let census = &mut self.census;
        let (mut lo, mut hi) = (usize::MAX, 0);
        let d = level.dims;
        changed_cells(prev, &field.dist, |i| {
            if !traced(level, i) {
                return;
            }
            let r = IVec3::new(
                (i as u32 % d.x) as i32,
                (i as u32 / d.x % d.y) as i32,
                (i as u32 / (d.x * d.y)) as i32,
            );
            let slot = slots.slot(r);
            let e = gpu_table_entry(level.table[slot], field.dist[i]);
            let old = std::mem::replace(&mut out[slot], e);
            if old != e {
                census.table_entry(li, old, e);
                (lo, hi) = (lo.min(slot), hi.max(slot));
            }
        });
        (lo <= hi).then(|| (li, lo..hi + 1))
    }

    /// Whether `table` references a chunk whose upload is pending
    /// (`pending_bits` must be current).
    fn references_pending(&self, table: &[ChunkRef]) -> bool {
        !self.pending_chunks.is_empty()
            && table
                .iter()
                .any(|r| r.index().is_some_and(|i| is_pending(&self.pending_bits, i)))
    }

    /// Bring level `li`'s GPU table (`gpu_tables[li]`) up to date with
    /// `level`, as the GPU gets it: references to pending chunks replaced
    /// by `UNLOADED`, and `EMPTY` entries carrying their chunk distance
    /// ([`gpu_table_entry`]). Returns the slot range that changed (to
    /// write), if any.
    ///
    /// The whole table is built when chunks are pending or were masked in
    /// the last build, the window's size changed, or the level is marked
    /// whole (first build, a new palette); a moved window is shifted
    /// ([`UploadState::shift_gpu_table`]); otherwise only the changed slots
    /// and, if a cell became occupied, the distances. All give the same
    /// entries, except that after a shift or a patch that only emptied
    /// cells an `EMPTY` entry's distance may be below the exact one until
    /// [`UploadState::refine_gpu_table`].
    pub(super) fn build_gpu_table(
        &mut self,
        li: usize,
        level: &Level,
    ) -> Option<std::ops::Range<usize>> {
        let (moved, from) = match &self.window_slots[li] {
            Some((o, s)) if s.dims() == level.dims => (*o != level.origin, Some(*o)),
            _ => (true, None),
        };
        let patch = !self.full_tables[li]
            && self.pending_chunks.is_empty()
            && !self.masked_levels[li]
            && self.gpu_tables[li].len() == level.table.len()
            && from.is_some_and(|o| self.distances[li].origin == o);
        let range = if patch && moved {
            self.shift_gpu_table(li, level, from.expect("checked above"))
        } else if patch {
            self.patch_gpu_table(li, level)
        } else {
            self.rebuild_gpu_table(li, level);
            Some(0..level.table.len())
        };
        self.slot_dirty[li].fill(0);
        self.full_tables[li] = false;
        range
    }

    /// Build level `li`'s whole GPU table. The distance field is computed
    /// over the CPU table, which has the same `EMPTY` cells as the masked
    /// one (masked entries are pool chunks, and `UNLOADED` counts as
    /// occupied too).
    fn rebuild_gpu_table(&mut self, li: usize, level: &Level) {
        self.distances[li].update(level, &mut self.distance_scratch);
        if !matches!(&self.window_slots[li],
            Some((o, s)) if *o == level.origin && s.dims() == level.dims)
        {
            self.window_slots[li] = Some((level.origin, WindowSlots::new(level)));
        }
        let (_, slots) = self.window_slots[li]
            .as_ref()
            .expect("window slots are built above");
        let out = &mut self.gpu_tables[li];
        out.clear();
        out.resize(level.table.len(), ChunkRef::UNLOADED.0);
        let pending = (!self.pending_chunks.is_empty()).then_some(&self.pending_bits);
        let dist = &self.distances[li].dist;
        slots.for_each(|i, slot| {
            let r = level.table[slot];
            out[slot] = if !traced(level, i)
                || pending.is_some_and(|p| r.index().is_some_and(|c| is_pending(p, c)))
            {
                ChunkRef::UNLOADED.0
            } else {
                gpu_table_entry(r, dist[i])
            };
        });
        self.census.table_entries(li, &self.gpu_tables[li]);
        self.sway.table(li, level, slots, &self.gpu_tables[li]);
    }

    /// Update level `li`'s GPU table for the slots changed since its last
    /// build (same window, nothing masked); returns the slot range that
    /// changed.
    fn patch_gpu_table(&mut self, li: usize, level: &Level) -> Option<std::ops::Range<usize>> {
        let dirty = &self.slot_dirty[li];
        let field = &mut self.distances[li];
        let prev = &mut self.prev_dist;
        prev.clear();
        prev.extend_from_slice(&field.dist);
        let refield = field.update_slots(level, dirty, &mut self.distance_scratch);
        let (_, slots) = self.window_slots[li]
            .as_ref()
            .expect("an unmoved window has its slot maps");
        let out = &mut self.gpu_tables[li];
        let census = &mut self.census;
        let changes = &mut self.cell_changes;
        changes.clear();
        let (mut lo, mut hi) = (usize::MAX, 0);
        let mut set = |i: usize, slot: usize| {
            let e = if traced(level, i) {
                gpu_table_entry(level.table[slot], field.dist[i])
            } else {
                ChunkRef::UNLOADED.0
            };
            let old = std::mem::replace(&mut out[slot], e);
            if old != e {
                census.table_entry(li, old, e);
                changes.push((i as u32, e));
                (lo, hi) = (lo.min(slot), hi.max(slot));
            }
        };
        let d = level.dims.as_ivec3();
        if refield {
            // An entry changes where its slot or its distance did.
            let (dx, dy) = (d.x as usize, d.y as usize);
            changed_cells(prev, &field.dist, |i| {
                let r = IVec3::new(
                    (i % dx) as i32,
                    (i / dx % dy) as i32,
                    (i / (dx * dy)) as i32,
                );
                set(i, slots.slot(r));
            });
        }
        let o = level.origin;
        for (w, &bits) in dirty.iter().enumerate() {
            let mut bits = bits;
            while bits != 0 {
                let slot = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if slot >= level.table.len() {
                    break;
                }
                let s = slot as i32;
                let c = IVec3::new(s % d.x, (s / d.x) % d.y, s / (d.x * d.y));
                let r = (c - o).rem_euclid(d);
                set((r.x + r.y * d.x + r.z * d.x * d.y) as usize, slot);
            }
        }
        if refield {
            // In window order, as a whole-table pass reports them.
            self.cell_changes.sort_unstable_by_key(|&(i, _)| i);
        }
        if !self.sway.cells(li, level, &self.cell_changes) {
            self.sway.table(li, level, slots, &self.gpu_tables[li]);
        }
        (lo <= hi).then(|| lo..hi + 1)
    }

    /// Update level `li`'s GPU table after its window moved from `from`
    /// (same dims, nothing masked); returns the slot range that changed.
    /// The distances are the shifted lower bound
    /// ([`lithium_core::raycast::distance::LevelDistances::shift`]), and
    /// otherwise the entries are exact: an entry is a function of its
    /// slot's chunk, its cell's distance and whether the cell is traced, so
    /// only the cells whose slot changed, whose distance differs from the
    /// one the old field had at the same chunk (or that the old window did
    /// not hold), and those in either window's untraced margin are set
    /// again; a kept chunk keeps its slot.
    fn shift_gpu_table(
        &mut self,
        li: usize,
        level: &Level,
        from: IVec3,
    ) -> Option<std::ops::Range<usize>> {
        let field = &mut self.distances[li];
        let prev = &mut self.prev_dist;
        prev.clear();
        prev.extend_from_slice(&field.dist);
        field.shift(level, &mut self.distance_scratch);
        self.window_slots[li] = Some((level.origin, WindowSlots::new(level)));
        let (_, slots) = self.window_slots[li]
            .as_ref()
            .expect("window slots are set above");
        let out = &mut self.gpu_tables[li];
        let census = &mut self.census;
        let (mut lo, mut hi) = (usize::MAX, 0);
        let mut set = |i: usize, slot: usize| {
            let e = if traced(level, i) {
                gpu_table_entry(level.table[slot], field.dist[i])
            } else {
                ChunkRef::UNLOADED.0
            };
            let old = std::mem::replace(&mut out[slot], e);
            if old != e {
                census.table_entry(li, old, e);
                (lo, hi) = (lo.min(slot), hi.max(slot));
            }
        };
        let d = level.dims.as_ivec3();
        let (dx, dy) = (d.x as usize, d.y as usize);
        let s = level.origin - from;
        // Rows (y, z) along x: the cells the old window did not hold, and
        // those whose distance changed, compared a row at a time.
        let (x0, x1) = ((-s.x).clamp(0, d.x), (d.x - s.x).clamp(0, d.x));
        for z in 0..d.z {
            for y in 0..d.y {
                let row = (y as usize + z as usize * dy) * dx;
                let (oy, oz) = (y + s.y, z + s.z);
                let kept = (0..d.y).contains(&oy) && (0..d.z).contains(&oz) && x0 < x1;
                let (k0, k1) = if kept { (x0, x1) } else { (d.x, d.x) };
                let cell = |x: i32| IVec3::new(x, y, z);
                for x in (0..k0).chain(k1..d.x) {
                    set(row + x as usize, slots.slot(cell(x)));
                }
                if !kept {
                    continue;
                }
                let orow = (oy as usize + oz as usize * dy) * dx;
                let new = &field.dist[row + k0 as usize..row + k1 as usize];
                let o0 = orow + (k0 + s.x) as usize;
                let old = &prev[o0..o0 + new.len()];
                if new != old {
                    for (j, _) in new.iter().zip(old).enumerate().filter(|(_, (a, b))| a != b) {
                        let x = k0 + j as i32;
                        set(row + x as usize, slots.slot(cell(x)));
                    }
                }
            }
        }
        // The cells traced in one window and not the other (level 0's
        // simulation ring moved with the window): a cell is untraced where
        // its x or its z is in the ring.
        let m = level.trace_margin as i32;
        if m > 0 {
            let ring = |v: i32, n: i32, sh: i32| {
                let at = |v: i32| v < m || v >= n - m;
                (at(v), at(v + sh))
            };
            let xs: Vec<(i32, bool, bool)> = (0..d.x)
                .map(|x| {
                    let (n, o) = ring(x, d.x, s.x);
                    (x, n, o)
                })
                .collect();
            for z in 0..d.z {
                let (zn, zo) = ring(z, d.z, s.z);
                if zn && zo {
                    continue;
                }
                for &(x, xn, xo) in &xs {
                    if (xn || zn) != (xo || zo) {
                        for y in 0..d.y {
                            let r = IVec3::new(x, y, z);
                            set((r.x + r.y * d.x + r.z * d.x * d.y) as usize, slots.slot(r));
                        }
                    }
                }
            }
        }
        // The slots whose chunk changed.
        let o = level.origin;
        for (w, &bits) in self.slot_dirty[li].iter().enumerate() {
            let mut bits = bits;
            while bits != 0 {
                let slot = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if slot >= level.table.len() {
                    break;
                }
                let sl = slot as i32;
                let c = IVec3::new(sl % d.x, (sl / d.x) % d.y, sl / (d.x * d.y));
                let r = (c - o).rem_euclid(d);
                set((r.x + r.y * d.x + r.z * d.x * d.y) as usize, slot);
            }
        }
        self.sway.table(li, level, slots, &self.gpu_tables[li]);
        (lo <= hi).then(|| lo..hi + 1)
    }

    /// One past the highest absolute chunk row of level `li`'s table with
    /// a non-`EMPTY` chunk (from the distance field's occupancy, which is
    /// current after a table build).
    pub(super) fn table_top(&self, li: usize, level: &Level) -> Option<i32> {
        self.distances[li]
            .top_occupied_row()
            .map(|y| level.origin.y + y as i32 + 1)
    }
}

/// Call `f` with every index where `a` and `b` differ, in order, comparing
/// 16 at a time.
fn changed_cells(a: &[u8], b: &[u8], mut f: impl FnMut(usize)) {
    for (k, (a, b)) in a.chunks(16).zip(b.chunks(16)).enumerate() {
        if a != b {
            for (j, _) in a.iter().zip(b).enumerate().filter(|(_, (a, b))| a != b) {
                f(k * 16 + j);
            }
        }
    }
}
