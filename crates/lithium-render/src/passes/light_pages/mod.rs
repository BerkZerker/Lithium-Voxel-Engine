//! Light pages (`light_pages.wgsl`, `light_build.wgsl`): the
//! light leaving each exposed voxel face, stored per brick in pages attached to
//! the level table entries of their chunks, built lazily on the GPU for the
//! bricks rays touch and refreshed by the radiance cache's update rays.

pub mod index;
pub mod park;

use bytemuck::{Pod, Zeroable};

/// The light pages' part of the cache parameters (`CacheParams` from
/// `light_refresh`; all zero while the pages are off).
///
/// WGSL twin: the fields of `CacheParams` from `light_refresh` in
/// `cache.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct LightParams {
    /// Most page items queued a frame.
    pub light_refresh: u32,
    /// Word buffer region of the directory (one word per brick of every
    /// level table entry).
    pub dir_base: u32,
    /// Word buffer region of the build request bits (one per directory
    /// word).
    pub req_base: u32,
    /// Word buffer region of the table entry owners (four words per table entry).
    pub owner_base: u32,
    /// Word buffer region of the page bitmap.
    pub pbits_base: u32,
    /// Word buffer region of the block bitmap.
    pub bbits_base: u32,
    /// Word buffer region of the block words (five per block).
    pub bwords_base: u32,
    /// Word buffer region of the pages' work words.
    pub lwork_base: u32,
    /// Level table entries.
    pub table_capacity: u32,
    /// Pages in the pool.
    pub page_capacity: u32,
    /// Entry blocks in the pool.
    pub block_capacity: u32,
    /// Data buffer word of the first page header.
    pub data_base: u32,
    /// Data buffer word of the first entry block.
    pub entry_base: u32,
    /// Most pages built a frame.
    pub max_builds: u32,
    /// Blocks the slow sweep (class 3) visits a frame.
    pub sweep_blocks: u32,
    /// Word buffer region of the table entries' chunk directory words.
    pub tdir_base: u32,
    /// Word buffer region of the chunk directory requests (a bit per
    /// table entry).
    pub treq_base: u32,
    /// Word buffer region of the chunk directories' owners (four words
    /// each).
    pub cdown_base: u32,
    /// Word buffer region of the chunk directory bitmap.
    pub cdbits_base: u32,
    /// Chunk directories in the pool.
    pub cd_capacity: u32,
    /// The chance a converged entry a camera ray uses is queued for a
    /// refresh (class 2) within `light_near` metres of the camera; past it
    /// the chance falls with the face's size on screen, `(light_near /
    /// d)^2`.
    pub light_rate: f32,
    /// See `light_rate` (metres).
    pub light_near: f32,
    /// Static pixels on swaying foliage, or on faces whose baked emitter
    /// light it stops, nearer than this (metres) trace their emitter light
    /// live ([`RenderSettings::sway_shadow_near`]).
    ///
    /// [`RenderSettings::sway_shadow_near`]: crate::settings::RenderSettings::sway_shadow_near
    pub sway_near: f32,
    /// Unused since the static bake (the sun is never baked); kept in the
    /// layout.
    pub direct_near: f32,
    /// `FLAG_*`: static pixels' emitter light from the pages (read by the
    /// denoiser).
    pub page_flags: u32,
    /// Data buffer word of the park slot ([`park`]).
    pub park_base: u32,
    /// Data buffer word of the restore table.
    pub rtable_base: u32,
    /// Data buffer word of the restore arena.
    pub rarena_base: u32,
    /// Restore table slots less one.
    pub rtable_mask: u32,
}

const _: () = assert!(size_of::<LightParams>() == 116);

/// Shader file of the resolve and build passes.
pub const SHADER: &str = "light_build.wgsl";
/// Shader file of the refresh queue passes.
pub const QUEUE_SHADER: &str = "light_queue.wgsl";
/// Words per block in the word buffer: class 1, class 2 and settling
/// request masks (64 bits each) and the block's page + 1 | its index in
/// the page << 24 (WGSL twin: `LPAGE_BLOCK_WORDS`).
pub const BLOCK_WORDS: u32 = 7;
/// Samples below which a ready entry is still settling: queued after the
/// entries not ready yet and before the rest (WGSL twin:
/// `LPAGE_SETTLED_SAMPLES`).
pub const SETTLED_SAMPLES: u32 = 64;
/// Staging words per build item (WGSL twin: `LPAGE_STAGE_WORDS`).
pub const STAGE_WORDS: u32 = 176;
/// Most chunk directories made a frame (WGSL twin: `CD_BUILDS`).
pub const CD_BUILDS: u32 = 256;
/// Work words before the build list: a 32-word header, the free-bit
/// prefixes of the two bitmaps' 256 segments and the chunk directory list
/// (WGSL twin: `LW_LIST`).
const WORK_HEAD: u32 = 32 + 2 * index::SEGMENTS as u32 + CD_BUILDS;
/// Byte offsets in the cache's argument buffer of the upkeep's indirect
/// dispatches (WGSL twins: `LA_*` in `light_work.wgsl`, in words): the
/// resolve, the request compaction, the builds' exposure, placing and
/// filling, the refresh queue, the reopen of the listed pages' entries.
pub const ARGS_RESOLVE: u64 = 16;
/// See [`ARGS_RESOLVE`].
pub const ARGS_REQ: u64 = 32;
/// See [`ARGS_RESOLVE`].
pub const ARGS_EXPOSE: u64 = 48;
/// See [`ARGS_RESOLVE`].
pub const ARGS_PLACE: u64 = 64;
/// See [`ARGS_RESOLVE`].
pub const ARGS_FILL: u64 = 80;
/// See [`ARGS_RESOLVE`].
pub const ARGS_QUEUE: u64 = 96;
/// See [`ARGS_RESOLVE`].
pub const ARGS_LINES: u64 = 112;
/// Bytes of the argument buffer (the cache's row and the upkeep's).
pub const ARGS_BYTES: u64 = 128;
/// `LightParams::page_flags`: the emitter list changed through changed
/// bricks this frame; entries within `EMITTER_REACH_M` of them reopen their
/// light (WGSL twin: `LPAGE_FLAG_EMIT_CHANGED`).
pub const FLAG_EMIT_CHANGED: u32 = 4;
/// The samples at which an entry's baked light freezes (`page_flags` bits
/// 8..15, at most 255; WGSL twin: `lpage_light_samples`). A frozen entry is
/// never refreshed, so its value must carry little noise.
pub const LIGHT_SAMPLES: u32 = 255;
/// Shift of [`LIGHT_SAMPLES`] in `LightParams::page_flags`.
pub const SAMPLES_SHIFT: u32 = 8;
/// Shift of this frame's changed-brick list length in `page_flags` (9
/// bits; the list follows the changed-brick set, `cache::CHANGED_LIST`).
pub const CHANGED_SHIFT: u32 = 16;
/// Most samples a converging entry takes a frame
/// ([`RenderSettings::light_batch`] is clamped to it; WGSL twin:
/// `LPAGE_MAX_BATCH`).
///
/// [`RenderSettings::light_batch`]: crate::settings::RenderSettings::light_batch
pub const MAX_BATCH: u32 = 8;
/// Shift of the samples per entry per frame in `page_flags` (4 bits;
/// WGSL twin: `lpage_batch`).
pub const BATCH_SHIFT: u32 = 25;
/// `LightParams::page_flags`: this frame's resolve parks the pages it frees
/// for leaving the window, and the ones pool pressure frees (they wait for
/// such a frame) for the RAM store ([`park`]; set on frames a level window
/// moved, and every [`park::PARK_EVERY`]th; WGSL twin: `LPAGE_FLAG_PARK`).
pub const FLAG_PARK: u32 = 1 << 30;
/// `LightParams::page_flags`: the RAM store runs: builds look for a
/// parked page to restore (WGSL twin: `LPAGE_FLAG_RESTORE`).
pub const FLAG_RESTORE: u32 = 1 << 31;

/// The `page_flags` bits of the faster bake (samples per entry per frame,
/// kept neighbours; seeding) for `settings`.
pub fn bake_flags(settings: &crate::settings::RenderSettings) -> u32 {
    settings.light_batch.clamp(1, MAX_BATCH) << BATCH_SHIFT
}
/// Directory value: no page yet (WGSL twin: `LPAGE_DIR_NONE`).
pub const DIR_NONE: u32 = 0;
/// Directory value: the brick has no exposed face (`LPAGE_DIR_EMPTY`).
pub const DIR_EMPTY: u32 = 1;
/// Directory value: the pool was full (`LPAGE_DIR_FULL`).
pub const DIR_FULL: u32 = 2;
/// Directory value of page `p`: `p + DIR_PAGE` (`LPAGE_DIR_PAGE`).
pub const DIR_PAGE: u32 = 3;
/// Most page items a frame can queue ([`RenderSettings::light_refresh`]
/// is clamped to it): the queue's head room ahead of the hash slots.
///
/// [`RenderSettings::light_refresh`]: crate::settings::RenderSettings::light_refresh
pub const MAX_REFRESH: u32 = 1 << 18;
/// Most pages built a frame ([`RenderSettings::light_page_builds`] is
/// clamped to it).
///
/// [`RenderSettings::light_page_builds`]: crate::settings::RenderSettings::light_page_builds
pub const MAX_BUILDS: u32 = 4096;
/// Blocks the slow sweep (class 3) visits per frame: zero (a frozen entry
/// is never refreshed).
pub const SWEEP_BLOCKS: u32 = 0;
/// Frames without a camera ray after which a page is freed while the pool
/// is under pressure (less than an eighth of its pages or blocks free; WGSL
/// twin: `LPAGE_IDLE_FRAMES`).
pub const IDLE_FRAMES: u32 = 600;
/// Within this distance (metres) a converged entry a camera ray uses is
/// queued for a refresh at the update rate; past it at the rate times
/// `(REFRESH_NEAR / d)^2`, its size on screen (WGSL: `light_near`).
pub const REFRESH_NEAR: f32 = 8.0;
/// Bytes of one page header.
pub const HEADER_BYTES: u64 = index::HEADER_WORDS as u64 * 4;
/// Bytes of one entry block with its block words.
pub const BLOCK_BYTES: u64 = index::BLOCK_ENTRIES as u64 * ENTRY_BYTES + BLOCK_WORDS as u64 * 4;
/// Bytes of one entry (WGSL twin: `lpage_entry`, one vec4): the emitters'
/// bounced and own light as RGB9E5, the dominant emitter with the sample
/// count, the sky transfer and openness (the `light_pages.wgsl` header has
/// the bits).
pub const ENTRY_BYTES: u64 = 16;
/// Entry blocks per page the pool provides for (a brick of ground shows its
/// top and a few sides: one to three blocks).
pub const BLOCKS_PER_PAGE: u64 = 3;
/// Pages per chunk directory the pool provides for (a chunk of ground holds
/// 64 to 128 surface bricks).
pub const PAGES_PER_CD: u64 = 16;
/// Pool bytes when [`RenderSettings::light_pool_mb`] is 0 (auto): this, or
/// half the largest storage binding if that is smaller (turning on the spot
/// at the default camera needs about 110 k pages, a 600-frame flight 190
/// k).
///
/// [`RenderSettings::light_pool_mb`]: crate::settings::RenderSettings::light_pool_mb
pub const AUTO_POOL_BYTES: u64 = 1 << 30;
/// Pools are a whole number of these (one word per thread of the
/// allocator's 256 segments).
const POOL_QUANTUM: u32 = 32 * index::SEGMENTS as u32;

/// The pool sizes and budgets of the light pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightConfig {
    /// Pages (one per built brick).
    pub page_capacity: u32,
    /// Entry blocks (64 faces each).
    pub block_capacity: u32,
    /// Chunk directories (512 brick words each, for the mixed chunks rays
    /// touch).
    pub cd_capacity: u32,
    /// Most pages built a frame.
    pub max_builds: u32,
    /// Most page entries refreshed a frame.
    pub refresh: u32,
}

impl LightConfig {
    /// The pools for `pool_mb` megabytes (0: [`AUTO_POOL_BYTES`], at most
    /// half of `max_binding`), and the budgets, clamped to what the
    /// buffers hold.
    pub fn new(pool_mb: u32, max_builds: u32, refresh: u32, max_binding: u64) -> Self {
        let bytes = if pool_mb == 0 {
            AUTO_POOL_BYTES.min(max_binding / 2)
        } else {
            (pool_mb as u64) << 20
        };
        let per_page = HEADER_BYTES + BLOCKS_PER_PAGE * BLOCK_BYTES;
        let q = POOL_QUANTUM as u64;
        let pages = (((bytes / per_page) + q / 2) / q * q).clamp(q, 1 << 23);
        Self {
            page_capacity: pages as u32,
            block_capacity: (pages * BLOCKS_PER_PAGE) as u32,
            cd_capacity: ((pages / PAGES_PER_CD).div_ceil(q) * q) as u32,
            max_builds: max_builds.clamp(1, MAX_BUILDS),
            refresh: refresh.min(MAX_REFRESH),
        }
    }

    /// Bytes of the pools (headers, blocks, block words, chunk
    /// directories, bitmaps).
    pub fn pool_bytes(&self) -> u64 {
        self.page_capacity as u64 * HEADER_BYTES
            + self.block_capacity as u64 * BLOCK_BYTES
            + self.cd_capacity as u64 * (512 * 4 + 16 * 4 + 16)
            + (self.page_capacity + self.block_capacity + self.cd_capacity) as u64 / 8
    }
}

/// Where the pages live: regions of the cache's word buffer from
/// `words_base` and of its data buffer from `data_base` (in words).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightLayout {
    /// The configuration it was made for.
    pub config: LightConfig,
    /// Level table entries.
    pub table_capacity: u32,
    /// Word buffer regions: table entry words, chunk requests, chunk
    /// directory owners and bitmap, brick words.
    pub tdir: u32,
    /// Chunk directory requests.
    pub treq: u32,
    /// Chunk directory owners.
    pub cdown: u32,
    /// Chunk directory bitmap.
    pub cdbits: u32,
    /// Brick words of the chunk directories.
    pub dir: u32,
    /// Request bits.
    pub req: u32,
    /// Table entry owners.
    pub owner: u32,
    /// Page bitmap.
    pub pbits: u32,
    /// Block bitmap.
    pub bbits: u32,
    /// Block words.
    pub bwords: u32,
    /// Work words.
    pub work: u32,
    /// End of the word regions.
    pub words_end: u32,
    /// Data buffer word of the first header.
    pub headers: u32,
    /// Data buffer words of the park slot, the restore table and the
    /// restore arena ([`park`]).
    pub park: u32,
    /// See `park`.
    pub rtable: u32,
    /// See `park`.
    pub rarena: u32,
    /// Data buffer word of the first entry block.
    pub entries: u32,
    /// End of the data.
    pub data_end: u64,
}

impl LightLayout {
    /// The regions for `table_capacity` table entries and `config`, after
    /// `words_base` words of the word buffer and `data_base` of the data
    /// buffer (a multiple of 4).
    pub fn new(table_capacity: u32, config: LightConfig, words_base: u32, data_base: u32) -> Self {
        let tc = table_capacity;
        let cdc = config.cd_capacity;
        let tdir = words_base;
        let treq = tdir + tc;
        let owner = treq + tc.div_ceil(32);
        let cdown = owner + tc * 4;
        let cdbits = cdown + cdc * 4;
        let dir = cdbits + cdc / 32;
        let req = dir + cdc * 512;
        let pbits = req + cdc * 16;
        let bbits = pbits + config.page_capacity / 32;
        let bwords = bbits + config.block_capacity / 32;
        let work = bwords + config.block_capacity * BLOCK_WORDS;
        let req_groups = (cdc * 16).div_ceil(256);
        let queue_groups = config.block_capacity / 256;
        // Last, the pages the resolve lists for their entries' reopen
        // (`lpage_reopen_lines`): two counts, then a word a page.
        let words_end = work
            + WORK_HEAD
            + config.max_builds * (1 + STAGE_WORDS)
            + req_groups
            + 8 * queue_groups
            + 2
            + config.page_capacity;
        let headers = data_base;
        let entries = headers + config.page_capacity * index::HEADER_WORDS;
        let blocks_end = entries as u64
            + config.block_capacity as u64 * (ENTRY_BYTES / 4) * index::BLOCK_ENTRIES as u64;
        // The park slot, the restore table and arena: whole vec4s after the
        // blocks. Word offsets stay below 2^32 as long as the buffer fits a
        // binding (at most 4 GiB).
        let park = blocks_end;
        let rtable = park + park::PARK_VEC4 as u64 * 4;
        let rarena = rtable + park::RESTORE_SLOTS as u64 * 8;
        let data_end = rarena + park::ARENA_VEC4 as u64 * 4;
        Self {
            config,
            table_capacity,
            tdir,
            treq,
            cdown,
            cdbits,
            dir,
            req,
            owner,
            pbits,
            bbits,
            bwords,
            work,
            words_end,
            headers,
            park: park as u32,
            rtable: rtable as u32,
            rarena: rarena as u32,
            entries,
            data_end,
        }
    }

    /// The parameters the shaders read.
    pub fn params(&self) -> LightParams {
        LightParams {
            light_refresh: self.config.refresh,
            dir_base: self.dir,
            req_base: self.req,
            owner_base: self.owner,
            pbits_base: self.pbits,
            bbits_base: self.bbits,
            bwords_base: self.bwords,
            lwork_base: self.work,
            table_capacity: self.table_capacity,
            page_capacity: self.config.page_capacity,
            block_capacity: self.config.block_capacity,
            data_base: self.headers,
            entry_base: self.entries,
            max_builds: self.config.max_builds,
            sweep_blocks: SWEEP_BLOCKS,
            tdir_base: self.tdir,
            treq_base: self.treq,
            cdown_base: self.cdown,
            cdbits_base: self.cdbits,
            cd_capacity: self.config.cd_capacity,
            light_rate: 0.0,
            light_near: REFRESH_NEAR,
            sway_near: 0.0,
            direct_near: 0.0,
            page_flags: 0,
            park_base: self.park,
            rtable_base: self.rtable,
            rarena_base: self.rarena,
            rtable_mask: park::RESTORE_SLOTS - 1,
        }
    }
}

/// How full the pages are (`RadianceCache::read_light_stats`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightStats {
    /// Pages in use, and the pool.
    pub pages: u32,
    /// Page capacity.
    pub page_capacity: u32,
    /// Entry blocks in use.
    pub blocks: u32,
    /// Block capacity.
    pub block_capacity: u32,
    /// Entries in use: exposed faces, or under per-voxel light exposed
    /// voxels plus the split voxels' second entries.
    pub faces: u64,
    /// Exposed voxels of the pages (any face exposed; read from the face
    /// masks, which both modes keep).
    pub voxels: u64,
    /// Of those, voxels exposed on both sides of an axis (two entries
    /// under per-voxel light).
    pub split: u64,
    /// Bricks marked "no exposed face" (nothing stored).
    pub empty: u32,
    /// Chunk directories in use, and the pool.
    pub cds: u32,
    /// Chunk directory capacity.
    pub cd_capacity: u32,
    /// Bricks waiting for room in a full pool.
    pub full: u32,
    /// Bricks the last frame could not build because the pool was full.
    pub full_last: u32,
    /// Builds asked for and made in the last frame.
    pub requested: u32,
    /// Pages built in the last frame.
    pub built: u32,
    /// Entries of the last frame's new pages seeded from a coarser level.
    pub seeded: u32,
    /// Pages the last frame's builds restored from the RAM store.
    pub restored: u32,
    /// Page items queued for a refresh in the last frame (an entry taking
    /// several samples is queued that many times).
    pub queued: u32,
    /// Samples each queued entry of classes 1 and 3 took in the last frame.
    pub batch: u32,
    /// Samples each queued class 2 entry (not ready yet) took in the last
    /// frame.
    pub batch_young: u32,
    /// Samples each queued settling entry took in the last frame.
    pub batch_settling: u32,
    /// Refresh requests of the last frame.
    pub refresh_requested: u32,
    /// Of those: class 1 (on screen, short of the freeze count), class 2
    /// (on screen, not ready yet) and class 3 (the sweep).
    pub classes: [u32; 3],
    /// Requests of the last frame from settling entries (ready, fewer than
    /// `SETTLED_SAMPLES` samples; not in `classes`).
    pub settling: u32,
    /// Bytes the pool takes on the GPU.
    pub pool_bytes: u64,
}

/// The upkeep pipelines of `light_build.wgsl`.
pub struct LightPipelines {
    resolve: wgpu::ComputePipeline,
    lines_args: wgpu::ComputePipeline,
    reopen_lines: wgpu::ComputePipeline,
    cd_alloc: wgpu::ComputePipeline,
    req_count: wgpu::ComputePipeline,
    req_scan: wgpu::ComputePipeline,
    req_scatter: wgpu::ComputePipeline,
    expose: wgpu::ComputePipeline,
    alloc: wgpu::ComputePipeline,
    place: wgpu::ComputePipeline,
    fill: wgpu::ComputePipeline,
    seed: wgpu::ComputePipeline,
    queue_count: wgpu::ComputePipeline,
    queue_scan: wgpu::ComputePipeline,
    queue_scatter: wgpu::ComputePipeline,
    apply: wgpu::ComputePipeline,
}

impl std::fmt::Debug for LightPipelines {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LightPipelines").finish_non_exhaustive()
    }
}

impl LightPipelines {
    /// Build the passes over the world, frame and cache layouts; the
    /// passes that plan the indirect dispatches also see the argument
    /// buffer (group 3), the ones dispatched from it do not (a buffer may
    /// not be both in one dispatch).
    pub fn new(
        device: &wgpu::Device,
        loader: &crate::shader::ShaderLoader,
        layouts: &[Option<&wgpu::BindGroupLayout>; 4],
    ) -> Result<Self, crate::shader::ShaderError> {
        let e = |name: &str| {
            super::build_compute_entry(device, loader, SHADER, name, &layouts[..3], &[])
        };
        let plan =
            |name: &str| super::build_compute_entry(device, loader, SHADER, name, layouts, &[]);
        let q = |name: &str| {
            super::build_compute_entry(device, loader, QUEUE_SHADER, name, &layouts[..3], &[])
        };
        let plan_q = |name: &str| {
            super::build_compute_entry(device, loader, QUEUE_SHADER, name, layouts, &[])
        };
        Ok(Self {
            resolve: e("lpage_resolve")?,
            lines_args: plan("lpage_lines_args")?,
            reopen_lines: e("lpage_reopen_lines")?,
            cd_alloc: plan("lpage_cd_alloc")?,
            req_count: e("lpage_req_count")?,
            req_scan: plan("lpage_req_scan")?,
            req_scatter: e("lpage_req_scatter")?,
            expose: e("lpage_expose")?,
            alloc: plan("lpage_alloc")?,
            place: e("lpage_place")?,
            fill: e("lpage_fill")?,
            seed: e("lpage_seed")?,
            queue_count: q("lpage_queue_count")?,
            queue_scan: plan_q("lpage_queue_scan")?,
            queue_scatter: q("lpage_queue_scatter")?,
            apply: q("lpage_apply_queue")?,
        })
    }

    /// The start of the frame: free the pages of evicted, recycled and
    /// changed bricks (groups 0 to 3 set; `args` is group 3's buffer),
    /// over the pages up to the highest in use (indirect, from `args`;
    /// nothing while no page or chunk directory exists), then reopen the
    /// entries of the pages it listed, a workgroup a page.
    pub fn record_resolve(&self, pass: &mut wgpu::ComputePass<'_>, args: &wgpu::Buffer) {
        pass.set_pipeline(&self.resolve);
        pass.dispatch_workgroups_indirect(args, ARGS_RESOLVE);
        pass.set_pipeline(&self.lines_args);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_pipeline(&self.reopen_lines);
        pass.dispatch_workgroups_indirect(args, ARGS_LINES);
    }

    /// After the lighting: build the requested pages, then queue the page
    /// entries due for a refresh (groups 0 to 3 set; `args` is group 3's
    /// buffer). Four one-workgroup passes plan the others' indirect
    /// dispatches: the request compaction runs only when a camera ray
    /// asked for a page, the builds only for the compacted requests, the
    /// queue only over the blocks in use, and the samples (`cache_update`,
    /// `cache_emissive`, [`LightPipelines::record_apply`]) only over the
    /// queue.
    pub fn record_build_and_queue(&self, pass: &mut wgpu::ComputePass<'_>, args: &wgpu::Buffer) {
        enum D {
            One,
            Args(u64),
        }
        let steps: [(&wgpu::ComputePipeline, D); 12] = [
            (&self.cd_alloc, D::One),
            (&self.req_count, D::Args(ARGS_REQ)),
            (&self.req_scan, D::One),
            (&self.req_scatter, D::Args(ARGS_REQ)),
            (&self.expose, D::Args(ARGS_EXPOSE)),
            (&self.alloc, D::One),
            (&self.place, D::Args(ARGS_PLACE)),
            (&self.fill, D::Args(ARGS_FILL)),
            (&self.seed, D::Args(ARGS_FILL)),
            (&self.queue_count, D::Args(ARGS_QUEUE)),
            (&self.queue_scan, D::One),
            (&self.queue_scatter, D::Args(ARGS_QUEUE)),
        ];
        for (p, d) in steps {
            pass.set_pipeline(p);
            match d {
                D::One => pass.dispatch_workgroups(1, 1, 1),
                D::Args(at) => pass.dispatch_workgroups_indirect(args, at),
            }
        }
    }

    /// Fold the queued samples into their entries (group 2 set), over the
    /// queue `lpage_queue_scan` planned in `args`.
    pub fn record_apply(&self, pass: &mut wgpu::ComputePass<'_>, args: &wgpu::Buffer) {
        pass.set_pipeline(&self.apply);
        pass.dispatch_workgroups_indirect(args, 0);
    }
}

/// Entries queued for a refresh in a frame, by class.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueCounts {
    /// On screen, ready and settled, short of the freeze count.
    pub c1: u32,
    /// On screen and not ready yet.
    pub young: u32,
    /// On screen, ready, fewer than `SETTLED_SAMPLES` samples.
    pub settling: u32,
    /// The sweep.
    pub c3: u32,
}

/// Samples a frame per queued entry of each class, and the queue's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueBatches {
    /// Per class 1 and class 3 entry.
    pub k: u32,
    /// Per entry not ready yet.
    pub young: u32,
    /// Per settling entry.
    pub settling: u32,
    /// Items queued.
    pub len: u32,
}

/// The queue's plan (WGSL twin: `lpage_queue_scan` in `light_queue.wgsl`):
/// the entries not ready yet take their share of `budget` first, up to
/// `batch` samples each, the settling entries theirs from what is left,
/// and classes 1 and 3 share the rest.
pub fn queue_batches(n: QueueCounts, budget: u32, batch: u32) -> QueueBatches {
    let young = (budget / n.young.max(1)).clamp(1, batch);
    let left = budget - budget.min(n.young * young);
    let settling = (left / n.settling.max(1)).clamp(1, batch);
    let rest = left - left.min(n.settling * settling);
    let k = (rest / (n.c1 + n.c3).max(1)).clamp(1, batch);
    let len = (n.young * young + n.settling * settling + (n.c1 + n.c3) * k).min(budget);
    QueueBatches {
        k,
        young,
        settling,
        len,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Faces the camera just turned to get ready first.
    #[test]
    fn faces_not_ready_take_their_samples_first() {
        // 93 k entries converging on screen and 12 k new ones: the new
        // ones take the whole batch, the rest share what is left.
        let q = |c1, young, settling, c3| QueueCounts {
            c1,
            young,
            settling,
            c3,
        };
        let b = queue_batches(q(93_000, 12_000, 0, 0), 1 << 17, 8);
        assert_eq!((b.young, b.k, b.len), (8, 1, 1 << 17));
        // More new entries than the budget holds at a full batch: they
        // share it all.
        let b = queue_batches(q(50_000, 40_000, 0, 0), 1 << 17, 8);
        assert_eq!((b.young, b.len), (3, 1 << 17));
        // Nothing new: as before, every entry takes k = budget / queued.
        let b = queue_batches(q(30_000, 0, 0, 2_000), 1 << 17, 8);
        assert_eq!((b.k, b.len), (4, 128_000));
        assert_eq!(queue_batches(QueueCounts::default(), 1 << 17, 8).len, 0);
    }

    /// Ready but still noisy faces come next, before the settled ones.
    #[test]
    fn settling_faces_come_after_the_new_ones() {
        let q = |c1, young, settling, c3| QueueCounts {
            c1,
            young,
            settling,
            c3,
        };
        // 6 k new, 10 k settling, 80 k settled: new 8 each (48 k), settling
        // 8 (80 k) and the settled ones what is left, one each.
        let b = queue_batches(q(80_000, 6_000, 10_000, 0), 1 << 17, 8);
        assert_eq!((b.young, b.settling, b.k, b.len), (8, 8, 1, 1 << 17));
        // The settling ones share what the new ones leave.
        let b = queue_batches(q(0, 12_000, 10_000, 0), 1 << 17, 8);
        assert_eq!((b.young, b.settling), (8, 3));
        assert_eq!(b.len, 12_000 * 8 + 10_000 * 3);
    }

    #[test]
    fn pools_are_whole_segments_and_regions_ordered() {
        for mb in [0, 1, 64, 256, 1024] {
            let c = LightConfig::new(mb, 1024, 1 << 17, 2 << 30);
            assert!(c.page_capacity.is_multiple_of(POOL_QUANTUM));
            assert!(c.block_capacity.is_multiple_of(POOL_QUANTUM));
            let l = LightLayout::new(20_000, c, 1000, 1 << 23);
            assert!(l.tdir < l.treq && l.treq < l.owner && l.owner < l.cdown);
            assert!(l.cdown < l.cdbits && l.cdbits < l.dir && l.dir < l.req && l.req < l.pbits);
            assert!(l.pbits < l.bbits && l.bbits < l.bwords && l.bwords < l.work);
            assert!(l.work < l.words_end && l.entries.is_multiple_of(4));
            if mb >= 64 {
                // Within the request, up to rounding to whole segments.
                assert!(c.pool_bytes() <= ((mb as u64) << 20) * 5 / 4 + (16 << 20));
            }
        }
        // A small binding limit shrinks the automatic pool.
        let small = LightConfig::new(0, 1024, 1 << 17, 128 << 20);
        assert!(small.pool_bytes() <= 80 << 20);
        // The automatic pool: about 290 k pages.
        let auto = LightConfig::new(0, 1024, 1 << 17, 2047 << 20);
        assert!((250_000..330_000).contains(&auto.page_capacity), "{auto:?}");
    }
}
