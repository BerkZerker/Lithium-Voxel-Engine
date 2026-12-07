//! The light pages' regions in the shared buffers: allocating their regions
//! when they are first switched on, and reading back how full they are.

use super::{CacheBuffers, RadianceCache, word_layout};
use crate::RenderError;
use crate::passes::light_pages::index::{FACE_WORDS, H_MASKS, HEADER_WORDS, MASK_WORDS};
use crate::passes::light_pages::{DIR_EMPTY, DIR_FULL, LightConfig, LightLayout, LightStats};
use crate::settings::RenderSettings;

/// Work word offsets of the last frame's counts (WGSL twin: `LW_*` in
/// `light_build.wgsl`).
const LW_BUILD_REQUESTED: usize = 1;
const LW_QUEUE_LEN: usize = 2;
const LW_QUEUE_REQUESTED: usize = 3;
const LW_BUILT: usize = 4;
const LW_FULL: usize = 5;
const LW_Q1: usize = 11;
const LW_Q2: usize = 12;
const LW_Q3: usize = 13;
const LW_BATCH: usize = 19;
const LW_SEEDED: usize = 20;
const LW_BATCH_YOUNG: usize = 31;

/// Fewest pages the pool is halved to, to fit one storage binding.
const MIN_PAGES: u32 = 8192;

impl RadianceCache {
    /// Allocate (or resize) the light pages' regions for `table_capacity`
    /// chunk slots and the pool the settings ask for (clamped to `limits`),
    /// once: under one out-of-memory scope, with no smaller pool tried and
    /// no later retry. A pool that does not fit in GPU memory leaves the
    /// light pages off (the lighting runs as with `light_pages` off) until
    /// the settings ask for other regions;
    /// [`RadianceCache::light_out_of_memory`] says so. Returns true when
    /// the buffers were replaced: every bind group that holds them must be
    /// made again.
    pub fn ensure_light(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        settings: &RenderSettings,
        table_capacity: u32,
        limits: &wgpu::Limits,
    ) -> bool {
        let max_binding = limits
            .max_storage_buffer_binding_size
            .min(limits.max_buffer_size);
        let mut config = LightConfig::new(
            settings.light_pool_mb,
            settings.light_page_builds,
            settings.light_refresh,
            max_binding,
        );
        let base_words = word_layout().end;
        let base_data = 0;
        let mut layout = LightLayout::new(table_capacity, config, base_words, base_data);
        // Shrink the pool until both buffers fit one binding.
        while (layout.data_end * 4 > max_binding || layout.words_end as u64 * 4 > max_binding)
            && config.page_capacity > MIN_PAGES
        {
            config.page_capacity /= 2;
            config.block_capacity /= 2;
            layout = LightLayout::new(table_capacity, config, base_words, base_data);
        }
        if self.light_wanted == Some(layout) {
            return false;
        }
        self.light_wanted = Some(layout);
        // The old regions go first (destroyed, though bind groups still
        // hold them: the caller binds the new ones), so the new ones need
        // only their own memory.
        self.light = None;
        self.buffers.words.destroy();
        self.buffers.entries.destroy();
        if let Err(e) = device.poll(wgpu::PollType::wait_indefinitely()) {
            log::warn!("device poll: {e}");
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let buffers = CacheBuffers::new(device, Some(&layout));
        if let Some(e) = pollster::block_on(scope.pop()) {
            drop(buffers);
            log::error!(
                "light pages: the {} MB pool does not fit in GPU memory ({e}); the lighting runs without them until the light pool, the view distance or the quality is lowered",
                config.pool_bytes() >> 20
            );
            self.light_failed = true;
            self.buffers = CacheBuffers::new(device, None);
            return true;
        }
        self.buffers = buffers;
        self.light_failed = false;
        self.install_light(device, queue, layout);
        true
    }

    /// Take `self.buffers`, holding `layout`'s regions, into use: the
    /// queue's dirty set written, the groups made, the pages empty.
    fn install_light(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, layout: LightLayout) {
        let config = layout.config;
        log::info!(
            "light pages: {} pages, {} blocks ({} MB pool), {} table entries",
            config.page_capacity,
            config.block_capacity,
            config.pool_bytes() >> 20,
            layout.table_capacity
        );
        queue.write_buffer(
            &self.buffers.words,
            word_layout().dirty as u64 * 4,
            bytemuck::cast_slice(&self.dirty_set.slots),
        );
        self.group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cache"),
            layout: &self.layout,
            entries: &self.buffers.bind_entries(),
        });
        self.args_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cache args"),
            layout: &self.args_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: self.buffers.args.as_entire_binding(),
            }],
        });
        self.light = Some(layout);
        self.park.regions_reset();
        self.fill.reset();
        self.clear_pending = true;
        self.last = bytemuck::Zeroable::zeroed();
    }

    /// Whether the light pages' regions the settings ask for did not fit
    /// in GPU memory: the pages are off.
    pub fn light_out_of_memory(&self) -> bool {
        self.light_failed
    }

    /// How full the light pages are (blocking readback of the pages'
    /// words and headers; for logs, reports and checks, never per frame).
    /// `None` while they have no regions.
    pub fn read_light_stats(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<Option<LightStats>, RenderError> {
        let Some(l) = &self.light else {
            return Ok(None);
        };
        let b = &self.buffers;
        let words = super::readback::read_buffer(device, queue, &b.words, b.words.size())?;
        let words: &[u32] = bytemuck::cast_slice(&words);
        let c = l.config;
        let bits = |base: u32, n: u32| -> u32 {
            words[base as usize..(base + n / 32) as usize]
                .iter()
                .map(|w| w.count_ones())
                .sum()
        };
        let dir = &words[l.dir as usize..(l.dir + c.cd_capacity * 512) as usize];
        let work = &words[l.work as usize..];
        let mut s = LightStats {
            pages: bits(l.pbits, c.page_capacity),
            page_capacity: c.page_capacity,
            blocks: bits(l.bbits, c.block_capacity),
            block_capacity: c.block_capacity,
            cds: bits(l.cdbits, c.cd_capacity),
            cd_capacity: c.cd_capacity,
            empty: dir.iter().filter(|d| **d == DIR_EMPTY).count() as u32,
            full: dir.iter().filter(|d| **d == DIR_FULL).count() as u32,
            full_last: work[LW_FULL],
            requested: work[LW_BUILD_REQUESTED],
            built: work[LW_BUILT],
            seeded: work[LW_SEEDED],
            restored: work[super::park::LW_RESTORED],
            queued: work[LW_QUEUE_LEN],
            batch: work[LW_BATCH],
            batch_young: work[LW_BATCH_YOUNG] & 0xFFFF,
            batch_settling: work[LW_BATCH_YOUNG] >> 16,
            refresh_requested: work[LW_QUEUE_REQUESTED],
            classes: [work[LW_Q1], work[LW_Q2], work[LW_Q3]],
            settling: work[LW_QUEUE_REQUESTED]
                .saturating_sub(work[LW_Q1] + work[LW_Q2] + work[LW_Q3]),
            pool_bytes: c.pool_bytes(),
            ..Default::default()
        };
        // Faces: the live entries of the used blocks' pages.
        let data = super::readback::read_buffer(device, queue, &b.entries, l.entries as u64 * 4)?;
        let data: &[u32] = bytemuck::cast_slice(&data);
        for p in 0..c.page_capacity {
            if words[(l.pbits + p / 32) as usize] & (1 << (p % 32)) != 0 {
                let h = (l.headers + p * HEADER_WORDS) as usize;
                s.faces += ((data[h + 1] >> 16) & 0x7FF) as u64;
                let masks = &data[h + H_MASKS as usize..][..MASK_WORDS];
                for w in 0..FACE_WORDS {
                    let m: [u32; 6] = std::array::from_fn(|f| masks[f * FACE_WORDS + w]);
                    s.voxels += m.iter().fold(0, |a, x| a | x).count_ones() as u64;
                    s.split += ((m[0] & m[1]) | (m[2] & m[3]) | (m[4] & m[5])).count_ones() as u64;
                }
            }
        }
        if std::env::var_os("LITHIUM_LPAGE_DEBUG").is_some() {
            let h = |w: &[u32]| {
                w.iter().fold(0xcbf2_9ce4_8422_2325u64, |a, x| {
                    (a ^ *x as u64).wrapping_mul(0x100_0000_01b3)
                })
            };
            let hd = &data[l.headers as usize..];
            log::info!(
                "light pages debug: tdir {:016x} dir {:016x} req {:016x} owner {:016x} pbits {:016x} bbits {:016x} bwords {:016x} headers {:016x}",
                h(&words[l.tdir as usize..l.dir as usize]),
                h(dir),
                h(&words[l.req as usize..l.pbits as usize]),
                h(&words[l.owner as usize..l.cdown as usize]),
                h(&words[l.pbits as usize..l.bbits as usize]),
                h(&words[l.bbits as usize..l.bwords as usize]),
                h(&words[l.bwords as usize..l.work as usize]),
                h(&hd[..(s.pages.max(1) as usize * HEADER_WORDS as usize).min(hd.len())])
            );
        }
        Ok(Some(s))
    }
}
