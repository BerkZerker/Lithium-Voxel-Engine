//! Incremental upload of the dirty pool entries, level tables and palette
//! (ARCHITECTURE §6.1): sorted dirty indices are merged into runs and
//! written within a per-frame byte budget, bricks before the chunks that
//! reference them.
//!
//! The invariant after every frame: a GPU level table only references
//! chunk slots whose GPU contents and bricks match the CPU. Pool indices
//! are recycled (an evicted chunk's bricks go to the next chunk inserted),
//! so while chunk uploads are deferred the tables are written with every
//! reference to a pending chunk replaced by `UNLOADED` (the tracer falls
//! back to the coarser level there), and rewritten unmasked once the
//! chunks have landed. Without the mask, a recycled brick
//! uploaded ahead of its chunk showed through the old chunk's table.
//!
//! Attribute pages (§4.7) are keyed by brick coordinate on the CPU and
//! have stable page indices: dirty pages are written first, within the
//! same budget, and while any page waits, bricks wait too. Every uploaded
//! brick run also rewrites the run's `attr_index` entries from
//! [`World::attr_page_of_slot`], so a slot's page index changes in the
//! same frame as the slot's contents and a recycled slot never shows the
//! page of the brick that had it before.
//!
//! The logic writes through [`UploadSink`], so tests run it against a CPU
//! model of the GPU buffers.

use std::time::{Duration, Instant};

use glam::IVec3;
use lithium_core::attr::ATTR_PAGE_WORDS;
use lithium_core::materials::{FLAG_FOLIAGE, FLAG_LIQUID, FLAG_TRANSLUCENT, FLAG_TREE};
use lithium_core::raycast::bounds::{BrickBox, pack_brick_box};
use lithium_core::raycast::distance::{self, LevelDistances, WindowSlots};
use lithium_core::{Brick, ChunkData, GpuMaterial, World};

use super::census::TranslucentCensus;
use super::slots::Slots;
use super::sway::{ChunkSwayMasks, SwayMasks, SwaySink};
use super::{RUN_GAP, UPLOAD_ALL_SLICE, UploadStats, solid_top_row};

/// Where an upload writes: the GPU buffers, or a CPU model in tests.
pub(super) trait UploadSink: SwaySink {
    /// Write `data` at brick index `first`.
    fn bricks(&mut self, first: u32, data: &[Brick]);
    /// Write `data` at chunk index `first`.
    fn chunks(&mut self, first: u32, data: &[ChunkData]);
    /// Write `data` at table slot `first` of the concatenated tables.
    fn table(&mut self, first: u32, data: &[u32]);
    /// Write the whole palette.
    fn materials(&mut self, data: &[GpuMaterial]);
    /// Write `data` at `attr_index` entry `first` (one per brick slot).
    fn attr_index(&mut self, first: u32, data: &[u32]);
    /// Write `data` (whole pages, [`ATTR_PAGE_WORDS`] each) starting at
    /// attribute page `first`.
    fn attr_pages(&mut self, first: u32, data: &[u32]);
    /// Write `data` at `chunk_boxes` entry `first` (one per chunk slot).
    fn chunk_boxes(&mut self, first: u32, data: &[u32]);
}

/// The real sink: `write_buffer` into the world buffers.
pub(super) struct QueueSink<'a> {
    pub(super) queue: &'a wgpu::Queue,
    pub(super) bricks: &'a wgpu::Buffer,
    pub(super) chunks: &'a wgpu::Buffer,
    pub(super) level_tables: &'a wgpu::Buffer,
    pub(super) materials: &'a wgpu::Buffer,
    pub(super) attr_index: &'a wgpu::Buffer,
    pub(super) attr_pages: &'a wgpu::Buffer,
    pub(super) chunk_boxes: &'a wgpu::Buffer,
    pub(super) sway: &'a super::SwayBuffers,
}

impl UploadSink for QueueSink<'_> {
    fn bricks(&mut self, first: u32, data: &[Brick]) {
        let offset = first as u64 * size_of::<Brick>() as u64;
        self.queue
            .write_buffer(self.bricks, offset, bytemuck::cast_slice(data));
    }
    fn chunks(&mut self, first: u32, data: &[ChunkData]) {
        let offset = first as u64 * size_of::<ChunkData>() as u64;
        self.queue
            .write_buffer(self.chunks, offset, bytemuck::cast_slice(data));
    }
    fn table(&mut self, first: u32, data: &[u32]) {
        self.queue.write_buffer(
            self.level_tables,
            first as u64 * 4,
            bytemuck::cast_slice(data),
        );
    }
    fn materials(&mut self, data: &[GpuMaterial]) {
        self.queue
            .write_buffer(self.materials, 0, bytemuck::cast_slice(data));
    }
    fn attr_index(&mut self, first: u32, data: &[u32]) {
        self.queue.write_buffer(
            self.attr_index,
            first as u64 * 4,
            bytemuck::cast_slice(data),
        );
    }
    fn attr_pages(&mut self, first: u32, data: &[u32]) {
        let offset = first as u64 * (ATTR_PAGE_WORDS * 4) as u64;
        self.queue
            .write_buffer(self.attr_pages, offset, bytemuck::cast_slice(data));
    }
    fn chunk_boxes(&mut self, first: u32, data: &[u32]) {
        self.queue.write_buffer(
            self.chunk_boxes,
            first as u64 * 4,
            bytemuck::cast_slice(data),
        );
    }
}

impl SwaySink for QueueSink<'_> {
    fn chunk_sway(&mut self, first: u32, data: &[ChunkSwayMasks]) {
        let offset = first as u64 * size_of::<ChunkSwayMasks>() as u64;
        self.queue
            .write_buffer(&self.sway.masks, offset, bytemuck::cast_slice(data));
    }
    fn sway_pack(&mut self, first: u32, data: &[[u32; 2]]) {
        // After the header (the count, written by the pass).
        let offset = (first as u64 + 1) * 8;
        if offset + size_of_val(data) as u64 <= self.sway.pack.size() {
            self.queue
                .write_buffer(&self.sway.pack, offset, bytemuck::cast_slice(data));
        }
    }
    fn sway_rest_index(&mut self, first: u32, data: &[u32]) {
        self.queue.write_buffer(
            &self.sway.rest_index,
            first as u64 * 4,
            bytemuck::cast_slice(data),
        );
    }
    fn sway_owner(&mut self, first: u32, data: &[u32]) {
        self.queue.write_buffer(
            &self.sway.owner,
            first as u64 * 4,
            bytemuck::cast_slice(data),
        );
    }
    fn sway_chunk(&mut self, first: u32, data: &[[i32; 4]]) {
        self.queue.write_buffer(
            &self.sway.chunk,
            first as u64 * 16,
            bytemuck::cast_slice(data),
        );
    }
    fn sway_sig_dirty(&mut self, first: u32, count: u32) {
        let zeros = [super::sway::SIG_DIRTY; 4096];
        let mut offset = first as u64 * 16;
        let mut left = count as u64 * 16;
        while left > 0 {
            let n = left.min(zeros.len() as u64);
            self.queue
                .write_buffer(&self.sway.sig, offset, &zeros[..n as usize]);
            offset += n;
            left -= n;
        }
        // The marked slots are live, the others sharing their words too
        // (the check clears them again).
        let ones = [1u8; 4096];
        let mut offset = u64::from(first) / 4 * 4;
        let end = (u64::from(first) + u64::from(count)).div_ceil(4) * 4;
        while offset < end {
            let n = (end - offset).min(ones.len() as u64);
            self.queue
                .write_buffer(&self.sway.live, offset, &ones[..n as usize]);
            offset += n;
        }
    }
}

/// Bytes of one attribute page on the GPU.
const PAGE_BYTES: u64 = (ATTR_PAGE_WORDS * 4) as u64;

/// What the GPU mirror has received and what it still owes.
#[derive(Debug)]
pub(super) struct UploadState {
    /// Offset of each level's table in the concatenated tables (slots),
    /// then the end ([`table_offsets`]).
    pub(super) table_offsets: Vec<u32>,
    /// Window origin each GPU table was last written with. The level
    /// uniform uses these, not the CPU origins, so a table whose upload is
    /// deferred is still read with the origin it was laid out for.
    pub(super) table_origins: Vec<IVec3>,
    /// Per level, one past the highest absolute chunk row with a
    /// non-`EMPTY` chunk in the GPU's table (see `LevelInfo::solid_top_m`);
    /// `None` when every chunk is empty.
    pub(super) table_tops: Vec<Option<i32>>,
    pub(super) pending_bricks: Vec<u32>,
    /// Sorted chunk indices not yet uploaded (objects wait for them too).
    pub(super) pending_chunks: Vec<u32>,
    /// Sorted attribute pages not yet uploaded (bricks wait for them).
    pub(super) pending_pages: Vec<u32>,
    /// Attribute words of a run of pages, or page indices of a brick run.
    attr_scratch: Vec<u32>,
    /// Packed tight brick boxes of a chunk run.
    box_scratch: Vec<u32>,
    pending_levels: Vec<bool>,
    /// Levels whose GPU table hides pending chunks behind `UNLOADED`.
    masked_levels: Vec<bool>,
    /// `World::palette_generation` of the last palette upload.
    palette_generation: Option<u64>,
    /// How clear liquids are drawn (`look.toml` `[water] clarity`: their
    /// absorption and scattering are divided by it on the GPU's copy of
    /// the palette; presentation only), and the clarity that copy has.
    pub(super) liquid_clarity: f32,
    palette_clarity: f32,
    /// Whether that palette has a material with a `transmission`.
    pub(super) palette_transmits: bool,
    /// The transmission of tree leaves without one of their own
    /// ([`super::GpuWorld::set_tree_transmission`]), and as the palette on the GPU
    /// has it.
    pub(super) tree_transmission: f32,
    palette_tree_transmission: f32,
    /// The palette as uploaded (tree leaves' transmission, liquids' clarity).
    palette_scratch: Vec<GpuMaterial>,
    scratch: Vec<u32>,
    /// Each level's table as the GPU last got it (masked, with
    /// distances), in slot order.
    pub(super) gpu_tables: Vec<Vec<u32>>,
    /// Per level, the table slots changed since its GPU table was last
    /// built (a bit per slot, from the world's dirty slots).
    slot_dirty: Vec<Vec<u64>>,
    /// Levels whose next table build must be whole (first build, a new
    /// palette): the census and the sway count the whole table then.
    full_tables: Vec<bool>,
    /// The window cells (index, new entry) a table build changed.
    cell_changes: Vec<(u32, u32)>,
    /// The table slot ranges (level, slots) the last upload's builds wrote
    /// (not the distance refinements, which change `EMPTY` entries only):
    /// what the water columns diff to find the chunk columns to bake again
    /// ([`super::GpuWorld::table_writes`]).
    pub(super) table_writes: Vec<(usize, std::ops::Range<usize>)>,
    /// Each level's chunk distance field as last written to the GPU (a
    /// lower bound of the exact one until refined).
    distances: Vec<LevelDistances>,
    /// The level whose field is refined first next time.
    refine_next: usize,
    /// A level's distance field before a patch updates it (only the cells
    /// whose distance changed are rewritten).
    prev_dist: Vec<u8>,
    /// Each level's window slot maps, for the window they were built for
    /// (rebuilt only when the window moves).
    window_slots: Vec<Option<(IVec3, WindowSlots)>>,
    /// `pending_chunks` as a bit set over pool chunk indices, rebuilt with
    /// the tables: the table pass tests every slot against it.
    pending_bits: Vec<u64>,
    distance_scratch: distance::Scratch,
    /// Which uploaded slots hold translucent voxels.
    pub(super) census: TranslucentCensus,
    /// The foliage sway's receive masks.
    pub(super) sway: SwayMasks,
    /// What changed since the last [`super::GpuWorld::take_changes`],
    /// recorded only while someone tracks it (the ray-query structures).
    pub(super) changes: Option<WorldChanges>,
    /// Time per frame the pool entry writes may take
    /// ([`super::GpuWorld::budget_ms`]); `None`: bytes only.
    pub(super) time_budget: Option<Duration>,
}

/// The world changes the upload saw: what the ray-query acceleration
/// structures must rebuild ([`super::GpuWorld::take_changes`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorldChanges {
    /// Sorted pool chunk indices whose contents changed.
    pub chunks: Vec<u32>,
    /// Sorted pool brick indices whose contents changed.
    pub bricks: Vec<u32>,
    /// Per level, whether its table changed.
    pub levels: Vec<bool>,
    /// Everything was uploaded again ([`super::GpuWorld::upload_all`]).
    pub all: bool,
}

impl WorldChanges {
    /// Forget everything (keeps the allocations).
    pub fn clear(&mut self) {
        self.chunks.clear();
        self.bricks.clear();
        self.levels.fill(false);
        self.all = false;
    }
}

impl UploadState {
    /// State for `world` before anything was uploaded (tests: slots for
    /// the CPU pool's whole capacity).
    #[cfg(test)]
    pub(super) fn new(world: &World) -> Self {
        Self::with_slots(world, Slots::for_pool(world.bricks.capacity(), u32::MAX))
    }

    /// [`UploadState::new`] for a mirror of `slots` brick slots (the
    /// sway's receiving bricks after the pool's).
    pub(super) fn with_slots(world: &World, slots: Slots) -> Self {
        Self {
            table_offsets: table_offsets(world),
            table_origins: world.levels.iter().map(|l| l.origin).collect(),
            table_tops: world.levels.iter().map(solid_top_row).collect(),
            pending_bricks: Vec::new(),
            pending_chunks: Vec::new(),
            pending_pages: Vec::new(),
            attr_scratch: Vec::new(),
            box_scratch: Vec::new(),
            pending_levels: vec![false; world.levels.len()],
            masked_levels: vec![false; world.levels.len()],
            palette_generation: None,
            liquid_clarity: 1.0,
            palette_clarity: 1.0,
            palette_transmits: false,
            tree_transmission: 0.0,
            palette_tree_transmission: 0.0,
            palette_scratch: Vec::new(),
            scratch: Vec::new(),
            gpu_tables: vec![Vec::new(); world.levels.len()],
            slot_dirty: world
                .levels
                .iter()
                .map(|l| vec![0; l.table.len().div_ceil(64)])
                .collect(),
            full_tables: vec![true; world.levels.len()],
            cell_changes: Vec::new(),
            table_writes: Vec::new(),
            distances: vec![LevelDistances::default(); world.levels.len()],
            refine_next: 0,
            prev_dist: Vec::new(),
            window_slots: vec![None; world.levels.len()],
            pending_bits: Vec::new(),
            distance_scratch: Default::default(),
            census: TranslucentCensus::default(),
            sway: SwayMasks::new(slots.rest, slots.bricks, slots.receivers),
            changes: None,
            time_budget: None,
        }
    }

    /// Table slots the level tables buffer holds.
    pub(super) fn table_slots(&self) -> u32 {
        *self.table_offsets.last().expect("an end offset")
    }

    /// Upload everything and clear the world's dirty sets. Returns the
    /// pool bytes written.
    pub(super) fn upload_all(&mut self, sink: &mut impl UploadSink, world: &mut World) -> u64 {
        self.census.set_palette(world.materials.translucent_set());
        self.census.clear();
        self.sway.set_palette(world.materials.as_slice());
        self.sway.clear();
        let bricks = world.bricks.as_slice();
        let per = UPLOAD_ALL_SLICE / size_of::<Brick>();
        let mats = world.bricks.materials();
        for (i, (part, mats)) in bricks.chunks(per).zip(mats.chunks(per)).enumerate() {
            sink.bricks((i * per) as u32, part);
            self.census.bricks((i * per) as u32, part, mats);
            self.sway
                .bricks((i * per) as u32, part, mats, world.chunks.as_slice());
        }
        let chunks = world.chunks.as_slice();
        let per = UPLOAD_ALL_SLICE / size_of::<ChunkData>();
        for (i, part) in chunks.chunks(per).enumerate() {
            sink.chunks((i * per) as u32, part);
            self.census.chunks((i * per) as u32, part);
            self.sway.chunks((i * per) as u32, part);
            write_boxes(sink, &mut self.box_scratch, (i * per) as u32, part);
        }
        self.pending_chunks.clear();
        self.table_writes.clear();
        for (li, l) in world.levels.iter().enumerate() {
            self.full_tables[li] = true;
            self.build_gpu_table(li, l);
            sink.table(self.table_offsets[li], &self.gpu_tables[li]);
            self.table_writes.push((li, 0..l.table.len()));
            self.table_origins[li] = l.origin;
            self.table_tops[li] = self.table_top(li, l);
        }
        self.write_palette(sink, world);
        self.palette_generation = Some(world.palette_generation());
        // Attribute index of every slot, then every live page.
        let per = UPLOAD_ALL_SLICE / 4;
        let slots = bricks.len() as u32;
        let mut first = 0;
        while first < slots {
            let end = (first + per as u32).min(slots);
            self.attr_scratch.clear();
            self.attr_scratch
                .extend((first..end).map(|i| world.attr_page_of_slot(i)));
            sink.attr_index(first, &self.attr_scratch);
            first = end;
        }
        world.attributes.mark_all_dirty();
        self.pending_pages.clear();
        self.pending_pages.extend(world.attributes.dirty_pages());
        world.attributes.clear_dirty();
        let mut unlimited = Budget::new(u64::MAX, None);
        self.upload_pages(sink, world, &mut unlimited, &mut 0);
        self.sway.flush(world, sink);
        world.dirty.clear();
        if let Some(c) = &mut self.changes {
            c.all = true;
        }
        self.pending_bricks.clear();
        self.pending_chunks.clear();
        self.pending_levels.fill(false);
        self.masked_levels.fill(false);
        (size_of_val(bricks) + size_of_val(chunks)) as u64
    }

    /// Upload what changed since the last call within `budget_bytes`;
    /// the rest is deferred. Clears the world's dirty sets (deferred work
    /// is remembered here).
    pub(super) fn upload(
        &mut self,
        sink: &mut impl UploadSink,
        world: &mut World,
        budget_bytes: u64,
    ) -> UploadStats {
        let start = Instant::now();
        let mut stats = UploadStats::default();
        self.table_writes.clear();
        let palette = world.palette_generation();
        if self.palette_generation != Some(palette) || self.palette_clarity != self.liquid_clarity {
            // 20 KiB; outside the budget, which is for pool entries.
            self.write_palette(sink, world);
            if self.census.set_palette(world.materials.translucent_set()) {
                // Which bricks hold a translucent voxel changed with the
                // palette: recount every brick (rare: a game registering
                // a translucent material mid-session).
                self.census
                    .bricks(0, world.bricks.as_slice(), world.bricks.materials());
            }
            if self.sway.set_palette(world.materials.as_slice()) {
                // The same for the sway classes.
                self.sway.bricks(
                    0,
                    world.bricks.as_slice(),
                    world.bricks.materials(),
                    world.chunks.as_slice(),
                );
            }
            self.palette_generation = Some(palette);
            // The census and the sway count tables by the palette too.
            self.full_tables.fill(true);
            stats.writes += 1;
            stats.bytes += size_of_val(world.materials.as_slice()) as u64;
        } else if self.palette_tree_transmission != self.tree_transmission {
            self.write_palette(sink, world);
            stats.writes += 1;
            stats.bytes += size_of_val(world.materials.as_slice()) as u64;
        }
        self.attr_scratch.clear();
        self.attr_scratch.extend(world.attributes.dirty_pages());
        let pages = std::mem::take(&mut self.attr_scratch);
        merge_sorted(&mut self.pending_pages, &pages);
        self.attr_scratch = pages;
        world.attributes.clear_dirty();
        if world.dirty.is_clean()
            && self.pending_bricks.is_empty()
            && self.pending_chunks.is_empty()
            && self.pending_pages.is_empty()
            && !self.pending_levels.iter().any(|&p| p)
            && !self.masked_levels.iter().any(|&m| m)
            && self.distances.iter().all(|f| f.is_exact())
        {
            return stats;
        }
        world.dirty.sorted_bricks(&mut self.scratch);
        merge_sorted(&mut self.pending_bricks, &self.scratch);
        if let Some(c) = &mut self.changes {
            merge_sorted(&mut c.bricks, &self.scratch);
        }
        world.dirty.sorted_chunks(&mut self.scratch);
        merge_sorted(&mut self.pending_chunks, &self.scratch);
        for (li, p) in self.pending_levels.iter_mut().enumerate() {
            if world.dirty.level_dirty(li) {
                *p = true;
                for (a, b) in self.slot_dirty[li]
                    .iter_mut()
                    .zip(world.dirty.level_slots(li))
                {
                    *a |= b;
                }
            }
        }
        if let Some(c) = &mut self.changes {
            merge_sorted(&mut c.chunks, &self.scratch);
            c.levels.resize(world.levels.len(), false);
            for (li, l) in c.levels.iter_mut().enumerate() {
                *l |= world.dirty.level_dirty(li);
            }
        }
        world.dirty.clear();

        let deadline = self.time_budget.map(|t| start + t);
        let mut budget = Budget::new(budget_bytes, deadline);
        self.upload_pages(sink, world, &mut budget, &mut stats.writes);
        // Bricks wait for every pending page, so an `attr_index` entry
        // written with its brick never names a page the GPU lacks.
        let mut attr_writes = 0u32;
        let done = if self.pending_pages.is_empty() {
            let scratch = &mut self.attr_scratch;
            let census = &mut self.census;
            let sway = &mut self.sway;
            let w: &World = world;
            upload_runs(
                w.bricks.as_slice(),
                &self.pending_bricks,
                &mut budget,
                &mut stats.writes,
                &mut stats.bricks,
                |first, data| {
                    sink.bricks(first, data);
                    let mats = &w.bricks.materials()[first as usize..][..data.len()];
                    census.bricks(first, data, mats);
                    sway.bricks(first, data, mats, w.chunks.as_slice());
                    scratch.clear();
                    scratch
                        .extend((first..first + data.len() as u32).map(|i| w.attr_page_of_slot(i)));
                    sink.attr_index(first, scratch);
                    attr_writes += 1;
                },
            )
        } else {
            0
        };
        stats.writes += attr_writes;
        self.pending_bricks.drain(..done);
        // Chunks wait for every pending brick, so an uploaded chunk never
        // references a brick the GPU has not received.
        if self.pending_bricks.is_empty() {
            let boxes = &mut self.box_scratch;
            let census = &mut self.census;
            let sway = &mut self.sway;
            let mut box_writes = 0u32;
            let done = upload_runs(
                world.chunks.as_slice(),
                &self.pending_chunks,
                &mut budget,
                &mut stats.writes,
                &mut stats.chunks,
                |first, data| {
                    sink.chunks(first, data);
                    census.chunks(first, data);
                    sway.chunks(first, data);
                    // The box rides along with its chunk, so the GPU never
                    // clips a chunk with another chunk's box.
                    write_boxes(sink, boxes, first, data);
                    box_writes += 1;
                },
            );
            stats.writes += box_writes;
            self.pending_chunks.drain(..done);
        }
        let brick_chunk_writes = stats.writes;
        let table_bytes = self.upload_tables(sink, world, &mut stats);
        self.sway.flush(world, sink);
        // The attribute index entries ride along with their bricks, the
        // boxes with their chunks.
        stats.bytes +=
            budget.spent() + table_bytes + stats.bricks as u64 * 4 + stats.chunks as u64 * 4;
        stats.pending_bricks = self.pending_bricks.len() as u32;
        stats.pending_chunks = self.pending_chunks.len() as u32;
        log::debug!(
            "GPU world: uploaded {} bricks + {} chunks in {} writes, {} tables in {} writes, {:.0} KB",
            stats.bricks,
            stats.chunks,
            brick_chunk_writes,
            stats.tables,
            stats.writes - brick_chunk_writes,
            stats.bytes as f64 / 1024.0
        );
        if stats.pending_bricks > 0 || stats.pending_chunks > 0 {
            log::debug!(
                "GPU world: upload {} budget exhausted, deferring {} bricks and {} chunks",
                if budget.out_of_time() { "time" } else { "byte" },
                stats.pending_bricks,
                stats.pending_chunks
            );
        }
        stats
    }

    /// Write pending attribute pages (runs of adjacent pages, current
    /// contents) within `budget`.
    fn upload_pages(
        &mut self,
        sink: &mut impl UploadSink,
        world: &World,
        budget: &mut Budget,
        writes: &mut u32,
    ) {
        if self.pending_pages.is_empty() {
            return;
        }
        let scratch = &mut self.attr_scratch;
        let mut page = [0u32; ATTR_PAGE_WORDS];
        let done = plan_runs(&self.pending_pages, PAGE_BYTES, budget, |start, end| {
            scratch.clear();
            for p in start..=end {
                world.attributes.page_words(p, &mut page);
                scratch.extend_from_slice(&page);
            }
            sink.attr_pages(start, scratch);
            *writes += 1;
        });
        self.pending_pages.drain(..done);
    }
}

/// Whether chunk `c` is in the pending bit set `bits`.
#[inline]
fn is_pending(bits: &[u64], c: u32) -> bool {
    bits.get(c as usize / 64)
        .is_some_and(|w| w & (1 << (c % 64)) != 0)
}

/// Write the packed tight brick boxes of `chunks` (pool entries from
/// `first` on) through `sink`.
fn write_boxes(
    sink: &mut impl UploadSink,
    scratch: &mut Vec<u32>,
    first: u32,
    chunks: &[ChunkData],
) {
    scratch.clear();
    scratch.extend(
        chunks
            .iter()
            .map(|c| pack_brick_box(BrickBox::of_mask(&c.brick_occupancy))),
    );
    sink.chunk_boxes(first, scratch);
}

mod runs;
mod tables;
use runs::{Budget, merge_sorted, plan_runs, upload_runs};

/// Each level's table offset in the level tables buffer, then the end:
/// the tables one after another.
fn table_offsets(world: &World) -> Vec<u32> {
    let mut offsets = Vec::with_capacity(world.levels.len() + 1);
    let mut at = 0u32;
    for l in &world.levels {
        offsets.push(at);
        at += l.table.len() as u32;
    }
    offsets.push(at);
    offsets
}

#[cfg(test)]
mod tests;

impl UploadState {
    /// Write the palette as the GPU gets it: [`UploadState::tree_transmission`]
    /// filled in for the tree leaves that set no transmission of their own,
    /// liquids' extinction divided by [`UploadState::liquid_clarity`].
    fn write_palette(&mut self, sink: &mut impl UploadSink, world: &World) {
        let t = self.tree_transmission;
        let c = self.liquid_clarity;
        let materials = &world.materials;
        self.palette_scratch.clear();
        self.palette_scratch.extend_from_slice(materials.as_slice());
        for (id, m) in self.palette_scratch.iter_mut().enumerate() {
            if is_tree_leaf(m) && !materials.own_transmission(id as u8) {
                m.transmission = t;
            }
            if m.flags & FLAG_LIQUID != 0 {
                m.absorption = m.absorption.map(|a| a / c);
                m.scattering = m.scattering.map(|s| s / c);
            }
        }
        sink.materials(&self.palette_scratch);
        self.palette_tree_transmission = t;
        self.palette_clarity = c;
        self.palette_transmits = self.palette_scratch.iter().any(|m| m.transmits_light());
    }
}

/// An opaque leaf of a tree: foliage and tree flags, not translucent.
fn is_tree_leaf(m: &GpuMaterial) -> bool {
    let leaf = FLAG_FOLIAGE | FLAG_TREE;
    m.flags & (leaf | FLAG_TRANSLUCENT) == leaf
}
