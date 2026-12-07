//! Display state of liquid voxels (water.md "Where it sits in the engine"): a liquid
//! voxel normally fills its whole cube; a settled surface voxel may hold
//! less, and its level (`q / 256` of the voxel, `q` in `1..=255`; 0 means
//! full) lets the renderer intersect it as a slab and physics count it as
//! partly submerged. This is presentation of simulation state, not
//! simulation state itself: the water simulation (`lithium_sim::water`)
//! owns the fills and writes the levels here; they are not hashed or
//! saved from here.
//!
//! Levels live in a coordinate-keyed [`AttributeLayer<u8>`] (pages only
//! for bricks that have some) and are mirrored with the river flow into
//! the world's GPU attribute layer [`WATER_LEVEL_LAYER`] (`level | flow
//! << 8` per voxel) only when a voxel's level crosses a [`LEVEL_BUCKET`]
//! boundary or its flow changes. The flow is a river's surface direction
//! (`u8` angle) and speed (`u8`, cm/s / 2) the shader scrolls the surface
//! along. Pages are dropped with their level 0 chunk like every attribute
//! page.
//!
//! Moving water is drawn from [`MovingWater`], built once a tick from the
//! simulation's flow snapshot, with its foam.
//! The pick meets it through [`MovingWater::raycast`] ([`walk`]).

use glam::IVec3;

use crate::attr::{AttrLayerId, AttributeLayer, BrickKey};
use crate::consts::BRICK_VOXELS;
use crate::world::World;

mod falls;
mod heights;
pub mod walk;

pub use falls::{
    FALL_FIX, FALL_PAGE_WORDS, FALL_RADIUS_FIX, FALL_SEGMENT_WORDS, FALL_SEGMENTS, FALL_THICK_FIX,
    FALL_TIME_FIX, FallPage, FallSegment,
};
pub use heights::{
    HEIGHT_CORNERS, HEIGHT_FIX, HEIGHT_FOAM_MAX, HEIGHT_PAGE_WORDS, HeightPage, SLOPE_FIX,
};
pub use walk::MovingHit;

/// Name of the world's GPU attribute layer holding levels and flow.
pub const WATER_LEVEL_LAYER: &str = "water_level";
/// The GPU copy changes when `q / LEVEL_BUCKET` changes (1/8 voxel).
pub const LEVEL_BUCKET: u8 = 32;

/// The levels, the river flow and their GPU mirror (see the module docs).
#[derive(Debug, Clone)]
pub struct WaterLevels {
    levels: AttributeLayer<u8>,
    /// River flow per surface voxel (`angle | speed << 8`, 0 none).
    flow: AttributeLayer<u16>,
    /// What the GPU layer holds, per voxel (`level | flow << 8`; to
    /// upload only on a change).
    gpu_copy: AttributeLayer<u32>,
    gpu: Option<AttrLayerId>,
    /// The voxels of one brick to upload (kept between calls).
    scratch: Vec<(usize, u32)>,
}

impl Default for WaterLevels {
    fn default() -> Self {
        Self {
            levels: AttributeLayer::new(WATER_LEVEL_LAYER),
            flow: AttributeLayer::new("water_flow"),
            gpu_copy: AttributeLayer::new("water_level_gpu"),
            gpu: None,
            scratch: Vec::new(),
        }
    }
}

impl WaterLevels {
    /// The level of global level 0 voxel `v` (0: full, or no liquid).
    pub fn level(&self, v: IVec3) -> u8 {
        let i = crate::consts::brick_index_v((v & 7).as_uvec3());
        self.levels.get(v >> 3, i).copied().unwrap_or(0)
    }

    /// The river flow code of global level 0 voxel `v` (`angle | speed
    /// << 8`, 0 none; [`crate::flow::decode_flow`]).
    pub fn flow(&self, v: IVec3) -> u16 {
        let i = crate::consts::brick_index_v((v & 7).as_uvec3());
        self.flow.get(v >> 3, i).copied().unwrap_or(0)
    }

    /// Brick `key`'s levels, if it has partial voxels.
    pub fn page(&self, key: BrickKey) -> Option<&[u8; BRICK_VOXELS]> {
        self.levels.page(key)
    }

    /// Bricks with partial voxels.
    pub fn len(&self) -> usize {
        self.levels.len()
    }

    /// Whether no brick has partial voxels.
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }

    /// The GPU attribute layer the levels are mirrored to, once used.
    pub fn gpu_layer(&self) -> Option<AttrLayerId> {
        self.gpu
    }

    /// Forget the pages of level 0 chunk `chunk` (it left the world).
    pub(crate) fn drop_chunk(&mut self, chunk: IVec3) {
        self.levels.remove_chunk(chunk);
        self.flow.remove_chunk(chunk);
        self.gpu_copy.remove_chunk(chunk);
    }

    /// Forget everything.
    pub(crate) fn clear(&mut self) {
        self.levels.clear();
        self.flow.clear();
        self.gpu_copy.clear();
    }
}

/// Store `page` as `key`'s page of `layer` (an all-zero page is dropped);
/// whether anything changed.
fn store(layer: &mut AttributeLayer<u8>, key: BrickKey, page: &[u8; BRICK_VOXELS]) -> bool {
    let empty = page.iter().all(|&q| q == 0);
    match layer.page(key) {
        Some(p) if p == page => return false,
        None if empty => return false,
        _ => {}
    }
    if empty {
        layer.remove(key);
    } else {
        *layer.page_mut(key) = *page;
    }
    true
}

/// Whether `a` and `b` show the same on the GPU: same bucket, both zero
/// or both not.
fn same_bucket(a: u8, b: u8, bucket: u8) -> bool {
    a / bucket == b / bucket && (a == 0) == (b == 0)
}

impl World {
    /// Set brick `key`'s display levels (all 512 voxels; 0 is full or no
    /// liquid). An all-zero page is dropped. Voxels whose level moved to
    /// another [`LEVEL_BUCKET`] are written to the GPU layer (registered
    /// on first use); a write the attribute set refuses (pages full, the
    /// chunk not loaded) leaves the GPU copy as it was. A brick that
    /// holds levels but collapsed to a uniform brick since (an edit made
    /// it all liquid, which frees its slot and with it the GPU's view of
    /// its page) is written again whole, which materialises it.
    pub fn set_water_levels(&mut self, key: BrickKey, levels: &[u8; BRICK_VOXELS]) {
        let changed = store(&mut self.water_levels.levels, key, levels);
        let unbound = self.water_levels.levels.page(key).is_some() && !self.pooled(key);
        if unbound {
            self.water_levels.gpu_copy.remove(key);
        }
        if changed || unbound {
            self.mirror_water(key);
        }
    }

    /// Whether level 0 brick `key` has a pool slot (attribute pages are
    /// seen by the GPU only through one).
    fn pooled(&self, key: BrickKey) -> bool {
        let (c, b, _) = crate::coords::split_voxel(key * 8);
        self.levels[0].contains(c)
            && matches!(
                self.brick_ref(0, c, crate::consts::brick_index_v(b)).kind(),
                crate::refs::BrickRefKind::Pool(_)
            )
    }

    /// Set brick `key`'s river flow (all 512 voxels: angle `| speed <<
    /// 8`, 0 none; presentation), mirrored to the GPU layer.
    pub fn set_water_flow(&mut self, key: BrickKey, flow: &[u16; BRICK_VOXELS]) {
        let layer = &mut self.water_levels.flow;
        let empty = flow.iter().all(|&f| f == 0);
        let same = match layer.page(key) {
            Some(p) => p == flow,
            None => empty,
        };
        if same {
            return;
        }
        if empty {
            layer.remove(key);
        } else {
            *layer.page_mut(key) = *flow;
        }
        self.mirror_water(key);
    }

    /// Write brick `key`'s voxels whose level changed bucket or whose
    /// flow changed to the GPU layer.
    fn mirror_water(&mut self, key: BrickKey) {
        let layer = match self.water_levels.gpu {
            Some(l) => l,
            None => match self.register_attribute_layer(WATER_LEVEL_LAYER) {
                Ok(l) => {
                    self.water_levels.gpu = Some(l);
                    l
                }
                Err(e) => {
                    log::debug!("water levels: no GPU layer: {e}");
                    return;
                }
            },
        };
        let w = &self.water_levels;
        let levels = w.levels.page(key).copied().unwrap_or([0; BRICK_VOXELS]);
        let flow = w.flow.page(key).copied().unwrap_or([0; BRICK_VOXELS]);
        let old = w.gpu_copy.page(key).copied().unwrap_or([0; BRICK_VOXELS]);
        let mut scratch = std::mem::take(&mut self.water_levels.scratch);
        scratch.clear();
        for i in 0..BRICK_VOXELS {
            let (q, fl) = (levels[i], flow[i]);
            let (oq, ofl) = (old[i] as u8, (old[i] >> 8) as u16);
            if !same_bucket(oq, q, LEVEL_BUCKET) || ofl != fl {
                scratch.push((i, q as u32 | (fl as u32) << 8));
            }
        }
        match self.set_attribute_brick(layer, key, &scratch) {
            Ok(()) => {
                for &(i, value) in &scratch {
                    self.water_levels.gpu_copy.set(key, i, value);
                }
                if !scratch.is_empty() {
                    // The surface the renderer draws stands at the level:
                    // what it keeps per brick is due again.
                    self.dirty.note_changed_brick(0, key);
                }
            }
            Err(e) => log::debug!("water levels: brick {key}: {e}"),
        }
        let w = &mut self.water_levels;
        w.scratch = scratch;
        if w.levels.page(key).is_none() && w.flow.page(key).is_none() {
            w.gpu_copy.remove(key);
        }
    }
}

/// Moving water as the primary pass draws it, built once a tick from the
/// simulation's flow snapshot (water.md "Drawing columns and streams";
/// presentation only): per level 0 brick the water's surface passes a
/// [`HeightPage`], found through a grid of chunks whose cells name a
/// table of the chunk's 512 bricks. Falling water is its streams' arcs
/// cut into straight pieces: per brick a chain of [`FallPage`]s, the
/// first named by the brick's first height page.
///
/// The sizes are fixed ([`MOVING_MAX_CHUNKS`], [`MOVING_MAX_TABLES`],
/// [`MOVING_MAX_HEIGHTS`], [`MOVING_MAX_FALLS`]): the layout leaves out
/// what does not fit and the renderer's buffers never grow.
///
/// [`MovingWater::generation`] tells a reader whether the pages changed
/// since it last looked (the renderer uploads them only then).
#[derive(Debug, Clone, Default)]
pub struct MovingWater {
    /// Global level 0 chunk of the grid's first cell.
    pub origin: IVec3,
    /// Grid size in chunks (zero: no moving water).
    pub dims: glam::UVec3,
    /// The grid's cells (`x + dims.x * (y + dims.y * z)`: table index +
    /// 1, 0 without a table), then the tables, [`BRICK_VOXELS`] entries
    /// each (brick `x + 8 y + 64 z` of the chunk: index + 1 of its first
    /// height page, 0 without).
    pub grid: Vec<u32>,
    /// [`HEIGHT_PAGE_WORDS`] words per [`HeightPage`]; a brick's further
    /// pages and its falling water are named by its first page's links.
    pub heights: Vec<u32>,
    /// Falling water, [`FALL_PAGE_WORDS`] words per [`FallPage`]: a
    /// brick's first is named by its first height page
    /// ([`HeightPage::fall`]), each names the brick's next
    /// ([`FallPage::next`]).
    pub falls: Vec<u32>,
    /// The gravity the falls' water flies under, voxels a second squared
    /// (down): the renderer bends a piece's normal and cuts its ends by
    /// it.
    pub fall_gravity: f32,
    /// The box of the bricks with a page, global level 0 voxels `[lo,
    /// hi)`, when known: the primary ray walks only that part of the
    /// grid; `None` walks all of it.
    pub bounds: Option<(IVec3, IVec3)>,
    /// Moves on whenever the contents may have changed: every
    /// [`MovingWater::clear`] (each rebuild starts with one) and
    /// [`MovingWater::touch`]. A writer that changes the fields in place
    /// without a `clear` calls `touch`, or readers keep the old pages.
    /// Not part of equality (two values with the same water are equal).
    pub generation: u64,
}

impl PartialEq for MovingWater {
    fn eq(&self, o: &Self) -> bool {
        self.origin == o.origin
            && self.dims == o.dims
            && self.grid == o.grid
            && self.heights == o.heights
            && self.falls == o.falls
            && self.fall_gravity == o.fall_gravity
            && self.bounds == o.bounds
    }
}

impl Eq for MovingWater {}

/// Most grid cells (chunks) of [`MovingWater`].
pub const MOVING_MAX_CHUNKS: usize = 1 << 16;
/// Most chunks with a table of bricks.
pub const MOVING_MAX_TABLES: usize = 1 << 12;
/// Most height pages.
pub const MOVING_MAX_HEIGHTS: usize = 1 << 17;
/// Most fall pages ([`FallPage`]): 5.25 MiB. A 16 m wide fall of 20 m
/// uses ~7,700 pages and dropping a 2,300 m³ block uses ~6,900;
/// a fall 64 m wide and 64 m tall passes about 24,000 bricks.
pub const MOVING_MAX_FALLS: usize = 1 << 16;

impl MovingWater {
    /// Forget the moving water (keeping the allocations); moves
    /// [`MovingWater::generation`] on.
    pub fn clear(&mut self) {
        self.origin = IVec3::ZERO;
        self.dims = glam::UVec3::ZERO;
        self.grid.clear();
        self.heights.clear();
        self.falls.clear();
        self.fall_gravity = 0.0;
        self.bounds = None;
        self.touch();
    }

    /// Mark the contents changed (see [`MovingWater::generation`]).
    pub fn touch(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Height pages held.
    pub fn height_count(&self) -> usize {
        self.heights.len() / HEIGHT_PAGE_WORDS
    }

    /// Fall pages held.
    pub fn fall_count(&self) -> usize {
        self.falls.len() / FALL_PAGE_WORDS
    }

    /// Grid cells (the tables follow them in [`MovingWater::grid`]).
    pub fn cells(&self) -> usize {
        self.dims.x as usize * self.dims.y as usize * self.dims.z as usize
    }

    /// Height page `page` (index + 1).
    pub fn height(&self, page: u32) -> HeightPage {
        let o = (page as usize - 1) * HEIGHT_PAGE_WORDS;
        let mut out = HeightPage::default();
        out.0
            .copy_from_slice(&self.heights[o..o + HEIGHT_PAGE_WORDS]);
        out
    }

    /// Fall page `page` (index + 1).
    pub fn fall_page(&self, page: u32) -> FallPage {
        let o = (page as usize - 1) * FALL_PAGE_WORDS;
        let mut out = FallPage::default();
        out.0.copy_from_slice(&self.falls[o..o + FALL_PAGE_WORDS]);
        out
    }

    /// The fall pages of global level 0 brick `gb`, in chain order (what
    /// the renderer walks there; tests and tools).
    pub fn fall_pages(&self, gb: IVec3) -> impl Iterator<Item = FallPage> + '_ {
        let mut page = self.surfaces(gb).next().map_or(0, |p| p.fall());
        std::iter::from_fn(move || {
            (page != 0).then(|| {
                let p = self.fall_page(page);
                page = p.next();
                p
            })
        })
    }

    /// The height pages of global level 0 brick `gb`, in chain order.
    pub fn surfaces(&self, gb: IVec3) -> impl Iterator<Item = HeightPage> + '_ {
        let c: IVec3 = (gb >> 3i32) - self.origin;
        let d = self.dims.as_ivec3();
        let mut page = 0;
        if c.cmpge(IVec3::ZERO).all() && c.cmplt(d).all() {
            let table = self.grid[(c.x + d.x * (c.y + d.y * c.z)) as usize];
            if table != 0 {
                let b = gb & 7;
                page = self.grid[self.cells()
                    + (table as usize - 1) * BRICK_VOXELS
                    + (b.x + 8 * b.y + 64 * b.z) as usize];
            }
        }
        std::iter::from_fn(move || {
            (page != 0).then(|| {
                let p = self.height(page);
                page = p.next();
                p
            })
        })
    }

    /// The moving water's surface over global level 0 voxel column `(x,
    /// z)` in the brick row of layer `y`: per surface there its height
    /// now at the column's centre (voxels, global) and its foam there
    /// (0 to 1). What the renderer draws, for tests and tools.
    pub fn surface(&self, v: IVec3) -> impl Iterator<Item = (f32, f32)> + '_ {
        let l = v & 7;
        let q = ((l.x >> 2) + 2 * (l.z >> 2)) as usize;
        let k = ((l.x >> 2) + 3 * (l.z >> 2)) as usize;
        let f = glam::Vec2::new((l.x & 3) as f32 + 0.5, (l.z & 3) as f32 + 0.5) / 4.0;
        let base = ((v.y >> 3) * 8) as f32;
        self.surfaces(v >> 3i32).filter_map(move |p| {
            p.cell(q)?;
            let mix = |at: &dyn Fn(usize) -> f32| {
                let lo = at(k) + (at(k + 1) - at(k)) * f.x;
                let hi = at(k + 3) + (at(k + 4) - at(k + 3)) * f.x;
                lo + (hi - lo) * f.y
            };
            let h = mix(&|k| p.corner(k).0 as f32 / HEIGHT_FIX as f32);
            let foam = mix(&|k| f32::from(p.foam(k)) / f32::from(HEIGHT_FOAM_MAX));
            Some((base + h, foam))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::packed::PackedChunk;

    /// A brick all liquid (uniform) still shows its levels, also after an
    /// edit collapses it back to uniform.
    #[test]
    fn levels_in_an_all_liquid_brick_reach_the_gpu_layer() {
        let water = crate::testutil::id("water");
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: glam::UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(water)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).expect("insert");
        }
        let key = IVec3::new(0, -1, 0);
        assert!(!w.pooled(key), "uniform water");
        let mut page = [0u8; BRICK_VOXELS];
        for x in 0..8 {
            for z in 0..8 {
                page[x + 8 * 7 + 64 * z] = 128;
            }
        }
        w.dirty.record_changed_bricks(true);
        w.set_water_levels(key, &page);
        let mut changed = Vec::new();
        assert!(w.dirty.take_changed_bricks(&mut changed));
        assert!(changed.contains(&(0, key)), "a level's change is a change");
        let layer = w.water_levels.gpu_layer().expect("the layer");
        let v = IVec3::new(3, -1, 4);
        assert_eq!(w.water_levels.level(v), 128);
        assert!(w.pooled(key), "materialised for its page");
        assert_eq!(w.attribute(layer, v), Some(128));
        // An edit makes it uniform again: the same levels are written again.
        let p = IVec3::new(1, -8, 1);
        w.set_voxel(0, p, 0).expect("edit");
        w.set_voxel(0, p, water).expect("edit");
        assert!(!w.pooled(key), "collapsed");
        w.set_water_levels(key, &page);
        assert!(w.pooled(key), "materialised again");
        assert_eq!(w.attribute(layer, v), Some(128));
    }

    #[test]
    fn a_rebuild_moves_the_generation_and_equality_ignores_it() {
        let mut a = MovingWater::default();
        let g = a.generation;
        a.clear();
        assert_ne!(a.generation, g, "clear starts a rebuild");
        assert_eq!(a, MovingWater::default(), "the same water is equal");
        let g = a.generation;
        a.falls.push(1);
        a.touch();
        assert_ne!(a.generation, g, "an in-place change is marked");
    }
}
