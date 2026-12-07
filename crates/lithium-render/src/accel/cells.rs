//! CPU bookkeeping of the ray-query acceleration structures: which level
//! table cell each instance was built for, which cells must be rebuilt, and
//! the size classes of the per-chunk structures.
//!
//! A cell is one slot of one level's toroidal table, numbered globally
//! (level `l`'s slots follow level `l - 1`'s). Its instance is rebuilt when
//! the table's reference or the chunk at the slot changes (streaming, a
//! window move, an edit), or when the pool chunk it was built from changed.
//! Cells are rebuilt in slot order, finest level first, within a per-frame
//! budget.

use glam::{IVec3, UVec3};
use lithium_core::{ChunkRef, ChunkRefKind, Level, World};

/// Primitive capacities of the per-chunk structures: a chunk's structure
/// is created with the smallest class that holds its bricks and reused for
/// any later chunk of that class, so streaming does not create and drop
/// structures every frame.
pub(super) const CLASSES: [u32; 7] = [8, 16, 32, 64, 128, 256, 512];

/// The smallest class holding `count` primitives (`count <= 512`).
pub(super) fn class_of(count: u32) -> usize {
    CLASSES
        .iter()
        .position(|&c| c >= count)
        .unwrap_or(CLASSES.len() - 1)
}

/// What a cell's instance points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CellAs {
    /// No instance (empty, or unloaded at the coarsest level, where
    /// unloaded reads as air).
    None,
    /// The level's one-box structure: a uniform or unloaded chunk.
    Box,
    /// A pool chunk's own structure: block `block` of size class `class`.
    Prims {
        /// Index into [`CLASSES`].
        class: u8,
        /// Block of that class.
        block: u32,
    },
}

/// One cell: what its instance was last built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cell {
    /// The table reference it was built for.
    pub built: ChunkRef,
    /// The absolute chunk coordinate it was built for.
    pub coord: IVec3,
    /// What the instance points at.
    pub what: CellAs,
}

/// The cells of one level.
#[derive(Debug)]
pub(super) struct LevelCells {
    /// Global number of slot 0.
    pub first: u32,
    /// Window origin of the last diff.
    pub origin: IVec3,
    /// One per table slot.
    pub cells: Vec<Cell>,
}

/// Not built for any pool chunk.
const NO_SLOT: u32 = u32::MAX;

/// Every level's cells and the rebuild queue.
#[derive(Debug)]
pub(super) struct Cells {
    /// Per level, finest first.
    pub levels: Vec<LevelCells>,
    /// Sorted, deduplicated global cells waiting for a rebuild.
    dirty: Vec<u32>,
    /// Per pool chunk index, the global cell built from it.
    chunk_cell: Vec<u32>,
    scratch: Vec<u32>,
}

/// Absolute coordinate of table slot `slot` of a window at `origin`.
pub(super) fn slot_coord(slot: usize, origin: IVec3, dims: UVec3) -> IVec3 {
    let d = dims.as_ivec3();
    let s = slot as i32;
    let w = IVec3::new(s % d.x, (s / d.x) % d.y, s / (d.x * d.y));
    origin + (w - origin.rem_euclid(d)).rem_euclid(d)
}

/// Whether a cell holding `r` needs an instance (`coarsest`: the level
/// has no coarser level to fall back to, so unloaded is air there).
pub(super) fn needs_instance(r: ChunkRef, coarsest: bool) -> bool {
    match r.kind() {
        ChunkRefKind::Empty => false,
        ChunkRefKind::Unloaded => !coarsest,
        ChunkRefKind::Uniform(_) | ChunkRefKind::Pool(_) => true,
    }
}

impl Cells {
    /// Cells for `world`'s levels, none built, every cell that needs an
    /// instance queued.
    pub(super) fn new(world: &World) -> Self {
        let mut first = 0u32;
        let levels = world
            .levels
            .iter()
            .map(|l| {
                let n = l.table.len();
                let lc = LevelCells {
                    first,
                    origin: l.origin,
                    cells: (0..n)
                        .map(|s| Cell {
                            built: ChunkRef::EMPTY,
                            coord: slot_coord(s, l.origin, l.dims),
                            what: CellAs::None,
                        })
                        .collect(),
                };
                first += n as u32;
                lc
            })
            .collect();
        let mut cells = Self {
            levels,
            dirty: Vec::new(),
            chunk_cell: vec![NO_SLOT; world.chunks.capacity() as usize],
            scratch: Vec::new(),
        };
        for (li, l) in world.levels.iter().enumerate() {
            cells.diff_level(li, l, li + 1 == world.levels.len());
        }
        cells
    }

    /// Total cells of all levels.
    pub(super) fn count(&self) -> u32 {
        self.levels
            .last()
            .map_or(0, |l| l.first + l.cells.len() as u32)
    }

    /// Cells waiting for a rebuild.
    pub(super) fn pending(&self) -> usize {
        self.dirty.len()
    }

    /// Queue every cell of level `li` whose table reference or chunk
    /// coordinate differs from what it was built for (`coarsest`: see
    /// [`needs_instance`]).
    pub(super) fn diff_level(&mut self, li: usize, level: &Level, coarsest: bool) {
        let lc = &mut self.levels[li];
        // While the window stays put, a cell built for another coordinate
        // is already queued (it was when the window moved), so only the
        // references need comparing.
        let moved = lc.origin != level.origin;
        lc.origin = level.origin;
        self.scratch.clear();
        for (slot, cell) in lc.cells.iter().enumerate() {
            let r = level.table[slot];
            // A simulation margin's chunks are never traced.
            let want = needs_instance(r, coarsest)
                && (level.trace_margin == 0
                    || level.in_trace_box(slot_coord(slot, level.origin, level.dims)));
            let had = cell.what != CellAs::None;
            if !want && !had {
                continue;
            }
            let coord_moved = moved && slot_coord(slot, level.origin, level.dims) != cell.coord;
            if !want || !had || r != cell.built || coord_moved {
                self.scratch.push(lc.first + slot as u32);
            }
        }
        let add = std::mem::take(&mut self.scratch);
        merge_sorted(&mut self.dirty, &add);
        self.scratch = add;
    }

    /// Queue the cells built from the pool chunks `chunks` (their contents
    /// changed).
    pub(super) fn mark_chunks(&mut self, chunks: &[u32]) {
        self.scratch.clear();
        self.scratch.extend(
            chunks
                .iter()
                .filter_map(|&c| self.chunk_cell.get(c as usize).copied())
                .filter(|&g| g != NO_SLOT),
        );
        self.scratch.sort_unstable();
        let add = std::mem::take(&mut self.scratch);
        merge_sorted(&mut self.dirty, &add);
        self.scratch = add;
    }

    /// Queue the sorted global cells `cells`.
    pub(super) fn mark_cells(&mut self, cells: &[u32]) {
        merge_sorted(&mut self.dirty, cells);
    }

    /// Move up to `max` queued cells into `out` (cleared first), lowest
    /// global number first: level 0 before the coarser levels.
    pub(super) fn take(&mut self, max: usize, out: &mut Vec<u32>) {
        out.clear();
        let n = max.min(self.dirty.len());
        out.extend(self.dirty.drain(..n));
    }

    /// `(level, slot)` of global cell `g`.
    pub(super) fn locate(&self, g: u32) -> (usize, usize) {
        let li = self
            .levels
            .iter()
            .rposition(|l| l.first <= g)
            .expect("global cell numbers start at level 0's slot 0");
        (li, (g - self.levels[li].first) as usize)
    }

    /// The cell `g`.
    pub(super) fn cell(&self, g: u32) -> Cell {
        let (li, slot) = self.locate(g);
        self.levels[li].cells[slot]
    }

    /// Record that cell `g` now holds `cell`, keeping the pool chunk map.
    pub(super) fn set(&mut self, g: u32, cell: Cell) {
        let (li, slot) = self.locate(g);
        let old = std::mem::replace(&mut self.levels[li].cells[slot], cell);
        if let ChunkRefKind::Pool(ci) = old.built.kind()
            && self.chunk_cell.get(ci as usize) == Some(&g)
        {
            self.chunk_cell[ci as usize] = NO_SLOT;
        }
        if let (ChunkRefKind::Pool(ci), CellAs::Prims { .. }) = (cell.built.kind(), cell.what)
            && let Some(e) = self.chunk_cell.get_mut(ci as usize)
        {
            *e = g;
        }
    }
}

/// Merge sorted `add` into sorted, deduplicated `into`.
fn merge_sorted(into: &mut Vec<u32>, add: &[u32]) {
    if add.is_empty() {
        return;
    }
    into.extend_from_slice(add);
    into.sort_unstable();
    into.dedup();
}

#[cfg(test)]
mod tests {
    use lithium_core::{WorldConfig, config::LevelConfig};

    use super::*;

    fn small_world() -> World {
        lithium_core::testutil::world(WorldConfig::from_levels(vec![
            LevelConfig {
                dims: UVec3::new(4, 3, 4),
                max_trace_distance: 30.0,
            },
            LevelConfig {
                dims: UVec3::new(4, 3, 4),
                max_trace_distance: f32::INFINITY,
            },
        ]))
    }

    #[test]
    fn slot_coords_invert_slot_of() {
        let l = Level::new(0, UVec3::new(5, 3, 4), 60.0, IVec3::new(-7, 2, 11));
        for c in l.window_coords() {
            assert_eq!(slot_coord(l.slot_of(c), l.origin, l.dims), c);
        }
    }

    #[test]
    fn diff_queues_changed_cells_and_chunk_marks_follow_the_built_cell() {
        let mut w = small_world();
        // A new world is all unloaded: level 0 needs box instances, the
        // coarsest level none.
        let mut cells = Cells::new(&w);
        assert_eq!(cells.pending(), 48);
        let mut batch = Vec::new();
        cells.take(1000, &mut batch);
        for &g in &batch {
            let (li, slot) = cells.locate(g);
            assert_eq!(li, 0);
            let c = Cell {
                built: w.levels[0].table[slot],
                coord: cells.levels[0].cells[slot].coord,
                what: CellAs::Box,
            };
            cells.set(g, c);
        }
        cells.diff_level(0, &w.levels[0], false);
        assert_eq!(cells.pending(), 0);
        // A pool chunk appears at one slot: only that cell is queued.
        let slot = 5;
        w.levels[0].table[slot] = ChunkRef::pool(3);
        cells.diff_level(0, &w.levels[0], false);
        cells.take(10, &mut batch);
        assert_eq!(batch, vec![slot as u32]);
        let coord = cells.levels[0].cells[slot].coord;
        cells.set(
            slot as u32,
            Cell {
                built: ChunkRef::pool(3),
                coord,
                what: CellAs::Prims { class: 2, block: 0 },
            },
        );
        cells.mark_chunks(&[3, 9]);
        cells.take(10, &mut batch);
        assert_eq!(batch, vec![slot as u32]);
        // Emptied: queued once more, then nothing.
        w.levels[0].table[slot] = ChunkRef::EMPTY;
        cells.diff_level(0, &w.levels[0], false);
        cells.take(10, &mut batch);
        assert_eq!(batch, vec![slot as u32]);
        cells.set(
            slot as u32,
            Cell {
                built: ChunkRef::EMPTY,
                coord,
                what: CellAs::None,
            },
        );
        cells.mark_chunks(&[3]);
        assert_eq!(cells.pending(), 0);
        // Level 1 cells are numbered after level 0's.
        assert_eq!(cells.locate(48), (1, 0));
        assert_eq!(cells.count(), 96);
        assert_eq!(class_of(1), 0);
        assert_eq!(class_of(9), 1);
        assert_eq!(class_of(512), 6);
    }
}
