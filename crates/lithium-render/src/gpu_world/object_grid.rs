//! The object grids (lists): the object broad phase of
//! `lithium_core::object::cull` over this frame's traced objects, each cell
//! listing the objects whose world box overlaps it. Every object ray walks
//! the trace grid's cells along the ray and traces only the objects found
//! there, instead of box-testing every object (`trace.wgsl`
//! `trace_object_grid`). A second grid over the boxes widened by
//! [`OBJECT_GRID_PAD`] answers the light pages' mover tests
//! (`object_boxes_hold`, `object_boxes_meet_ray`); listing the padded boxes
//! in the trace grid made every object ray 10 % slower in a dense pile.
//! Built on the CPU with the object list: the boxes are computed there
//! anyway, and each object marks only the cells its box covers. The words
//! live in the `chunk_boxes` buffer after the chunk slots
//! (`ObjectGridInfo::base`), so the world layout keeps its binding count.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use lithium_core::object::cull::{CULL_ITEMS_PER_OBJECT, CULL_MAX_CELLS, CullGrid};

use super::objects::MAX_GPU_OBJECTS;

/// (object, cell) listings per object at most in the mover grid: its
/// queries stop at the first padded box they meet, so a coarse grid does.
const MOVER_ITEMS_PER_OBJECT: usize = 8;

/// Words of the two grids at most: the row offsets of the most cells and
/// the most items, each.
const OBJECT_GRID_WORDS: usize =
    2 * (CULL_MAX_CELLS + 1) + MAX_GPU_OBJECTS * (CULL_ITEMS_PER_OBJECT + MOVER_ITEMS_PER_OBJECT);

/// Metres each traced box is widened by in the mover grid, so the
/// shaders' mover tests (padded by `LPAGE_MOVER_PAD`, at most this) find
/// padded boxes in it. WGSL twin: `OBJECT_GRID_PAD` in
/// `common.wgsl`.
pub(crate) const OBJECT_GRID_PAD: f32 = 0.25;

/// Bytes the grids take in `chunk_boxes` after the chunk slots.
pub(crate) const OBJECT_GRID_BYTES: u64 = (OBJECT_GRID_WORDS * 4) as u64;

/// A grid's placement, part of the world uniform.
///
/// WGSL twin: `ObjectGrid` in `common.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable, PartialEq)]
pub struct ObjectGridInfo {
    /// Min corner (metres relative to the render origin): the union of
    /// the boxes.
    pub min: [f32; 3],
    /// First word of the row offsets in the `chunk_boxes` buffer (set by
    /// `GpuWorld::update_levels`: the chunk capacity, plus the trace
    /// grid's words for the mover grid).
    pub base: u32,
    /// Cells per metre on each axis.
    pub inv_cell: [f32; 3],
    /// First word of the items, relative to `base` (the cell count plus
    /// one): cell `c` lists items `offsets[c]..offsets[c + 1]`.
    pub items: u32,
    /// Cells per axis; zero while there are no objects. Cell `(x, y, z)`
    /// is `x + y * dims.x + z * dims.x * dims.y`.
    pub dims: [u32; 3],
    /// Padding.
    pub _pad: u32,
}

const _: () = assert!(size_of::<ObjectGridInfo>() == 48);

impl ObjectGridInfo {
    /// The placement of `g`, `base` relative to the first grid word.
    fn of(g: &CullGrid, base: usize) -> Self {
        if g.dims.x == 0 {
            return Self::zeroed();
        }
        Self {
            min: g.min.to_array(),
            base: base as u32,
            inv_cell: g.inv_cell.to_array(),
            items: g.cells() as u32 + 1,
            dims: g.dims.to_array(),
            _pad: 0,
        }
    }
}

/// CPU side of the grids: their placements and words, rebuilt each frame.
#[derive(Debug, Default)]
pub(crate) struct ObjectGrid {
    /// The trace grid's placement (`base` relative to the first grid
    /// word: 0).
    pub(crate) info: ObjectGridInfo,
    /// The mover grid's placement (`base` relative: after the trace
    /// grid's words).
    pub(crate) mover_info: ObjectGridInfo,
    grid: CullGrid,
    mover: CullGrid,
    boxes: Vec<(Vec3, Vec3)>,
}

impl ObjectGrid {
    /// Rebuild over `boxes` (world min and max corners, in object index
    /// order, at most [`MAX_GPU_OBJECTS`]); no boxes leave empty grids.
    pub(crate) fn build(&mut self, boxes: impl Iterator<Item = (Vec3, Vec3)>) {
        self.boxes.clear();
        self.boxes.extend(boxes.take(MAX_GPU_OBJECTS));
        let n = self.boxes.len();
        self.grid.build(&self.boxes, n * CULL_ITEMS_PER_OBJECT);
        let pad = Vec3::splat(OBJECT_GRID_PAD);
        for b in &mut self.boxes {
            *b = (b.0 - pad, b.1 + pad);
        }
        self.mover.build(&self.boxes, n * MOVER_ITEMS_PER_OBJECT);
        self.info = ObjectGridInfo::of(&self.grid, 0);
        self.mover_info = ObjectGridInfo::of(&self.mover, self.grid.words().len());
    }

    /// The words to upload from the first grid word on: the trace grid's
    /// row offsets and items, then the mover grid's.
    pub(crate) fn words(&self) -> [&[u32]; 2] {
        [self.grid.words(), self.mover.words()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_fits_its_buffer_and_matches_the_shaders() {
        let mut g = ObjectGrid::default();
        let boxes = (0..MAX_GPU_OBJECTS * 2).map(|i| {
            let x = (i % 64) as f32 * 0.4;
            let z = (i / 64) as f32 * 0.4;
            (Vec3::new(x, 0.0, z), Vec3::new(x + 0.5, 0.25, z + 0.25))
        });
        g.build(boxes);
        let [a, b] = g.words();
        assert!(a.len() + b.len() <= OBJECT_GRID_WORDS);
        assert_eq!(g.info.items as usize, g.grid.cells() + 1);
        assert_eq!(g.mover_info.base as usize, a.len());
        g.build(std::iter::empty());
        assert_eq!(g.info, ObjectGridInfo::zeroed());
        assert_eq!(g.mover_info, ObjectGridInfo::zeroed());
        assert!(g.words().iter().all(|w| w.is_empty()));
    }

    #[test]
    fn the_grid_pad_matches_the_shaders_and_covers_the_mover_pad() {
        let common = include_str!("../../shaders/common.wgsl");
        let line = format!("const OBJECT_GRID_PAD: f32 = {OBJECT_GRID_PAD:?};");
        assert!(common.contains(&line), "common.wgsl lacks `{line}`");
        let pages = include_str!("../../shaders/light_pages.wgsl");
        let mover: f32 = pages
            .lines()
            .find_map(|l| l.strip_prefix("const LPAGE_MOVER_PAD: f32 = "))
            .and_then(|v| v.trim_end_matches(';').parse().ok())
            .expect("LPAGE_MOVER_PAD in light_pages.wgsl");
        assert!(mover <= OBJECT_GRID_PAD);
    }
}
